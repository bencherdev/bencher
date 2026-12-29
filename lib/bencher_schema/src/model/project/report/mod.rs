#[cfg(feature = "plus")]
use bencher_billing::MeteredPlanBilling;
#[cfg(feature = "plus")]
use bencher_json::{
    organization::plan::JsonReportLicense,
    runner::job::{JobUuid, JsonNewRunJob},
};
#[cfg(feature = "plus")]
use std::slice;
use std::{collections::HashSet, pin::Pin};

#[cfg(feature = "plus")]
use bencher_json::project::report::MAX_CHANGEPOINT_THRESHOLDS;
use bencher_json::{
    BmfVersion, DateTime, JsonBenchmark, JsonBoundary, JsonMeasure, JsonMetricTriple,
    JsonNewReport, JsonPubCiAccess, JsonPubProjectKey, JsonPubUser, JsonReport,
    JsonReportAlertsCounts, JsonReportCounts, JsonReportIterationCounts, MetricName,
    PullRequestNumber, ReportUuid, RunContext, Url,
    project::{
        alert::AlertStatus,
        report::{
            Adapter, Iteration, JsonReportAlerts, JsonReportBoundary, JsonReportMeasure,
            JsonReportMetric, JsonReportResult, JsonReportResults, JsonReportSettings,
            JsonReportVariant, MeasureFilter, ParseOutcome, ReportIdempotencyKey,
            ReportWarningResource,
        },
        threshold::JsonThresholdModel,
    },
};
use diesel::OptionalExtension as _;
use diesel::{
    AggregateExpressionMethods as _, BoolExpressionMethods as _, ExpressionMethods as _,
    JoinOnDsl as _, NullableExpressionMethods as _, QueryDsl as _, RunQueryDsl as _,
    SelectableHelper as _, connection::DefaultLoadingMode, dsl::sql, query_dsl::LoadQuery,
    sql_types::BigInt,
};

use creations::ReportCreations;
use dropshot::HttpError;
use report_benchmark::ReportBenchmarkId;
use results::{ParseRecord, ReportBmfVersion, ReportResults, result_write_error};
use slog::Logger;
use warning::{ReportWarnings, get_report_warnings};

use crate::macros::sql::last_insert_rowid;
#[cfg(all(feature = "plus", feature = "sentry"))]
use crate::model::organization::usage_alert::UsageAlertError;
#[cfg(feature = "plus")]
use crate::model::project::project_setup::QueryProjectSetup;
use crate::model::spec::SpecId;
#[cfg(feature = "plus")]
use crate::model::{
    organization::{plan::PlanKind, usage_alert::check_usage},
    project::{
        commit,
        profile::ProfiledReport,
        series::count_active,
        testbed::{RunJob, RunTestbed},
        threshold::{changepoint_pending::PendingReport, changepoint_watcher::ChangepointWatchers},
    },
    runner::{JobId, PendingInsertJob, SourceIp, check_job_github, check_tokenless_dispatch},
};
use crate::{
    actor_conn, auth_conn,
    context::{ApiContext, DbConnection, RunClaim},
    error::{
        ErrorCode, issue_error, overload_error, resource_conflict_err, resource_not_found_err,
    },
    macros::fn_get::{fn_get_id, fn_get_uuid},
    model::{
        project::{
            ProjectId, QueryProject,
            benchmark::QueryBenchmark,
            branch::version::{InsertVersion, QueryVersion},
            ci_access::CiAccessId,
            github_link::{GitHubLink, GitHubLinking},
            key::{ProjectKeyId, QueryProjectKey},
            measure::QueryMeasure,
            metric::{QueryMetric, bound_join, metric_lower_value, metric_upper_value},
            testbed::{QueryTestbed, ResolvedTestbed, TestbedId},
            threshold::{
                QueryThreshold,
                alert::{AlertContext, QueryAlert},
                model::QueryModel,
            },
            variant::QueryVariant,
        },
        user::{QueryUser, UserId, actor::ApiActor},
    },
    schema::{self, report as report_table},
    write_conn, write_transaction,
};

/// Encapsulates all context from a run request for report creation.
pub struct NewRunReport {
    pub report: JsonNewReport,
    pub idempotency_key: Option<ReportIdempotencyKey>,
    pub origin: ReportOrigin,
    #[cfg(feature = "plus")]
    pub is_claimed: bool,
    #[cfg(feature = "plus")]
    pub testbed: RunTestbed,
    #[cfg(feature = "plus")]
    pub spec_reset: bool,
    #[cfg(feature = "plus")]
    pub job: Option<NewRunJob>,
}

/// Where a run came from, as its CI says.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReportOrigin {
    /// The web URL of the repository.
    pub repository: Option<Url>,
    /// The number of the pull request or merge request.
    pub pull_request: Option<PullRequestNumber>,
}

impl ReportOrigin {
    /// The most bytes of a repository's URL.
    const MAX_REPOSITORY_LEN: usize = 1 << 10;

    /// Take the origin out of a run's context, which then holds none of the client's own words for
    /// it. A value that is not valid is left out, so that no run fails for what its CI says.
    pub fn take(context: &mut RunContext) -> Self {
        Self {
            repository: context
                .take_ci_repository()
                .and_then(|url| Self::repository(&url)),
            pull_request: context
                .take_ci_pull_request()
                .and_then(|number| number.parse::<u64>().ok())
                .and_then(|number| number.try_into().ok()),
        }
    }

    /// The web URL as it is stored, without what could be a secret.
    fn repository(url: &str) -> Option<Url> {
        let mut url = url::Url::parse(url).ok()?;
        if !matches!(url.scheme(), "http" | "https") {
            return None;
        }
        url.set_username("").ok()?;
        url.set_password(None).ok()?;
        url.set_query(None);
        url.set_fragment(None);
        (url.as_str().len() <= Self::MAX_REPOSITORY_LEN).then(|| url.into())
    }
}

/// Job-related context for a run.
#[cfg(feature = "plus")]
pub struct NewRunJob {
    pub is_claimed: bool,
    pub run_job: JsonNewRunJob,
    pub source_ip: SourceIp,
}

#[cfg(feature = "plus")]
impl NewRunJob {
    pub fn run_job(&self) -> RunJob<'_> {
        match self.run_job.spec.as_ref() {
            Some(spec) => RunJob::WithSpec(spec),
            None => RunJob::WithoutSpec,
        }
    }
}

use super::{
    branch::{BranchId, QueryBranch, head::HeadId, version::VersionId},
    threshold::{InsertThreshold, boundary::QueryBoundary, check_report_thresholds_shape},
};

pub mod creations;
pub mod report_benchmark;
pub mod results;
pub mod warning;

crate::macros::typed_id::typed_id!(ReportId);

#[derive(
    Clone, diesel::Queryable, diesel::Identifiable, diesel::Associations, diesel::Selectable,
)]
#[diesel(table_name = report_table)]
#[diesel(belongs_to(QueryProject, foreign_key = project_id))]
pub struct QueryReport {
    pub id: ReportId,
    pub uuid: ReportUuid,
    pub idempotency_key: Option<ReportIdempotencyKey>,
    pub user_id: Option<UserId>,
    pub project_key_id: Option<ProjectKeyId>,
    pub ci_access_id: Option<CiAccessId>,
    /// The web URL of the repository, which no public answer shows.
    pub repository: Option<Url>,
    /// The number of the pull request or merge request, which no public answer shows. It can be a
    /// claim of whoever sent the report, so it proves nothing.
    pub pull_request: Option<PullRequestNumber>,
    pub project_id: ProjectId,
    pub head_id: HeadId,
    pub version_id: VersionId,
    pub testbed_id: TestbedId,
    pub spec_id: Option<SpecId>,
    pub bmf_version: Option<BmfVersion>,
    pub adapter: Adapter,
    pub resolved_adapter: Option<Adapter>,
    pub parse_outcome: Option<ParseOutcome>,
    pub start_time: DateTime,
    pub end_time: DateTime,
    pub created: DateTime,
}

/// Why the request for a report failed.
#[derive(Debug)]
pub enum CreateError {
    /// There is no report.
    Refused(HttpError),
    /// The report is there, from this request or from another one with its idempotency key, and its row
    /// says how far it came.
    Reported(HttpError),
}

impl From<CreateError> for HttpError {
    fn from(error: CreateError) -> Self {
        match error {
            CreateError::Refused(error) | CreateError::Reported(error) => error,
        }
    }
}

impl QueryReport {
    fn_get_id!(report, ReportId, ReportUuid);
    fn_get_uuid!(report, ReportId, ReportUuid);

    pub async fn create(
        log: &Logger,
        context: &ApiContext,
        query_project: &QueryProject,
        new_run_report: NewRunReport,
        api_actor: &ApiActor,
    ) -> Result<JsonReport, CreateError> {
        let (project_id, idempotency_key) = (query_project.id, new_run_report.idempotency_key);
        let mut is_reported = false;
        // The type is erased here: it nests too deep for the compiler to look through it again in each
        // caller.
        let created: Pin<Box<dyn Future<Output = Result<JsonReport, HttpError>> + Send + '_>> =
            Box::pin(Self::create_inner(
                log,
                context,
                query_project,
                new_run_report,
                api_actor,
                &mut is_reported,
            ));
        let error = match created.await {
            Ok(json_report) => return Ok(json_report),
            Err(error) => error,
        };
        Err(
            if is_reported || Self::is_there(context, project_id, idempotency_key).await {
                CreateError::Reported(error)
            } else {
                CreateError::Refused(error)
            },
        )
    }

    /// Whether a request with this idempotency key has made its report, whether or not that is whole.
    pub async fn is_there(
        context: &ApiContext,
        project_id: ProjectId,
        idempotency_key: Option<ReportIdempotencyKey>,
    ) -> bool {
        let Some(idempotency_key) = idempotency_key else {
            return false;
        };
        // A failure is logged where it happens
        let Ok(mut conn) = context.database.get_public_conn().await else {
            return false;
        };
        Self::from_idempotency_key(&mut conn, project_id, idempotency_key)
            .is_ok_and(|report| report.is_some())
    }

    /// Create the report, and set `is_reported` once its row has committed, whatever fails after it.
    #[expect(
        clippy::too_many_lines,
        clippy::cognitive_complexity,
        reason = "report creation has many dimensions and steps"
    )]
    async fn create_inner(
        log: &Logger,
        context: &ApiContext,
        query_project: &QueryProject,
        new_run_report: NewRunReport,
        api_actor: &ApiActor,
        is_reported: &mut bool,
    ) -> Result<JsonReport, HttpError> {
        #[cfg(feature = "otel")]
        let create_start = context.clock.now();

        #[cfg(feature = "plus")]
        InsertReport::rate_limit(context, query_project.id).await?;

        // Check to see if the project is public or private
        // If private, then validate that there is an active subscription or license
        #[cfg(feature = "plus")]
        let plan_kind = PlanKind::new_for_project(
            context,
            context.biller.as_ref(),
            &context.licensor,
            query_project,
            api_actor,
        )
        .await?;
        let project_id = query_project.id;

        let NewRunReport {
            report: mut json_report,
            idempotency_key,
            origin,
            #[cfg(feature = "plus")]
            is_claimed,
            #[cfg(feature = "plus")]
                testbed: run_testbed,
            #[cfg(feature = "plus")]
            spec_reset,
            #[cfg(feature = "plus")]
                job: new_run_job,
        } = new_run_report;

        #[cfg(all(feature = "plus", not(feature = "otel")))]
        let _ = is_claimed;
        #[cfg(all(feature = "plus", feature = "otel"))]
        let priority = plan_kind.priority(is_claimed);
        let attempt = RunAttempt {
            log,
            context,
            api_actor,
            query_project,
            #[cfg(feature = "plus")]
            plan_kind: &plan_kind,
            #[cfg(all(feature = "plus", feature = "otel"))]
            priority,
            #[cfg(feature = "otel")]
            create_start,
        };

        // Held until the answer is ready, so that no other attempt meets a report that this one is
        // still writing, or inserts a second one with its key.
        let _claim = if let Some(key) = idempotency_key {
            // Without the claim, so that any number of repeats get a whole report at one time.
            if let Some(EarlierAttempt::Whole(report)) = Self::earlier_attempt(attempt, key).await?
            {
                return Ok(*report);
            }
            let claim = claim_run(attempt, key)?;
            // Again, since the attempt that held the claim may have ended in between.
            match Self::earlier_attempt(attempt, key).await? {
                Some(EarlierAttempt::Whole(report)) => return Ok(*report),
                Some(EarlierAttempt::Partial(report)) => {
                    return report.process_again(attempt, json_report).await;
                },
                None => Some(claim),
            }
        } else {
            None
        };
        // The key of the run also holds for its reset, so a repeat of a run that ended before its
        // report was stored resets the branch no second time.
        if let Some(start_point) = &mut json_report.start_point
            && let Some(key) = idempotency_key
        {
            start_point
                .idempotency_key
                .get_or_insert_with(|| uuid::Uuid::from(key).into());
        }

        // Checked before the report creates anything, so a refused payload leaves nothing behind.
        let report_version =
            ReportBmfVersion::new(json_report.bmf_version, query_project.bmf_version);
        let bmf_version = report_version.version;
        let mut warnings = ReportWarnings::default();
        check_report_thresholds_shape(bmf_version, json_report.thresholds.as_mut(), &mut warnings)?;
        #[cfg(feature = "plus")]
        if let Some(new_run_job) = &new_run_job {
            check_tokenless_dispatch(new_run_job.run_job.callback.as_ref())?;
            check_job_github(
                context,
                query_project,
                new_run_job.is_claimed,
                new_run_job.run_job.github.as_ref(),
            )
            .await?;
        }

        #[cfg(all(feature = "otel", feature = "plus"))]
        bencher_otel::ApiMeter::increment(bencher_otel::ApiCounter::Run(priority));

        #[cfg(feature = "plus")]
        let run_job = new_run_job
            .as_ref()
            .map_or(RunJob::None, NewRunJob::run_job);

        // Get or create the branch and testbed
        let (branch_id, head_id) = QueryBranch::get_or_create(
            log,
            context,
            project_id,
            &json_report.branch,
            json_report.start_point.as_ref(),
            &mut warnings,
        )
        .await?;
        let ResolvedTestbed {
            testbed_id,
            spec_id,
        } = QueryTestbed::get_or_create(
            context,
            project_id,
            &json_report.testbed,
            #[cfg(feature = "plus")]
            &run_testbed,
            #[cfg(feature = "plus")]
            spec_reset,
            #[cfg(feature = "plus")]
            &run_job,
        )
        .await?;

        // Insert the thresholds for the report
        let mut creations = ReportCreations::new(project_id);
        InsertThreshold::from_report_json(
            log,
            context,
            &mut creations,
            branch_id,
            testbed_id,
            json_report.thresholds.take(),
            &mut warnings,
        )
        .await?;

        let json_settings = json_report.settings.take().unwrap_or_default();
        let adapter = json_settings.adapter.unwrap_or_default().normalize();
        // Recorded here, as a job's stored config holds only the measures kept.
        warnings.ignore_with_count(
            ReportWarningResource::Measure,
            json_settings
                .measures
                .as_ref()
                .map_or(0, MeasureFilter::cut),
        );

        // Validate job before inserting report so that report + job creation is atomic:
        // if OCI resolution fails, neither the report nor the job is created.
        #[cfg(feature = "plus")]
        let pending_job = if let (Some(spec_id), Some(new_run_job)) = (spec_id, new_run_job) {
            Some(
                PendingInsertJob::from_run(
                    context,
                    query_project,
                    new_run_job.source_ip,
                    spec_id,
                    &plan_kind,
                    new_run_job.is_claimed,
                    new_run_job.run_job,
                    &json_settings,
                    bmf_version,
                )
                .await?,
            )
        } else {
            None
        };

        // Capture whether this is a job-based run before the transaction moves pending_job.
        #[cfg(feature = "plus")]
        let is_job_run = pending_job.is_some();
        #[cfg(feature = "plus")]
        let posts_to_github = pending_job
            .as_ref()
            .is_some_and(PendingInsertJob::posts_to_github);
        #[cfg(all(feature = "plus", feature = "otel"))]
        let callback_skipped = pending_job
            .as_ref()
            .and_then(PendingInsertJob::callback_skipped);

        // Capture the current time before acquiring the write lock.
        // This is used for the report created timestamp and the job insert timestamp.
        let now = context.clock.now();

        // Pre-check: if a git hash is provided, try to find an existing version
        // via the read pool *before* acquiring the write lock. This avoids holding
        // the write lock for a read-only query in the common case (same hash re-submitted).
        let existing_version_id = if let Some(hash) = json_report.hash.as_ref() {
            QueryVersion::find_by_hash(
                actor_conn!(context, api_actor),
                project_id,
                head_id,
                hash,
            )
            .ok()
            // This is an optimization for the common case (same hash re-submitted).
            // If this version is deleted between this read and the write transaction,
            // the transaction will fail — the same as any other referenced entity
            // (branch, testbed, etc.) being deleted mid-request.
            .flatten()
        } else {
            None
        };

        // Single transaction wraps version + report + job for true atomicity.
        // If any insert fails, all are rolled back.
        #[cfg(feature = "plus")]
        let mut inserted_job: Option<JobId> = None;
        let insert_report_uuid = write_transaction!(context, |conn| {
            // If the version was already found outside the transaction, use it.
            // Otherwise, look again under the write lock before creating one.
            let version_id = if let Some(version_id) = existing_version_id {
                version_id
            } else {
                InsertVersion::find_or_increment(
                    conn,
                    project_id,
                    head_id,
                    json_report.hash.clone(),
                )?
            };

            // Create a new report and add it to the database
            let insert_report = InsertReport::from_json(
                idempotency_key,
                api_actor,
                origin,
                project_id,
                head_id,
                version_id,
                testbed_id,
                spec_id,
                &json_report,
                bmf_version,
                adapter,
                now,
            );

            diesel::insert_into(schema::report::table)
                .values(&insert_report)
                .execute(conn)?;

            let report_id = diesel::select(last_insert_rowid()).get_result::<ReportId>(conn)?;
            // What the report has skipped so far is stored now, since neither a job nor a repeat of
            // the run goes through the steps before this one again.
            if !warnings.is_empty() {
                warnings.insert(conn, report_id)?;
            }
            #[cfg(feature = "plus")]
            if let Some(pending_job) = pending_job {
                inserted_job = Some(pending_job.insert(conn, report_id, now)?);
            }

            #[cfg(feature = "plus")]
            if let Some(key_id) = insert_report.project_key_id {
                QueryProjectSetup::beside(conn, project_id, |conn| {
                    QueryProjectSetup::use_key(conn, project_id, key_id, now)
                });
            }

            diesel::QueryResult::Ok(insert_report.uuid)
        })
        .map_err(resource_conflict_err!(Report, &json_report))?;
        *is_reported = true;

        // The callback is counted only once its row has committed.
        #[cfg(all(feature = "plus", feature = "otel"))]
        if let Some(skipped) = callback_skipped {
            let otel_plan_kind = bencher_otel::PlanKind::from(&plan_kind);
            bencher_otel::ApiMeter::increment(bencher_otel::ApiCounter::CallbackSubmit(
                otel_plan_kind,
            ));
            if skipped {
                bencher_otel::ApiMeter::increment(bencher_otel::ApiCounter::CallbackSkip(
                    otel_plan_kind,
                ));
            }
        }

        // The job's check is started once the job has committed, by a task that paces it.
        #[cfg(feature = "plus")]
        if posts_to_github && let Some(job_id) = inserted_job {
            context.callbacks.start(log, job_id);
        }

        // Only once the report has committed, and never waiting on GitHub.
        #[cfg(feature = "plus")]
        if let Some(hash) = &json_report.hash
            && context.commit_titles.is_running()
        {
            match commit::wants_title(actor_conn!(context, api_actor), project_id, hash) {
                Ok(true) => context.commit_titles.ingest(project_id, hash.clone()),
                Ok(false) => {},
                Err(e) => {
                    slog::error!(log, "Failed to check a report's commit for its title"; "project_id" => ?project_id, "error" => %e);
                },
            }
        }

        // Read full report via public_conn (outside write lock)
        let query_report = schema::report::table
            .filter(schema::report::uuid.eq(&insert_report_uuid))
            .first::<Self>(actor_conn!(context, api_actor))
            .map_err(|e| {
                issue_error(
                    "Failed to find new report that was just created",
                    &format!("Failed to find new report ({insert_report_uuid}) in project ({project_id}) on Bencher even though it was just created."),
                    e,
                )
            })?;

        #[cfg(feature = "plus")]
        if is_job_run {
            // Job-based run: results will be processed in handle_completed()
            let license = plan_kind
                .license_after_report(log, context, query_project.organization_id)
                .await;
            return query_report
                .finish_create(
                    log,
                    context,
                    api_actor,
                    license,
                    #[cfg(feature = "otel")]
                    create_start,
                )
                .await;
        }

        query_report
            .process_run(
                attempt,
                RunResults {
                    branch_id,
                    results: json_report.results,
                    settings: json_settings,
                    report_version,
                    creations,
                    source: ResultsSource::Run,
                },
            )
            .await
    }

    /// What an earlier attempt at the run with the key left.
    ///
    /// No connection outlives this, or repeats that wait for the writer could hold every connection
    /// that they need next.
    async fn earlier_attempt(
        attempt: RunAttempt<'_>,
        key: ReportIdempotencyKey,
    ) -> Result<Option<EarlierAttempt>, HttpError> {
        let RunAttempt {
            log,
            context,
            api_actor,
            query_project,
            ..
        } = attempt;
        actor_conn!(context, api_actor, |conn| {
            let Some(report) = Self::from_idempotency_key(conn, query_project.id, key)? else {
                return Ok(None);
            };
            if !report.is_answer(conn)? {
                return Ok(Some(EarlierAttempt::Partial(report)));
            }
            let github = context.github_linking(conn)?;
            let report = report.into_json(log, conn, ReportMode::Full, github)?;
            Ok(Some(EarlierAttempt::Whole(Box::new(report))))
        })
    }

    fn from_idempotency_key(
        conn: &mut DbConnection,
        project_id: ProjectId,
        idempotency_key: ReportIdempotencyKey,
    ) -> Result<Option<Self>, HttpError> {
        schema::report::table
            .filter(schema::report::project_id.eq(project_id))
            .filter(schema::report::idempotency_key.eq(idempotency_key))
            .first::<Self>(conn)
            .optional()
            .map_err(|e| {
                issue_error(
                    "Failed to check idempotency key",
                    "Failed to check report idempotency key",
                    e,
                )
            })
    }

    /// Whether the report is the answer to a repeat of its run: it holds all that the run gave, or
    /// its job brings that. A report from before a report recorded its parse does not say, so it is
    /// taken for whole.
    fn is_answer(&self, conn: &mut DbConnection) -> Result<bool, HttpError> {
        if self.bmf_version.is_none()
            || matches!(
                self.parse_outcome,
                Some(ParseOutcome::Parsed | ParseOutcome::Empty)
            )
        {
            return Ok(true);
        }
        diesel::select(diesel::dsl::exists(
            schema::job::table.filter(schema::job::report_id.eq(self.id)),
        ))
        .get_result(conn)
        .map_err(|e| {
            issue_error(
                "Failed to check for a report's job",
                &format!("Failed to check whether report ({}) has a job:", self.id),
                e,
            )
        })
    }

    /// Process the results of a repeated run into the report that an earlier attempt left without
    /// all of them.
    ///
    /// Only what that attempt wrote of its results goes. What it did before it stored the report is
    /// not done again: the report names its head and its testbed, and holds the warnings of it.
    async fn process_again(
        self,
        attempt: RunAttempt<'_>,
        json_report: JsonNewReport,
    ) -> Result<JsonReport, HttpError> {
        let RunAttempt {
            log,
            context,
            api_actor,
            query_project,
            ..
        } = attempt;
        slog::info!(log, "Processing the results of a run again, since its earlier attempt did not finish"; "report" => %self.uuid);
        clear_earlier_try(context, self.id).await?;
        let branch_id = schema::head::table
            .filter(schema::head::id.eq(self.head_id))
            .select(schema::head::branch_id)
            .first(actor_conn!(context, api_actor))
            .map_err(resource_not_found_err!(Head, self.head_id))?;
        let mut report_version =
            ReportBmfVersion::new(json_report.bmf_version, query_project.bmf_version);
        if let Some(version) = self.bmf_version {
            report_version.version = version;
        }
        let creations = ReportCreations::new(self.project_id);
        self.process_run(
            attempt,
            RunResults {
                branch_id,
                results: json_report.results,
                settings: json_report.settings.unwrap_or_default(),
                report_version,
                creations,
                source: ResultsSource::Repeat,
            },
        )
        .await
    }

    /// Process the results of a run without a job, each as its own iteration, and answer with the
    /// report once it holds them all.
    async fn process_run(
        mut self,
        attempt: RunAttempt<'_>,
        run_results: RunResults,
    ) -> Result<JsonReport, HttpError> {
        let RunAttempt {
            log,
            context,
            api_actor,
            #[cfg(feature = "plus")]
            query_project,
            #[cfg(not(feature = "plus"))]
                query_project: _,
            #[cfg(feature = "plus")]
            plan_kind,
            #[cfg(all(feature = "plus", feature = "otel"))]
            priority,
            #[cfg(feature = "otel")]
            create_start,
        } = attempt;
        let RunResults {
            branch_id,
            results,
            settings,
            report_version,
            creations,
            source,
        } = run_results;
        let iterations: Vec<Vec<&str>> =
            results.iter().map(|result| vec![result.as_str()]).collect();
        self.process_iterations(
            log,
            context,
            branch_id,
            &iterations,
            self.adapter,
            settings,
            report_version,
            ReportWarnings::default(),
            #[cfg(feature = "plus")]
            plan_kind,
            #[cfg(all(feature = "plus", feature = "otel"))]
            priority,
            #[cfg(feature = "plus")]
            query_project,
            creations,
            #[cfg(feature = "plus")]
            results::counters::RunnerCounters::default(),
            source,
        )
        .await?;
        #[cfg(feature = "plus")]
        let license = plan_kind
            .license_after_report(log, context, query_project.organization_id)
            .await;
        self.finish_create(
            log,
            context,
            api_actor,
            #[cfg(feature = "plus")]
            license,
            #[cfg(feature = "otel")]
            create_start,
        )
        .await
    }

    async fn finish_create(
        self,
        log: &Logger,
        context: &ApiContext,
        api_actor: &ApiActor,
        #[cfg(feature = "plus")] license: Option<JsonReportLicense>,
        #[cfg(feature = "otel")] create_start: DateTime,
    ) -> Result<JsonReport, HttpError> {
        #[cfg(feature = "otel")]
        {
            bencher_otel::ApiMeter::increment(bencher_otel::ApiCounter::ReportCreate);
            let duration_secs = create_start.elapsed_secs(context.clock.now());
            bencher_otel::ApiMeter::record(
                bencher_otel::ApiHistogram::ReportCreateDuration,
                duration_secs,
            );
        }

        let json_report = actor_conn!(context, api_actor, |conn| {
            let github = context.github_linking(conn)?;
            self.into_json(log, conn, ReportMode::Full, github)
        })?;
        #[cfg(feature = "plus")]
        let json_report = JsonReport {
            license,
            ..json_report
        };
        Ok(json_report)
    }

    /// How many of a page's `reports` to expand, from its first: the first always, and each later
    /// one as long as the rows of the results of all of them so far, by [`EXPANDED_ROW_COST`], stay
    /// within `limit`. No more rows than that are read.
    pub fn expanded_len(
        conn: &mut DbConnection,
        reports: &[Self],
        limit: i64,
    ) -> diesel::QueryResult<usize> {
        let mut left = limit;
        for (index, report) in reports.iter().enumerate() {
            let costs = schema::report_benchmark::table
                .filter(schema::report_benchmark::report_id.eq(report.id))
                .inner_join(schema::benchmark::table)
                .inner_join(schema::variant::table)
                .inner_join(schema::metric::table)
                .left_join(
                    schema::boundary::table.on(schema::boundary::metric_id.eq(schema::metric::id)),
                )
                .left_join(
                    schema::threshold::table
                        .on(schema::threshold::id.eq(schema::boundary::threshold_id)),
                )
                .select(sql::<BigInt>(EXPANDED_ROW_COST))
                .load_iter::<i64, DefaultLoadingMode>(conn)?;
            for cost in costs {
                left -= cost?;
                if left < 0 {
                    return Ok(index.max(1));
                }
            }
        }
        Ok(reports.len())
    }

    pub fn into_json(
        self,
        log: &Logger,
        conn: &mut DbConnection,
        mode: ReportMode,
        github: GitHubLinking,
    ) -> Result<JsonReport, HttpError> {
        let shared = SharedReads::new(
            conn,
            github,
            self.project_id,
            #[cfg(feature = "plus")]
            slice::from_ref(&self),
        )?;
        self.into_json_with(log, conn, mode, &shared)
    }

    /// The report, with what the caller has read for all of the reports of its answer.
    pub fn into_json_with(
        self,
        log: &Logger,
        conn: &mut DbConnection,
        mode: ReportMode,
        shared: &SharedReads,
    ) -> Result<JsonReport, HttpError> {
        #[cfg(feature = "plus")]
        let profiled = ProfiledReport::from(&self);
        let Self {
            id,
            uuid,
            idempotency_key: _,
            user_id,
            project_key_id,
            ci_access_id,
            repository: _,
            pull_request: _,
            project_id,
            head_id,
            version_id,
            testbed_id,
            spec_id,
            bmf_version,
            adapter,
            resolved_adapter: _,
            parse_outcome,
            start_time,
            end_time,
            created,
        } = self;

        let query_project = QueryProject::get(conn, project_id)?;
        let ReportSender {
            user,
            project_key,
            ci_access,
        } = ReportSender::new(conn, id, user_id, project_key_id, ci_access_id)?;
        let branch = QueryBranch::get_json_for_report(conn, &query_project, head_id, version_id)?;
        let testbed = QueryTestbed::get_json_for_report(conn, &query_project, testbed_id, spec_id)?;
        let (results, alerts, counts) = match mode {
            ReportMode::Full | ReportMode::Expanded => {
                let results = get_report_results(log, conn, &query_project, id)?;
                #[cfg(feature = "plus")]
                let results =
                    with_changepoint_thresholds(&shared.watchers, results, head_id, testbed_id);
                let alerts = get_report_alerts(
                    conn,
                    &query_project,
                    &ReportAlertContext {
                        id,
                        uuid,
                        head_id,
                        version_id,
                        spec_id,
                    },
                )?;
                let counts = report_counts(&results, &alerts);
                (Some(results), Some(alerts), counts)
            },
            ReportMode::Collapsed => (None, None, get_report_counts(conn, id)?),
        };
        let warnings = match mode {
            ReportMode::Full => get_report_warnings(conn, id)?,
            ReportMode::Expanded | ReportMode::Collapsed => None,
        };
        #[cfg(feature = "plus")]
        let job = get_report_job(conn, id)?;
        #[cfg(feature = "plus")]
        let (artifacts, profile) = if let ReportMode::Full = mode {
            let (artifacts, profile) = profiled.artifacts(conn, &query_project)?;
            (Some(artifacts), profile)
        } else {
            (None, None)
        };

        let query_organization = query_project.organization(conn)?;
        let github_link = &shared.github_link;
        let project =
            query_project.into_json_with_github_link(conn, &query_organization, github_link);
        let adapter = adapter.normalize();
        Ok(JsonReport {
            uuid,
            user,
            project_key,
            ci_access,
            project,
            branch,
            testbed,
            start_time,
            end_time,
            bmf_version,
            adapter,
            parse_outcome,
            results,
            alerts,
            counts,
            warnings,
            #[cfg(feature = "plus")]
            job,
            #[cfg(feature = "plus")]
            license: None,
            #[cfg(feature = "plus")]
            artifacts,
            #[cfg(feature = "plus")]
            profile,
            created,
        })
    }

    /// Process a job's results and record metrics/alerts for its report, where each iteration
    /// holds the results it returned, in order, and merges them.
    ///
    /// The report holds its results whole or not at all. Once every iteration is written, `finish`
    /// writes in the transaction that records the parse and the warnings, so they commit or roll
    /// back together, and that transaction queues the report for the changepoint task.
    ///
    /// Includes the active-series post for a metered plan.
    #[expect(clippy::too_many_arguments, reason = "cfg features add extra params")]
    pub async fn process_iteration_results_then<F>(
        &mut self,
        log: &Logger,
        context: &ApiContext,
        branch_id: BranchId,
        iterations: &[Vec<&str>],
        adapter: Adapter,
        settings: JsonReportSettings,
        report_version: ReportBmfVersion,
        warnings: ReportWarnings,
        #[cfg(feature = "plus")] plan_kind: &PlanKind,
        #[cfg(all(feature = "plus", feature = "otel"))] priority: bencher_json::Priority,
        #[cfg(feature = "plus")] query_project: &QueryProject,
        #[cfg(feature = "plus")] counters: results::counters::RunnerCounters,
        finish: F,
    ) -> Result<(), HttpError>
    where
        F: FnOnce(&mut DbConnection) -> diesel::QueryResult<()>,
    {
        self.process_iterations(
            log,
            context,
            branch_id,
            iterations,
            adapter,
            settings,
            report_version,
            warnings,
            #[cfg(feature = "plus")]
            plan_kind,
            #[cfg(all(feature = "plus", feature = "otel"))]
            priority,
            #[cfg(feature = "plus")]
            query_project,
            ReportCreations::new(self.project_id),
            #[cfg(feature = "plus")]
            counters,
            ResultsSource::Job(finish),
        )
        .await
    }

    /// Process the iterations. The last transaction makes the report whole.
    ///
    /// That transaction also queues a report for the changepoint task if what it holds can go again
    /// before it is whole, by a later try at its job or a repeat of its run. Of any other report,
    /// each iteration's write queues it, so it keeps the lines it wrote before a later iteration
    /// failed.
    #[expect(clippy::too_many_arguments, reason = "cfg features add extra params")]
    async fn process_iterations<F>(
        &mut self,
        log: &Logger,
        context: &ApiContext,
        branch_id: BranchId,
        iterations: &[Vec<&str>],
        adapter: Adapter,
        settings: JsonReportSettings,
        report_version: ReportBmfVersion,
        mut warnings: ReportWarnings,
        #[cfg(feature = "plus")] plan_kind: &PlanKind,
        #[cfg(all(feature = "plus", feature = "otel"))] priority: bencher_json::Priority,
        #[cfg(feature = "plus")] query_project: &QueryProject,
        creations: ReportCreations,
        #[cfg(feature = "plus")] counters: results::counters::RunnerCounters,
        source: ResultsSource<F>,
    ) -> Result<(), HttpError>
    where
        F: FnOnce(&mut DbConnection) -> diesel::QueryResult<()>,
    {
        #[cfg(feature = "plus")]
        let mut usage = 0;

        let mut report_results = ReportResults::new(
            self,
            context.clock.now(),
            branch_id,
            #[cfg(feature = "plus")]
            query_project.organization_id,
        );
        report_results.creations = creations;
        #[cfg(feature = "plus")]
        {
            report_results.queue_each_iteration =
                matches!(source, ResultsSource::Run) && self.idempotency_key.is_none();
            report_results.counters = counters;
        }
        let mut processed = report_results
            .process(
                log,
                context,
                iterations,
                adapter,
                settings,
                report_version,
                &mut warnings,
                #[cfg(feature = "plus")]
                &mut usage,
            )
            .await;
        // A report whose row committed, even if a later iteration failed, and never waiting on the
        // scan.
        #[cfg(feature = "plus")]
        if report_results.pending && report_results.queue_each_iteration {
            context.changepoints.wake();
        }
        let written_whole = processed.is_ok();
        // A parse that failed is always recorded. Any other says of a report without a job that it
        // is whole, so it is recorded only then. A job's duration says that of its report.
        let parse = report_results.parse.filter(|parse| {
            written_whole
                || matches!(source, ResultsSource::Job(_))
                || parse.outcome == ParseOutcome::Failed
        });
        let write_warnings = written_whole && !warnings.is_empty();
        // A report queued only once whole, in the transaction that makes it whole.
        #[cfg(feature = "plus")]
        let queue_whole =
            written_whole && report_results.pending && !report_results.queue_each_iteration;
        if parse.is_some() || written_whole || report_results.is_kept(written_whole) {
            let report_id = self.id;
            let written = write_transaction!(context, |conn| {
                if let Some(parse) = parse {
                    parse.update(conn, report_id)?;
                }
                if write_warnings {
                    warnings.insert(conn, report_id)?;
                }
                if written_whole {
                    source.finish(conn, report_id, context.clock.now())?;
                }
                #[cfg(feature = "plus")]
                if queue_whole {
                    PendingReport::insert(conn, report_id, context.clock.now())?;
                }
                #[cfg(feature = "plus")]
                report_results.record_setup(conn, context, self, written_whole);
                diesel::QueryResult::Ok(())
            })
            .map_err(|e| {
                result_write_error(
                    "Failed to record report parse",
                    &format!("Failed to record the parse and warnings of report ({report_id}):"),
                    e,
                )
            });
            if written.is_ok()
                && let Some(ParseRecord { outcome, .. }) = parse
            {
                self.parse_outcome = Some(outcome);
            }
            #[cfg(feature = "plus")]
            if queue_whole && written.is_ok() {
                context.changepoints.wake();
            }
            processed = processed.and(written);
        }

        #[cfg(all(feature = "otel", feature = "plus"))]
        if usage > 0 {
            bencher_otel::ApiMeter::increment_by(
                bencher_otel::ApiCounter::MetricsCreate(priority),
                u64::from(usage),
            );
        }

        // Active-series billing: once the report's metrics and series cache are
        // committed, count the organization's period-to-date active series on the request
        // connection and post it to Stripe in a detached task (only the Stripe post is
        // off the hot path). Skipped if processing failed (the cache rolled back).
        #[cfg(feature = "plus")]
        if processed.is_ok()
            && let PlanKind::Metered(billing) = plan_kind
            && let Some(active_series) =
                post_series_usage(log, context, query_project, billing).await
        {
            check_series_usage(log, context, query_project, billing, active_series).await;
        }

        processed
    }
}

/// An attempt at a run, as the API took it.
#[derive(Clone, Copy)]
struct RunAttempt<'a> {
    log: &'a Logger,
    context: &'a ApiContext,
    api_actor: &'a ApiActor,
    query_project: &'a QueryProject,
    #[cfg(feature = "plus")]
    plan_kind: &'a PlanKind,
    #[cfg(all(feature = "plus", feature = "otel"))]
    priority: bencher_json::Priority,
    #[cfg(feature = "otel")]
    create_start: DateTime,
}

/// The results of a run without a job, and what processes them.
struct RunResults {
    branch_id: BranchId,
    results: Vec<String>,
    settings: JsonReportSettings,
    report_version: ReportBmfVersion,
    creations: ReportCreations,
    source: ResultsSource<fn(&mut DbConnection) -> diesel::QueryResult<()>>,
}

/// Where the results of a report come from.
enum ResultsSource<F> {
    /// The first attempt at a run. Its alerts keep the date of the report, which was created only
    /// just before them.
    Run,
    /// A repeat of a run whose earlier attempt left its report partial, however long ago. Its
    /// alerts are dated when the report becomes whole.
    Repeat,
    /// A job, whose end the function writes in the transaction that makes the report whole. Its
    /// alerts are dated then too.
    Job(F),
}

impl<F> ResultsSource<F>
where
    F: FnOnce(&mut DbConnection) -> diesel::QueryResult<()>,
{
    /// Write what the source adds to the transaction that makes the report whole at `now`.
    fn finish(
        self,
        conn: &mut DbConnection,
        report_id: ReportId,
        now: DateTime,
    ) -> diesel::QueryResult<()> {
        match self {
            Self::Run => return Ok(()),
            Self::Repeat => {},
            Self::Job(finish) => finish(conn)?,
        }
        QueryAlert::raise(conn, report_id, now)
    }
}

/// What an earlier attempt at a run left.
enum EarlierAttempt {
    /// The answer to every repeat.
    Whole(Box<JsonReport>),
    /// A report without all of its results, or one that an attempt is still writing.
    Partial(QueryReport),
}

/// Claim the run with the key in the project, or refuse it while an earlier attempt is still in
/// process. That attempt goes on after its connection broke, so the client can well be back before
/// it is done.
fn claim_run(attempt: RunAttempt<'_>, key: ReportIdempotencyKey) -> Result<RunClaim, HttpError> {
    let RunAttempt {
        log,
        context,
        query_project,
        ..
    } = attempt;
    let project_id = query_project.id;
    context
        .processing_runs
        .claim((project_id, key))
        .ok_or_else(|| {
            slog::info!(log, "An earlier attempt of the run is still in process"; "project_id" => %project_id, "idempotency_key" => %key);
            overload_error(
                ErrorCode::ServerBusy,
                "An earlier attempt of this run is still in process. Please, send the run again.",
            )
        })
}

/// Post a metered organization's period-to-date active-series count to the
/// `active_series` meter after a report. Counts on the request connection (a single
/// indexed range scan); only the Stripe meter post is detached, so it never blocks
/// returning the report. Returns the count, `None` when it failed.
/// Best-effort: a count or post failure is logged (and reported via
/// `ActiveSeriesBilledFailed`) but never surfaced. The next report re-posts the
/// cumulative count, so a dropped post self-heals within the period. The one gap is a
/// failed post on a period's final report with no later report before the period closes,
/// which under-bills by the delta: an accepted availability-over-accuracy tradeoff now
/// that the reconciliation sweep is gone.
#[cfg(feature = "plus")]
async fn post_series_usage(
    log: &Logger,
    context: &ApiContext,
    query_project: &QueryProject,
    billing: &MeteredPlanBilling,
) -> Option<u32> {
    let biller = context.biller.clone()?;
    let organization_id = query_project.organization_id;
    // Acquire a read connection and count on the request path (a single indexed range
    // scan). Best-effort: a connection or count failure logs and returns without
    // surfacing, since the report itself is already committed.
    let mut conn = match context.database.get_public_conn().await {
        Ok(conn) => conn,
        Err(e) => {
            slog::warn!(
                log,
                "Failed to acquire a connection to count active series for organization ({organization_id}): {e}"
            );
            return None;
        },
    };
    let count = match count_active(
        &mut conn,
        organization_id,
        billing.current_period_start,
        billing.current_period_end,
    ) {
        Ok(count) => count,
        Err(e) => {
            slog::warn!(
                log,
                "Failed to count active series for organization ({organization_id}): {e}"
            );
            return None;
        },
    };
    drop(conn);

    // Stamp the meter post with the count time so the `active_series` meter's `last`
    // aggregation orders deterministically across concurrent reports.
    let counted_at = context.clock.now();
    let customer_id = billing.customer_id.clone();
    let log = log.clone();
    tokio::spawn(async move {
        if let Err(e) = biller
            .record_series_usage(&customer_id, count, counted_at)
            .await
        {
            #[cfg(feature = "otel")]
            bencher_otel::ApiMeter::increment(bencher_otel::ApiCounter::ActiveSeriesBilledFailed);
            slog::warn!(
                log,
                "Failed to record active-series usage for organization ({organization_id}): {}",
                e.cause()
            );
            #[cfg(feature = "sentry")]
            sentry::capture_error(e.cause());
        } else {
            #[cfg(feature = "otel")]
            bencher_otel::ApiMeter::increment(bencher_otel::ApiCounter::ActiveSeriesBilled);
        }
    });
    Some(count)
}

/// Check the organization's usage after a report, which left it with `active_series`.
/// Best-effort: the report is already committed, and the next one checks the whole period again.
#[cfg(feature = "plus")]
async fn check_series_usage(
    log: &Logger,
    context: &ApiContext,
    query_project: &QueryProject,
    billing: &MeteredPlanBilling,
    active_series: u32,
) {
    let organization_id = query_project.organization_id;
    if let Err(e) = check_usage(context, organization_id, billing, Some(active_series)).await {
        slog::error!(
            log,
            "Failed to check the usage of organization ({organization_id}): {e}"
        );
        // A failed read of the usage has already sent its own error.
        #[cfg(feature = "sentry")]
        if !matches!(e, UsageAlertError::Usage(_)) {
            sentry::capture_error(&e);
        }
    }
}

/// What the reports of one answer share, read once for all of them.
pub struct SharedReads {
    github_link: GitHubLink,
    /// The changepoint models that watch the lines of the reports.
    #[cfg(feature = "plus")]
    watchers: ChangepointWatchers,
}

impl SharedReads {
    /// For reports of the project, of which `expanded` are the ones whose results are read.
    pub fn new(
        conn: &mut DbConnection,
        github: GitHubLinking,
        project_id: ProjectId,
        #[cfg(feature = "plus")] expanded: &[QueryReport],
    ) -> Result<Self, HttpError> {
        Ok(Self {
            github_link: GitHubLink::get(conn, github, project_id)?,
            #[cfg(feature = "plus")]
            watchers: ChangepointWatchers::of_reports(conn, expanded)
                .map_err(resource_not_found_err!(Threshold, project_id))?,
        })
    }
}

/// What one row of a report's results counts for as the report is expanded: 1, and 1 more for each
/// 512 bytes of the 3 values it repeats that can be long.
const EXPANDED_ROW_COST: &str = "1 + (octet_length(benchmark.name) \
    + octet_length(variant.parameters) + coalesce(octet_length(threshold.parameters), 0)) / 512";

/// Whether to materialize the full results and alerts when converting a report to JSON.
#[derive(Debug, Clone, Copy)]
pub enum ReportMode {
    /// Include the full report results and alerts, compute the counts from them, and include
    /// the warnings.
    Full,
    /// As `Full` without the warnings, so a page of reports costs no query for them.
    Expanded,
    /// Omit the report results and alerts and compute the counts with aggregate queries.
    Collapsed,
}

/// Who sent a report: a person, a project key, or a CI access.
struct ReportSender {
    user: Option<JsonPubUser>,
    project_key: Option<JsonPubProjectKey>,
    ci_access: Option<JsonPubCiAccess>,
}

impl ReportSender {
    fn new(
        conn: &mut DbConnection,
        report_id: ReportId,
        user_id: Option<UserId>,
        project_key_id: Option<ProjectKeyId>,
        ci_access_id: Option<CiAccessId>,
    ) -> Result<Self, HttpError> {
        let user = if let Some(user_id) = user_id {
            Some(QueryUser::get(conn, user_id)?.into_pub_json())
        } else {
            None
        };
        let project_key = if let Some(project_key_id) = project_key_id {
            Some(QueryProjectKey::get(conn, project_key_id)?.into_pub_json())
        } else {
            None
        };
        let ci_access = ci_access_id
            .map(|ci_access_id| ci_access_id.get_pub_json(conn))
            .transpose()
            .map_err(resource_not_found_err!(Report, report_id))?;
        Ok(Self {
            user,
            project_key,
            ci_access,
        })
    }
}

/// One row of the results query: one metric of one measure at one variant,
/// with the threshold and boundary that checked it, if any.
type ResultsQuery = (
    Iteration,
    QueryBenchmark,
    QueryVariant,
    QueryMeasure,
    QueryMetric,
    Option<(QueryThreshold, QueryModel, QueryBoundary)>,
);

fn get_report_results(
    log: &Logger,
    conn: &mut DbConnection,
    project: &QueryProject,
    report_id: ReportId,
) -> Result<JsonReportResults, HttpError> {
    report_results_query(report_id)
        .load_iter::<ResultsQuery, DefaultLoadingMode>(conn)
        .and_then(|rows| into_report_results_json(log, project, rows))
        .map_err(resource_not_found_err!(ReportBenchmark, project))
}

/// The results, each metric with the first thresholds whose changepoint models watch its line now.
#[cfg(feature = "plus")]
fn with_changepoint_thresholds(
    watchers: &ChangepointWatchers,
    mut results: JsonReportResults,
    head_id: HeadId,
    testbed_id: TestbedId,
) -> JsonReportResults {
    for result in results.iter_mut().flatten() {
        let parameters = &result.variant.parameters;
        for report_measure in &mut result.measures {
            let measure = report_measure.measure.uuid;
            for metric in &mut report_measure.metrics {
                metric.changepoint_thresholds = watchers
                    .of_line(head_id, testbed_id, measure, parameters, &metric.name)
                    .map(|watcher| watcher.threshold_uuid)
                    .take(MAX_CHANGEPOINT_THRESHOLDS)
                    .collect();
            }
        }
    }
    results
}

/// The results query for one report, one row per metric.
fn report_results_query(
    report_id: ReportId,
) -> impl LoadQuery<'static, DbConnection, ResultsQuery> {
    schema::report_benchmark::table
    .filter(schema::report_benchmark::report_id.eq(report_id))
    .inner_join(schema::benchmark::table)
    .inner_join(schema::variant::table)
    .inner_join(schema::metric::table.inner_join(schema::measure::table))
    // There may or may not be a boundary for any given metric.
    // Keep these three joins flat with explicit `ON` clauses instead of nesting the
    // threshold and the model inside the boundary join. SQLite cannot flatten a
    // compound right operand of an outer join, so the nested form makes it scan the
    // whole boundary table once per request, no matter how small the report is.
    .left_join(schema::boundary::table.on(schema::boundary::metric_id.eq(schema::metric::id)))
    .left_join(schema::threshold::table.on(schema::threshold::id.eq(schema::boundary::threshold_id)))
    .left_join(schema::model::table.on(schema::model::id.eq(schema::boundary::model_id)))
    // It is important to order by the iteration first in order to make sure they are grouped together below.
    // The variant comes between the benchmark and the measure because a variant is what a result is:
    // two variants of one benchmark are two results, not one result with the measures interleaved.
    // Finally the metric name orders a measure's metrics, so the response order is stable.
    .order((
        schema::report_benchmark::iteration,
        schema::benchmark::name,
        schema::variant::id,
        schema::measure::name,
        schema::metric::name,
    ))
    .select((
        schema::report_benchmark::iteration,
        QueryBenchmark::as_select(),
        QueryVariant::as_select(),
        QueryMeasure::as_select(),
        QueryMetric::as_select(),
        (
            (
                schema::threshold::id,
                schema::threshold::uuid,
                schema::threshold::project_id,
                schema::threshold::branch_id,
                schema::threshold::testbed_id,
                schema::threshold::parameters,
                schema::threshold::measure_id,
                schema::threshold::metric,
                schema::threshold::model_id,
                schema::threshold::changepoint_model_id,
                schema::threshold::created,
                schema::threshold::modified,
            ),
            (
                schema::model::id,
                schema::model::uuid,
                schema::model::threshold_id,
                schema::model::test,
                schema::model::min_sample_size,
                schema::model::max_sample_size,
                schema::model::window,
                schema::model::lower_boundary,
                schema::model::upper_boundary,
                schema::model::significance,
                schema::model::confirmations,
                schema::model::created,
                schema::model::replaced,
            ),
            schema::boundary::all_columns,
        ).nullable(),
    ))
}

/// The results from their rows, which are read 1 at a time, as each holds all of its benchmark, its
/// variant, and its measure.
fn into_report_results_json<I>(
    log: &Logger,
    project: &QueryProject,
    rows: I,
) -> diesel::QueryResult<JsonReportResults>
where
    I: Iterator<Item = diesel::QueryResult<ResultsQuery>>,
{
    let mut report_results: Vec<Vec<PendingResult>> = Vec::new();
    let mut report_iteration: Vec<PendingResult> = Vec::new();
    let mut prev_iteration: Option<Iteration> = None;

    for row in rows {
        let row = row?;
        let iteration = row.0;
        // If onto a new iteration, then add the report iteration list to the report results list.
        if let Some(prev_iteration) = prev_iteration.take()
            && iteration != prev_iteration
        {
            slog::trace!(log, "Iteration {prev_iteration} => {iteration}");
            if !report_iteration.is_empty() {
                report_results.push(std::mem::take(&mut report_iteration));
            }
        }
        prev_iteration = Some(iteration);

        push_result_row(project, &mut report_iteration, row);
    }

    // Save from the last iteration
    if !report_iteration.is_empty() {
        report_results.push(report_iteration);
    }

    let report_results: JsonReportResults = report_results
        .into_iter()
        .map(|report_iteration| {
            report_iteration
                .into_iter()
                .map(PendingResult::into_json)
                .collect()
        })
        .collect();

    slog::trace!(log, "Report results: {report_results:#?}");

    Ok(report_results)
}

fn push_result_row(
    project: &QueryProject,
    report_iteration: &mut Vec<PendingResult>,
    row: ResultsQuery,
) {
    let (iteration, query_benchmark, query_variant, query_measure, query_metric, report_boundary) =
        row;

    let benchmark_uuid = query_benchmark.uuid;
    let variant_uuid = query_variant.uuid;
    if report_iteration.last().is_none_or(|result| {
        result.benchmark.uuid != benchmark_uuid || result.variant.uuid != variant_uuid
    }) {
        report_iteration.push(PendingResult {
            iteration,
            benchmark: query_benchmark.into_json_for_project(project),
            variant: query_variant.into_report_json(),
            // Most results have 1 measure, and a `Vec` makes room for 4 with its first entry.
            measures: Vec::with_capacity(1),
        });
    }
    let Some(report_result) = report_iteration.last_mut() else {
        debug_assert!(false, "the report result was just pushed");
        return;
    };

    let measure_uuid = query_measure.uuid;
    if report_result
        .measures
        .last()
        .is_none_or(|report_measure| report_measure.measure.uuid != measure_uuid)
    {
        report_result.measures.push(PendingMeasure {
            measure: query_measure.into_json_for_project(project),
            metrics: Vec::with_capacity(1),
            bare_check: None,
        });
    }
    let Some(report_measure) = report_result.measures.last_mut() else {
        debug_assert!(false, "the report measure was just pushed");
        return;
    };

    let QueryMetric {
        id: _,
        uuid,
        report_benchmark_id: _,
        measure_id: _,
        name,
        value,
    } = query_metric;
    if report_measure
        .metrics
        .last()
        .is_none_or(|report_metric| report_metric.uuid != uuid)
    {
        report_measure.metrics.push(JsonReportMetric {
            uuid,
            name,
            value: value.into(),
            boundaries: Vec::new(),
            changepoint_thresholds: Vec::new(),
        });
    }

    if let Some((query_threshold, query_model, query_boundary)) = report_boundary {
        let is_bare = query_threshold.is_bare();
        let report_boundary = JsonReportBoundary {
            threshold: query_threshold.into_threshold_model_json_for_project(project, query_model),
            boundary: query_boundary.into_json(),
        };
        if is_bare {
            report_measure.bare_check =
                Some((report_boundary.threshold.clone(), report_boundary.boundary));
        }
        let Some(report_metric) = report_measure.metrics.last_mut() else {
            debug_assert!(false, "the report metric was just pushed");
            return;
        };
        report_metric.boundaries.push(report_boundary);
    }
}

/// One report result under construction.
///
/// The deprecated metric triple is reconstructed from a measure's `value` row and its
/// siblings, which are only all in hand once the last row of that measure has been
/// read, so the results are built in this shape and finished at the end.
struct PendingResult {
    iteration: Iteration,
    benchmark: JsonBenchmark,
    variant: JsonReportVariant,
    measures: Vec<PendingMeasure>,
}

/// One measure of a report result under construction.
struct PendingMeasure {
    measure: JsonMeasure,
    metrics: Vec<JsonReportMetric>,
    bare_check: Option<(JsonThresholdModel, JsonBoundary)>,
}

impl PendingResult {
    fn into_json(self) -> JsonReportResult {
        let Self {
            iteration,
            benchmark,
            variant,
            measures,
        } = self;
        JsonReportResult {
            iteration,
            benchmark,
            variant,
            measures: measures
                .into_iter()
                .map(PendingMeasure::into_json)
                .collect(),
        }
    }
}

impl PendingMeasure {
    /// Fill in the deprecated `metric`, `threshold`, and `boundary` fields.
    ///
    /// The metric triple is the `value` row and its `lower_value`/`upper_value`
    /// siblings, and the threshold and boundary are the ones that checked the `value`
    /// row.
    ///
    /// A measure that named no `value` at all has no triple to reconstruct, so all
    /// three deprecated fields are absent. Only a BMF v1 payload can report that
    /// shape, and its metrics are stored, billed, and returned like any other.
    fn into_json(self) -> JsonReportMeasure {
        let Self {
            measure,
            mut metrics,
            bare_check,
        } = self;

        for report_metric in &mut metrics {
            report_metric
                .boundaries
                .sort_by_key(|check| check.threshold.uuid);
        }

        let named = |name: &MetricName| -> Option<&JsonReportMetric> {
            metrics
                .iter()
                .find(|report_metric| report_metric.name == *name)
        };
        let value = named(&MetricName::value());
        let metric = value.map(|value| JsonMetricTriple {
            uuid: value.uuid,
            value: value.value,
            lower_value: named(&MetricName::lower_value()).map(|metric| metric.value),
            upper_value: named(&MetricName::upper_value()).map(|metric| metric.value),
        });
        let (threshold, boundary) = bare_check.map_or((None, None), |(threshold, boundary)| {
            (Some(threshold), Some(boundary))
        });

        JsonReportMeasure {
            measure,
            metrics,
            metric,
            threshold,
            boundary,
        }
    }
}

/// Compute the report counts with aggregate queries, without loading the results or alerts.
fn get_report_counts(
    conn: &mut DbConnection,
    report_id: ReportId,
) -> Result<JsonReportCounts, HttpError> {
    // Only count benchmarks that have at least one metric,
    // matching the inner join used to build the full results JSON.
    let results = schema::report_benchmark::table
        .filter(schema::report_benchmark::report_id.eq(report_id))
        .inner_join(schema::metric::table)
        .group_by(schema::report_benchmark::iteration)
        .order(schema::report_benchmark::iteration.asc())
        .select((
            schema::report_benchmark::iteration,
            // A `report_benchmark` row is exactly one variant, which is exactly one
            // result, so this agrees with the count taken from the loaded results.
            diesel::dsl::count(schema::report_benchmark::id).aggregate_distinct(),
            // Every measure with a metric row, whatever it named, because that is
            // exactly the set the loaded results carry.
            diesel::dsl::count(schema::metric::measure_id).aggregate_distinct(),
            // A metric row is one variant, measure, and metric name: one line.
            diesel::dsl::count(schema::metric::id),
        ))
        .load::<(Iteration, i64, i64, i64)>(conn)
        .map_err(resource_not_found_err!(ReportBenchmark, report_id))?
        .into_iter()
        .map(
            |(_iteration, benchmarks, measures, lines)| JsonReportIterationCounts {
                benchmarks: u32::try_from(benchmarks).unwrap_or(u32::MAX),
                measures: u32::try_from(measures).unwrap_or(u32::MAX),
                lines: u32::try_from(lines).unwrap_or(u32::MAX),
            },
        )
        .collect();

    let mut alerts = JsonReportAlertsCounts::default();
    schema::alert::table
        .inner_join(
            schema::boundary::table
                .inner_join(schema::metric::table.inner_join(schema::report_benchmark::table)),
        )
        .filter(schema::report_benchmark::report_id.eq(report_id))
        .group_by(schema::alert::status)
        .select((schema::alert::status, diesel::dsl::count_star()))
        .load::<(AlertStatus, i64)>(conn)
        .map_err(resource_not_found_err!(Alert, report_id))?
        .into_iter()
        .for_each(|(status, count)| {
            // The GROUP BY yields at most one row per status,
            // so a direct assignment suffices for the active count.
            let count = u32::try_from(count).unwrap_or(u32::MAX);
            alerts.total = alerts.total.saturating_add(count);
            if matches!(status, AlertStatus::Active) {
                alerts.active = count;
            }
        });

    Ok(JsonReportCounts { results, alerts })
}

/// Compute the report counts from already loaded results and alerts.
fn report_counts(results: &JsonReportResults, alerts: &JsonReportAlerts) -> JsonReportCounts {
    let results = results
        .iter()
        .map(|iteration| {
            let measures = iteration
                .iter()
                .flat_map(|result| {
                    result
                        .measures
                        .iter()
                        .map(|report_measure| report_measure.measure.uuid)
                })
                .collect::<HashSet<_>>();
            let lines = iteration
                .iter()
                .flat_map(|result| &result.measures)
                .map(|report_measure| report_measure.metrics.len())
                .sum::<usize>();
            JsonReportIterationCounts {
                benchmarks: u32::try_from(iteration.len()).unwrap_or(u32::MAX),
                measures: u32::try_from(measures.len()).unwrap_or(u32::MAX),
                lines: u32::try_from(lines).unwrap_or(u32::MAX),
            }
        })
        .collect();

    let active = alerts
        .iter()
        .filter(|alert| matches!(alert.status, AlertStatus::Active))
        .count();
    JsonReportCounts {
        results,
        alerts: JsonReportAlertsCounts {
            total: u32::try_from(alerts.len()).unwrap_or(u32::MAX),
            active: u32::try_from(active).unwrap_or(u32::MAX),
        },
    }
}

#[cfg(feature = "plus")]
fn get_report_job(
    conn: &mut DbConnection,
    report_id: ReportId,
) -> Result<Option<JobUuid>, HttpError> {
    schema::job::table
        .filter(schema::job::report_id.eq(report_id))
        .select(schema::job::uuid)
        .first(conn)
        .optional()
        .map_err(|e| {
            issue_error(
                "Failed to query job for report",
                &format!("report id: {report_id}"),
                e,
            )
        })
}

/// What every alert of one report needs from the report itself.
struct ReportAlertContext {
    id: ReportId,
    uuid: ReportUuid,
    head_id: HeadId,
    version_id: VersionId,
    spec_id: Option<SpecId>,
}

fn get_report_alerts(
    conn: &mut DbConnection,
    project: &QueryProject,
    report: &ReportAlertContext,
) -> Result<JsonReportAlerts, HttpError> {
    let &ReportAlertContext {
        id: report_id,
        uuid: report_uuid,
        head_id,
        version_id,
        spec_id,
    } = report;
    let alerts = schema::alert::table
        // The alert names its boundary, the boundary names its metric row, and that
        // row names both the report benchmark it landed in and the variant it was
        // measured under. Each hop is an identifier seek off the hop before it, and
        // the two bound rows hang off the metric row by name.
        .inner_join(schema::boundary::table.on(schema::boundary::id.eq(schema::alert::boundary_id)))
        .inner_join(schema::metric::table.on(schema::metric::id.eq(schema::boundary::metric_id)))
        .inner_join(
            schema::report_benchmark::table
                .on(schema::report_benchmark::id.eq(schema::metric::report_benchmark_id)),
        )
        .inner_join(
            schema::benchmark::table
                .on(schema::benchmark::id.eq(schema::report_benchmark::benchmark_id)),
        )
        .inner_join(
            schema::variant::table
                .on(schema::variant::id.eq(schema::report_benchmark::variant_id)),
        )
        .left_join(bound_join!(metric_lower_value, MetricName::lower_value()))
        .left_join(bound_join!(metric_upper_value, MetricName::upper_value()))
        .filter(schema::report_benchmark::report_id.eq(report_id))
        // Two variants of one benchmark tie on every other key, so the alert
        // identifier is what makes the order total.
        .order((
            schema::report_benchmark::iteration.asc(),
            schema::benchmark::name.asc(),
            schema::alert::id.asc(),
        ))
        .select((
            schema::report_benchmark::iteration,
            QueryAlert::as_select(),
            QueryBenchmark::as_select(),
            QueryVariant::as_select(),
            QueryBoundary::as_select(),
            QueryMetric::as_select(),
            metric_lower_value.field(schema::metric::value).nullable(),
            metric_upper_value.field(schema::metric::value).nullable(),
        ))
        .load::<(
            Iteration,
            QueryAlert,
            QueryBenchmark,
            QueryVariant,
            QueryBoundary,
            QueryMetric,
            Option<f64>,
            Option<f64>,
        )>(conn)
        .map_err(resource_not_found_err!(Alert, report_id))?;

    let mut report_alerts = Vec::new();
    for (
        iteration,
        query_alert,
        query_benchmark,
        query_variant,
        query_boundary,
        query_metric,
        lower_value,
        upper_value,
    ) in alerts
    {
        let json_alert = query_alert.into_json_for_report(
            conn,
            project,
            AlertContext {
                report_uuid,
                head_id,
                version_id,
                spec_id,
                iteration,
                query_benchmark,
                query_variant,
                query_boundary,
                query_metric,
                lower_value,
                upper_value,
            },
        )?;
        report_alerts.push(json_alert);
    }

    Ok(report_alerts)
}

#[derive(Debug, diesel::Insertable)]
#[diesel(table_name = report_table)]
pub struct InsertReport {
    pub uuid: ReportUuid,
    pub idempotency_key: Option<ReportIdempotencyKey>,
    pub user_id: Option<UserId>,
    pub project_key_id: Option<ProjectKeyId>,
    pub ci_access_id: Option<CiAccessId>,
    pub repository: Option<Url>,
    pub pull_request: Option<PullRequestNumber>,
    pub project_id: ProjectId,
    pub head_id: HeadId,
    pub version_id: VersionId,
    pub testbed_id: TestbedId,
    pub spec_id: Option<SpecId>,
    pub bmf_version: BmfVersion,
    pub adapter: Adapter,
    pub start_time: DateTime,
    pub end_time: DateTime,
    pub created: DateTime,
}

impl InsertReport {
    #[cfg(feature = "plus")]
    crate::macros::rate_limit::fn_rate_limit!(report, Report);

    #[expect(clippy::too_many_arguments, reason = "report has many dimensions")]
    pub fn from_json(
        idempotency_key: Option<ReportIdempotencyKey>,
        api_actor: &ApiActor,
        origin: ReportOrigin,
        project_id: ProjectId,
        head_id: HeadId,
        version_id: VersionId,
        testbed_id: TestbedId,
        spec_id: Option<SpecId>,
        report: &JsonNewReport,
        bmf_version: BmfVersion,
        adapter: Adapter,
        now: DateTime,
    ) -> Self {
        let ReportOrigin {
            repository,
            pull_request,
        } = origin;
        Self {
            uuid: ReportUuid::new(),
            idempotency_key,
            user_id: api_actor.user_id(),
            project_key_id: api_actor.project_key_id(),
            ci_access_id: api_actor.ci_access_id(),
            repository,
            pull_request,
            project_id,
            head_id,
            version_id,
            testbed_id,
            spec_id,
            bmf_version,
            adapter,
            start_time: report.start_time,
            end_time: report.end_time,
            created: now,
        }
    }
}

/// Upsert the metric count summary for a report.
///
/// On first call for a `report_id`, inserts the count.
/// On subsequent calls, atomically adds `metric_count` to the existing total,
/// clamped to `i32::MAX` to prevent silent overflow. Without the clamp, `SQLite`
/// would store the sum as i64 but Diesel reads it back via `sqlite3_value_int()`
/// which silently truncates to 32 bits.
pub fn upsert_metric_count(
    conn: &mut DbConnection,
    report_id: ReportId,
    metric_count: i32,
) -> diesel::QueryResult<()> {
    use crate::macros::sql::min;

    diesel::insert_into(schema::metric_count_by_report::table)
        .values((
            schema::metric_count_by_report::report_id.eq(report_id),
            schema::metric_count_by_report::metric_count.eq(metric_count),
        ))
        .on_conflict(schema::metric_count_by_report::report_id)
        .do_update()
        .set(schema::metric_count_by_report::metric_count.eq(min(
            schema::metric_count_by_report::metric_count + metric_count,
            i32::MAX,
        )))
        .execute(conn)?;
    Ok(())
}

/// Clear what an earlier try at a report's results wrote before it failed or a restart cut it
/// short, so the report is as its submit left it.
pub async fn clear_earlier_try(context: &ApiContext, report_id: ReportId) -> Result<(), HttpError> {
    clear_results(context, report_id).await?;
    let parse: (Option<Adapter>, Option<ParseOutcome>) = schema::report::table
        .filter(schema::report::id.eq(report_id))
        .select((
            schema::report::resolved_adapter,
            schema::report::parse_outcome,
        ))
        .first(auth_conn!(context))
        .map_err(resource_not_found_err!(Report, report_id))?;
    if parse == (None, None) {
        return Ok(());
    }
    diesel::update(schema::report::table.filter(schema::report::id.eq(report_id)))
        .set((
            schema::report::resolved_adapter.eq(None::<Adapter>),
            schema::report::parse_outcome.eq(None::<ParseOutcome>),
        ))
        .execute(write_conn!(context))
        .map_err(|e| {
            issue_error(
                "Failed to clear report parse",
                &format!("Failed to clear the parse of report ({report_id})."),
                e,
            )
        })?;
    Ok(())
}

/// Delete the results that processing wrote to a report before it was whole.
///
/// Its `report_benchmark` rows go in chunks, then its count of metrics. Its warnings stay, since
/// its submit wrote some of them, and processing writes its own only in the transaction that
/// makes the report whole.
///
/// Each step is idempotent, so a restart in the middle leaves what the next try clears.
pub async fn clear_results(context: &ApiContext, report_id: ReportId) -> Result<(), HttpError> {
    delete_report_benchmarks(context, report_id)
        .await
        .map_err(|e| {
            issue_error(
                "Failed to clear report results",
                &format!("Failed to clear the results of report ({report_id}):"),
                e,
            )
        })?;
    let counted = diesel::select(diesel::dsl::exists(
        schema::metric_count_by_report::table
            .filter(schema::metric_count_by_report::report_id.eq(report_id)),
    ))
    .get_result::<bool>(auth_conn!(context))
    .map_err(|e| {
        issue_error(
            "Failed to read report metric count",
            &format!("Failed to read the metric count of report ({report_id}):"),
            e,
        )
    })?;
    if counted {
        diesel::delete(
            schema::metric_count_by_report::table
                .filter(schema::metric_count_by_report::report_id.eq(report_id)),
        )
        .execute(write_conn!(context))
        .map_err(|e| {
            issue_error(
                "Failed to clear report metric count",
                &format!("Failed to clear the metric count of report ({report_id}):"),
                e,
            )
        })?;
    }
    Ok(())
}

/// Delete a report's `report_benchmark` rows and what cascades from them, in chunks.
///
/// Each chunk of [`DELETE_CHUNK_SIZE`] is its own write statement, so a large report never holds
/// the single writer connection for its whole cascade. A report with no results takes only a read.
/// Each write deletes only this report's rows, even if another report's row has since taken an ID
/// that the chunk read.
pub async fn delete_report_benchmarks(
    context: &ApiContext,
    report_id: ReportId,
) -> Result<(), DeleteResultsError> {
    loop {
        let report_benchmark_ids = schema::report_benchmark::table
            .filter(schema::report_benchmark::report_id.eq(report_id))
            .select(schema::report_benchmark::id)
            .limit(DELETE_CHUNK_SIZE)
            .load::<ReportBenchmarkId>(auth_conn!(context))
            .map_err(DeleteResultsError::Read)?;
        if report_benchmark_ids.is_empty() {
            return Ok(());
        }
        diesel::delete(
            schema::report_benchmark::table
                // SQLite would otherwise read every remaining row of the report for each chunk.
                .filter((schema::report_benchmark::report_id + 0).eq(report_id))
                .filter(schema::report_benchmark::id.eq_any(report_benchmark_ids)),
        )
        .execute(write_conn!(context))
        .map_err(DeleteResultsError::Delete)?;
    }
}

/// Why a chunk of a report's results could not be deleted.
#[derive(Debug, thiserror::Error)]
pub enum DeleteResultsError {
    #[error(transparent)]
    Connection(#[from] HttpError),
    #[error("Failed to read a chunk of a report's results: {0}")]
    Read(diesel::result::Error),
    #[error("Failed to delete a chunk of a report's results: {0}")]
    Delete(diesel::result::Error),
}

/// Number of `report_benchmark` rows deleted per write statement when
/// deleting a report's results.
///
/// Bounds how long each delete holds the single
/// writer connection (validated at ~1s per chunk against a production-scale
/// report).
pub const DELETE_CHUNK_SIZE: i64 = 1024;

/// SQL that holds for a report whose results others may read, by its `report_id` column: one
/// with no job, or a job's report that is whole, since its job's duration commits with the last of
/// its results. A job's report that is part written can still fail, and its failure clears what it
/// wrote.
pub(crate) fn whole_report(report_id: &str) -> String {
    format!(
        "(NOT EXISTS (SELECT 1 FROM job WHERE job.report_id = {report_id}) \
         OR EXISTS (SELECT 1 FROM job_duration_by_report \
         WHERE job_duration_by_report.report_id = {report_id}))"
    )
}

#[cfg(test)]
mod tests {
    use diesel::{ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _, SelectableHelper as _};

    use bencher_json::{
        DateTime, JsonReportAlertsCounts, JsonReportIterationCounts, ParameterFilter, ParameterSet,
        RunContext,
        project::{alert::AlertStatus, boundary::BoundaryLimit},
    };

    use crate::{
        context::DbConnection,
        schema,
        test_util::{
            BranchIds, create_alert, create_base_entities, create_benchmark, create_boundary,
            create_branch_with_head, create_head_version, create_measure, create_metric,
            create_model, create_named_metric, create_report, create_report_benchmark,
            create_report_benchmark_for_variant, create_testbed, create_threshold,
            create_threshold_with_dimensions, create_variant, create_version, get_empty_variant,
            setup_test_db,
        },
    };

    use super::{
        GitHubLinking, QueryReport, ReportId, ReportMode, ReportOrigin, ResultsQuery,
        get_report_counts, report_counts, report_results_query,
    };
    use crate::macros::sql::last_insert_rowid;
    use crate::model::project::{
        ProjectId,
        measure::MeasureId,
        testbed::TestbedId,
        threshold::{ThresholdId, model::ModelId},
    };

    /// The repository and the number that a run context with these values gives a report.
    fn origin(
        repository: Option<&str>,
        pull_request: Option<&str>,
    ) -> (Option<String>, Option<u64>) {
        let context = [
            ("bencher.dev/v0/ci/repository", repository),
            ("bencher.dev/v0/ci/pull_request", pull_request),
        ]
        .into_iter()
        .filter_map(|(key, value)| Some((key.to_owned(), value?.to_owned())))
        .collect();
        let ReportOrigin {
            repository,
            pull_request,
        } = ReportOrigin::take(&mut RunContext(context));
        (repository.map(String::from), pull_request.map(u64::from))
    }

    // Kills: a password, a token in the user name, a query, or a fragment that is stored, a URL that
    // is dropped for one of them, and a limit that counts what is not stored or that is off by one.
    #[test]
    fn a_repository_is_a_web_url_with_nothing_but_its_path() {
        const WIDGETS: &str = "https://github.com/acme/widgets";
        let long = |len: usize| format!("https://a.b/{}", "c".repeat(len - "https://a.b/".len()));
        for (sent, stored) in [
            (WIDGETS.to_owned(), WIDGETS.to_owned()),
            (
                "http://git.example:8443/group/sub/project".to_owned(),
                "http://git.example:8443/group/sub/project".to_owned(),
            ),
            (
                "https://user:secret@github.com/acme/widgets".to_owned(),
                WIDGETS.to_owned(),
            ),
            (
                "https://secret@github.com/acme/widgets?token=secret#secret".to_owned(),
                WIDGETS.to_owned(),
            ),
            (long(1024), long(1024)),
            (format!("{}?{}", long(1024), "q".repeat(4096)), long(1024)),
        ] {
            assert_eq!(origin(Some(&sent), None), (Some(stored), None), "{sent}");
        }
        for dropped in [
            "",
            "acme/widgets",
            "github.com/acme/widgets",
            "git@github.com:acme/widgets.git",
            "ssh://git@github.com/acme/widgets",
            "file:///home/acme/widgets",
            "javascript:alert(1)",
            "https://",
            &long(1025),
        ] {
            assert_eq!(
                origin(Some(dropped), Some("7")),
                (None, Some(7)),
                "{dropped}"
            );
        }
    }

    // Kills: a number that is no pull request's or that the database cannot hold, which would fail
    // the run, and one bad value that drops the other.
    #[test]
    fn a_pull_request_is_a_positive_number() {
        let repository = Some("https://github.com/acme/widgets");
        let stored = repository.map(ToOwned::to_owned);
        for (sent, number) in [
            ("1", Some(1)),
            ("9223372036854775807", Some(i64::MAX.unsigned_abs())),
            ("0", None),
            ("-7", None),
            ("", None),
            ("7.0", None),
            ("refs/pull/7/merge", None),
            ("9223372036854775808", None),
        ] {
            assert_eq!(
                origin(repository, Some(sent)),
                (stored.clone(), number),
                "{sent}"
            );
        }
        assert_eq!(origin(None, None), (None, None));
    }

    fn test_logger() -> slog::Logger {
        slog::Logger::root(slog::Discard, slog::o!())
    }

    struct ReportFixture {
        project_id: ProjectId,
        branch: BranchIds,
        testbed_id: TestbedId,
        report_id: ReportId,
    }

    fn create_report_fixture(conn: &mut DbConnection) -> ReportFixture {
        let base = create_base_entities(conn);
        let branch = create_branch_with_head(
            conn,
            base.project_id,
            "00000000-0000-0000-0000-000000000010",
            "main",
            "main",
            "00000000-0000-0000-0000-000000000020",
        );
        let testbed_id = create_testbed(
            conn,
            base.project_id,
            "00000000-0000-0000-0000-000000000030",
            "localhost",
            "localhost",
        );
        let version_id = create_version(
            conn,
            base.project_id,
            "00000000-0000-0000-0000-000000000040",
            0,
            None,
        );
        create_head_version(conn, branch.head_id, version_id);
        let report_id = create_report(
            conn,
            "00000000-0000-0000-0000-000000000050",
            base.project_id,
            branch.head_id,
            version_id,
            testbed_id,
        );
        ReportFixture {
            project_id: base.project_id,
            branch,
            testbed_id,
            report_id,
        }
    }

    #[test]
    #[expect(clippy::too_many_lines, reason = "test data setup")]
    fn get_report_counts_per_iteration() {
        let mut conn = setup_test_db();
        let fixture = create_report_fixture(&mut conn);

        let measure_one = create_measure(
            &mut conn,
            fixture.project_id,
            "00000000-0000-0000-0000-000000000060",
            "Latency",
            "latency",
        );
        let measure_two = create_measure(
            &mut conn,
            fixture.project_id,
            "00000000-0000-0000-0000-000000000061",
            "Throughput",
            "throughput",
        );
        let benchmark_one = create_benchmark(
            &mut conn,
            fixture.project_id,
            "00000000-0000-0000-0000-000000000070",
            "bench_one",
            "bench-one",
        );
        let benchmark_two = create_benchmark(
            &mut conn,
            fixture.project_id,
            "00000000-0000-0000-0000-000000000071",
            "bench_two",
            "bench-two",
        );

        // Iteration 0: two benchmarks, each with both measures
        let report_benchmark = create_report_benchmark(
            &mut conn,
            "00000000-0000-0000-0000-000000000080",
            fixture.report_id,
            0,
            benchmark_one,
        );
        create_metric(
            &mut conn,
            "00000000-0000-0000-0000-000000000090",
            report_benchmark,
            measure_one,
            1.0,
        );
        create_metric(
            &mut conn,
            "00000000-0000-0000-0000-000000000091",
            report_benchmark,
            measure_two,
            2.0,
        );
        let report_benchmark = create_report_benchmark(
            &mut conn,
            "00000000-0000-0000-0000-000000000081",
            fixture.report_id,
            0,
            benchmark_two,
        );
        create_metric(
            &mut conn,
            "00000000-0000-0000-0000-000000000092",
            report_benchmark,
            measure_one,
            3.0,
        );
        create_metric(
            &mut conn,
            "00000000-0000-0000-0000-000000000093",
            report_benchmark,
            measure_two,
            4.0,
        );
        // A second metric name on a measure is one more line, not one more measure
        create_named_metric(
            &mut conn,
            "00000000-0000-0000-0000-000000000096",
            report_benchmark,
            measure_one,
            &"p99".parse().expect("Failed to parse the metric name"),
            4.5,
        );

        // Iteration 1: two benchmarks, only the first measure
        let report_benchmark = create_report_benchmark(
            &mut conn,
            "00000000-0000-0000-0000-000000000082",
            fixture.report_id,
            1,
            benchmark_one,
        );
        create_metric(
            &mut conn,
            "00000000-0000-0000-0000-000000000094",
            report_benchmark,
            measure_one,
            5.0,
        );
        let report_benchmark = create_report_benchmark(
            &mut conn,
            "00000000-0000-0000-0000-000000000083",
            fixture.report_id,
            1,
            benchmark_two,
        );
        create_metric(
            &mut conn,
            "00000000-0000-0000-0000-000000000095",
            report_benchmark,
            measure_one,
            6.0,
        );

        // A benchmark with no metrics is excluded, matching the full results JSON
        let benchmark_three = create_benchmark(
            &mut conn,
            fixture.project_id,
            "00000000-0000-0000-0000-000000000072",
            "bench_three",
            "bench-three",
        );
        create_report_benchmark(
            &mut conn,
            "00000000-0000-0000-0000-000000000084",
            fixture.report_id,
            0,
            benchmark_three,
        );

        let counts =
            get_report_counts(&mut conn, fixture.report_id).expect("Failed to get report counts");
        assert_eq!(
            counts.results,
            vec![
                JsonReportIterationCounts {
                    benchmarks: 2,
                    measures: 2,
                    lines: 5,
                },
                JsonReportIterationCounts {
                    benchmarks: 2,
                    measures: 1,
                    lines: 2,
                },
            ]
        );
        assert_eq!(counts.alerts, JsonReportAlertsCounts::default());
    }

    #[test]
    fn get_report_counts_empty_report() {
        let mut conn = setup_test_db();
        let fixture = create_report_fixture(&mut conn);

        let counts =
            get_report_counts(&mut conn, fixture.report_id).expect("Failed to get report counts");
        assert_eq!(counts.results, Vec::new());
        assert_eq!(counts.alerts, JsonReportAlertsCounts::default());
    }

    #[test]
    #[expect(clippy::too_many_lines, reason = "test data setup")]
    fn get_report_counts_alerts() {
        let mut conn = setup_test_db();
        let fixture = create_report_fixture(&mut conn);

        let measure_id = create_measure(
            &mut conn,
            fixture.project_id,
            "00000000-0000-0000-0000-000000000060",
            "Latency",
            "latency",
        );
        let benchmark_one = create_benchmark(
            &mut conn,
            fixture.project_id,
            "00000000-0000-0000-0000-000000000070",
            "bench_one",
            "bench-one",
        );
        let benchmark_two = create_benchmark(
            &mut conn,
            fixture.project_id,
            "00000000-0000-0000-0000-000000000071",
            "bench_two",
            "bench-two",
        );
        let threshold_id = create_threshold(
            &mut conn,
            fixture.project_id,
            fixture.branch.branch_id,
            fixture.testbed_id,
            measure_id,
            "00000000-0000-0000-0000-0000000000a0",
        );
        let model_id = create_model(
            &mut conn,
            threshold_id,
            "00000000-0000-0000-0000-0000000000b0",
            0,
        );

        let report_benchmark = create_report_benchmark(
            &mut conn,
            "00000000-0000-0000-0000-000000000080",
            fixture.report_id,
            0,
            benchmark_one,
        );
        let metric_id = create_metric(
            &mut conn,
            "00000000-0000-0000-0000-000000000090",
            report_benchmark,
            measure_id,
            1.0,
        );
        let boundary_id = create_boundary(
            &mut conn,
            "00000000-0000-0000-0000-0000000000c0",
            metric_id,
            threshold_id,
            model_id,
        );
        create_alert(
            &mut conn,
            "00000000-0000-0000-0000-0000000000d0",
            boundary_id,
            BoundaryLimit::Upper,
            AlertStatus::Active,
        );

        let report_benchmark = create_report_benchmark(
            &mut conn,
            "00000000-0000-0000-0000-000000000081",
            fixture.report_id,
            0,
            benchmark_two,
        );
        let metric_id = create_metric(
            &mut conn,
            "00000000-0000-0000-0000-000000000091",
            report_benchmark,
            measure_id,
            2.0,
        );
        let boundary_id = create_boundary(
            &mut conn,
            "00000000-0000-0000-0000-0000000000c1",
            metric_id,
            threshold_id,
            model_id,
        );
        create_alert(
            &mut conn,
            "00000000-0000-0000-0000-0000000000d1",
            boundary_id,
            BoundaryLimit::Upper,
            AlertStatus::Dismissed,
        );

        let counts =
            get_report_counts(&mut conn, fixture.report_id).expect("Failed to get report counts");
        assert_eq!(
            counts.alerts,
            JsonReportAlertsCounts {
                total: 2,
                active: 1,
            }
        );
    }

    #[test]
    #[expect(clippy::too_many_lines, reason = "test data setup")]
    fn into_json_full_and_collapsed_agree() {
        let mut conn = setup_test_db();
        let fixture = create_report_fixture(&mut conn);

        let measure_id = create_measure(
            &mut conn,
            fixture.project_id,
            "00000000-0000-0000-0000-000000000060",
            "Latency",
            "latency",
        );
        let benchmark_one = create_benchmark(
            &mut conn,
            fixture.project_id,
            "00000000-0000-0000-0000-000000000070",
            "bench_one",
            "bench-one",
        );
        let benchmark_two = create_benchmark(
            &mut conn,
            fixture.project_id,
            "00000000-0000-0000-0000-000000000071",
            "bench_two",
            "bench-two",
        );
        let threshold_id = create_threshold(
            &mut conn,
            fixture.project_id,
            fixture.branch.branch_id,
            fixture.testbed_id,
            measure_id,
            "00000000-0000-0000-0000-0000000000a0",
        );
        let model_id = create_model(
            &mut conn,
            threshold_id,
            "00000000-0000-0000-0000-0000000000b0",
            0,
        );

        let report_benchmark = create_report_benchmark(
            &mut conn,
            "00000000-0000-0000-0000-000000000080",
            fixture.report_id,
            0,
            benchmark_one,
        );
        let metric_id = create_metric(
            &mut conn,
            "00000000-0000-0000-0000-000000000090",
            report_benchmark,
            measure_id,
            1.0,
        );
        let boundary_id = create_boundary(
            &mut conn,
            "00000000-0000-0000-0000-0000000000c0",
            metric_id,
            threshold_id,
            model_id,
        );
        create_alert(
            &mut conn,
            "00000000-0000-0000-0000-0000000000d0",
            boundary_id,
            BoundaryLimit::Upper,
            AlertStatus::Active,
        );
        let report_benchmark = create_report_benchmark(
            &mut conn,
            "00000000-0000-0000-0000-000000000081",
            fixture.report_id,
            0,
            benchmark_two,
        );
        create_metric(
            &mut conn,
            "00000000-0000-0000-0000-000000000091",
            report_benchmark,
            measure_id,
            2.0,
        );

        let log = test_logger();
        let load_report = |conn: &mut DbConnection| -> QueryReport {
            schema::report::table
                .filter(schema::report::id.eq(fixture.report_id))
                .select(QueryReport::as_select())
                .first(conn)
                .expect("Failed to load report")
        };

        let full = load_report(&mut conn)
            .into_json(
                &log,
                &mut conn,
                ReportMode::Full,
                GitHubLinking::Unavailable,
            )
            .expect("Failed to convert full report");
        let results = full.results.as_ref().expect("Full report missing results");
        let alerts = full.alerts.as_ref().expect("Full report missing alerts");
        assert_eq!(full.counts, report_counts(results, alerts));

        let collapsed = load_report(&mut conn)
            .into_json(
                &log,
                &mut conn,
                ReportMode::Collapsed,
                GitHubLinking::Unavailable,
            )
            .expect("Failed to convert collapsed report");
        assert!(collapsed.results.is_none());
        assert!(collapsed.alerts.is_none());

        assert_eq!(full.counts, collapsed.counts);
        assert_eq!(
            full.counts.results,
            vec![JsonReportIterationCounts {
                benchmarks: 2,
                measures: 1,
                lines: 2,
            }]
        );
        assert_eq!(
            full.counts.alerts,
            JsonReportAlertsCounts {
                total: 1,
                active: 1,
            }
        );
    }

    /// A measure that named no `value` is returned like any other, carrying its metrics
    /// and no deprecated metric triple. The counts have to count it too, or the
    /// same report is two measures from the endpoint that loads its results and one
    /// from the endpoint that counts them.
    #[test]
    fn full_and_collapsed_counts_agree_for_a_value_less_measure() {
        let mut conn = setup_test_db();
        let fixture = create_report_fixture(&mut conn);

        let latency = create_measure(
            &mut conn,
            fixture.project_id,
            "00000000-0000-0000-0000-000000000060",
            "Latency",
            "latency",
        );
        let throughput = create_measure(
            &mut conn,
            fixture.project_id,
            "00000000-0000-0000-0000-000000000061",
            "Throughput",
            "throughput",
        );
        let benchmark_id = create_benchmark(
            &mut conn,
            fixture.project_id,
            "00000000-0000-0000-0000-000000000070",
            "bench",
            "bench",
        );
        let report_benchmark = create_report_benchmark(
            &mut conn,
            "00000000-0000-0000-0000-000000000080",
            fixture.report_id,
            0,
            benchmark_id,
        );

        // One measure with a point estimate, one measure with only a percentile.
        create_metric(
            &mut conn,
            "00000000-0000-0000-0000-000000000090",
            report_benchmark,
            latency,
            1.0,
        );
        create_named_metric(
            &mut conn,
            "00000000-0000-0000-0000-000000000091",
            report_benchmark,
            throughput,
            &"p99".parse().expect("Failed to parse the metric name"),
            2.0,
        );

        let log = test_logger();
        let load_report = |conn: &mut DbConnection| -> QueryReport {
            schema::report::table
                .filter(schema::report::id.eq(fixture.report_id))
                .select(QueryReport::as_select())
                .first(conn)
                .expect("Failed to load report")
        };

        let full = load_report(&mut conn)
            .into_json(
                &log,
                &mut conn,
                ReportMode::Full,
                GitHubLinking::Unavailable,
            )
            .expect("Failed to convert full report");
        let collapsed = load_report(&mut conn)
            .into_json(
                &log,
                &mut conn,
                ReportMode::Collapsed,
                GitHubLinking::Unavailable,
            )
            .expect("Failed to convert collapsed report");

        let returned = full
            .results
            .as_ref()
            .and_then(|results| results.first())
            .and_then(|iteration| iteration.first())
            .map(|result| result.measures.len())
            .expect("the full report carries its results");
        assert_eq!(returned, 2, "both measures are returned");

        assert_eq!(full.counts, collapsed.counts);
        assert_eq!(
            full.counts.results,
            vec![JsonReportIterationCounts {
                benchmarks: 1,
                measures: 2,
                lines: 2,
            }],
            "the measure that named no point estimate is counted by both"
        );
    }

    #[test]
    fn last_insert_rowid_returns_report_id() {
        let mut conn = setup_test_db();
        let base = create_base_entities(&mut conn);
        let branch = create_branch_with_head(
            &mut conn,
            base.project_id,
            "00000000-0000-0000-0000-000000000010",
            "main",
            "main",
            "00000000-0000-0000-0000-000000000020",
        );
        let testbed_id = create_testbed(
            &mut conn,
            base.project_id,
            "00000000-0000-0000-0000-000000000030",
            "localhost",
            "localhost",
        );
        let version_id = create_version(
            &mut conn,
            base.project_id,
            "00000000-0000-0000-0000-000000000040",
            0,
            None,
        );
        create_head_version(&mut conn, branch.head_id, version_id);

        let report_uuid = "00000000-0000-0000-0000-000000000050";

        // Insert a report and immediately call last_insert_rowid inside a transaction
        let (rowid, select_id) = conn
            .immediate_transaction(|conn| {
                diesel::insert_into(schema::report::table)
                    .values((
                        schema::report::uuid.eq(report_uuid),
                        schema::report::project_id.eq(base.project_id),
                        schema::report::head_id.eq(branch.head_id),
                        schema::report::version_id.eq(version_id),
                        schema::report::testbed_id.eq(testbed_id),
                        schema::report::adapter.eq(0),
                        schema::report::start_time.eq(DateTime::TEST),
                        schema::report::end_time.eq(DateTime::TEST),
                        schema::report::created.eq(DateTime::TEST),
                    ))
                    .execute(conn)?;

                let rowid = diesel::select(last_insert_rowid()).get_result::<ReportId>(conn)?;
                let select_id: ReportId = schema::report::table
                    .filter(schema::report::uuid.eq(report_uuid))
                    .select(schema::report::id)
                    .first(conn)?;

                diesel::QueryResult::Ok((rowid, select_id))
            })
            .expect("Transaction failed");

        assert_eq!(rowid, select_id);
    }

    #[test]
    fn last_insert_rowid_matches_second_report() {
        let mut conn = setup_test_db();
        let base = create_base_entities(&mut conn);
        let branch = create_branch_with_head(
            &mut conn,
            base.project_id,
            "00000000-0000-0000-0000-000000000010",
            "main",
            "main",
            "00000000-0000-0000-0000-000000000020",
        );
        let testbed_id = create_testbed(
            &mut conn,
            base.project_id,
            "00000000-0000-0000-0000-000000000030",
            "localhost",
            "localhost",
        );
        let version_id = create_version(
            &mut conn,
            base.project_id,
            "00000000-0000-0000-0000-000000000040",
            0,
            None,
        );
        create_head_version(&mut conn, branch.head_id, version_id);

        // Insert first report
        diesel::insert_into(schema::report::table)
            .values((
                schema::report::uuid.eq("00000000-0000-0000-0000-000000000050"),
                schema::report::project_id.eq(base.project_id),
                schema::report::head_id.eq(branch.head_id),
                schema::report::version_id.eq(version_id),
                schema::report::testbed_id.eq(testbed_id),
                schema::report::adapter.eq(0),
                schema::report::start_time.eq(DateTime::TEST),
                schema::report::end_time.eq(DateTime::TEST),
                schema::report::created.eq(DateTime::TEST),
            ))
            .execute(&mut conn)
            .expect("Failed to insert first report");

        // Insert second report and verify last_insert_rowid points to the second one
        let second_uuid = "00000000-0000-0000-0000-000000000051";
        let (rowid, select_id) = conn
            .immediate_transaction(|conn| {
                diesel::insert_into(schema::report::table)
                    .values((
                        schema::report::uuid.eq(second_uuid),
                        schema::report::project_id.eq(base.project_id),
                        schema::report::head_id.eq(branch.head_id),
                        schema::report::version_id.eq(version_id),
                        schema::report::testbed_id.eq(testbed_id),
                        schema::report::adapter.eq(0),
                        schema::report::start_time.eq(DateTime::TEST),
                        schema::report::end_time.eq(DateTime::TEST),
                        schema::report::created.eq(DateTime::TEST),
                    ))
                    .execute(conn)?;

                let rowid = diesel::select(last_insert_rowid()).get_result::<ReportId>(conn)?;
                let select_id: ReportId = schema::report::table
                    .filter(schema::report::uuid.eq(second_uuid))
                    .select(schema::report::id)
                    .first(conn)?;

                diesel::QueryResult::Ok((rowid, select_id))
            })
            .expect("Transaction failed");

        // last_insert_rowid should match the SECOND report, not the first
        assert_eq!(rowid, select_id);
        // And it should NOT be the first report's id
        let first_id: ReportId = schema::report::table
            .filter(schema::report::uuid.eq("00000000-0000-0000-0000-000000000050"))
            .select(schema::report::id)
            .first(&mut conn)
            .expect("Failed to get first report id");
        assert_ne!(rowid, first_id);
    }

    #[test]
    fn upsert_metric_count_clamps_at_i32_max() {
        use super::upsert_metric_count;

        let mut conn = setup_test_db();
        let base = create_base_entities(&mut conn);
        let branch = create_branch_with_head(
            &mut conn,
            base.project_id,
            "00000000-0000-0000-0000-000000000010",
            "main",
            "main",
            "00000000-0000-0000-0000-000000000020",
        );
        let testbed_id = create_testbed(
            &mut conn,
            base.project_id,
            "00000000-0000-0000-0000-000000000030",
            "localhost",
            "localhost",
        );
        let version_id = create_version(
            &mut conn,
            base.project_id,
            "00000000-0000-0000-0000-000000000040",
            0,
            None,
        );
        create_head_version(&mut conn, branch.head_id, version_id);

        // Insert a report to get a valid ReportId
        let report_id: ReportId = conn
            .immediate_transaction(|conn| {
                diesel::insert_into(schema::report::table)
                    .values((
                        schema::report::uuid.eq("00000000-0000-0000-0000-000000000050"),
                        schema::report::project_id.eq(base.project_id),
                        schema::report::head_id.eq(branch.head_id),
                        schema::report::version_id.eq(version_id),
                        schema::report::testbed_id.eq(testbed_id),
                        schema::report::adapter.eq(0),
                        schema::report::start_time.eq(DateTime::TEST),
                        schema::report::end_time.eq(DateTime::TEST),
                        schema::report::created.eq(DateTime::TEST),
                    ))
                    .execute(conn)?;

                diesel::select(last_insert_rowid()).get_result::<ReportId>(conn)
            })
            .expect("Failed to insert report");

        // First upsert: set metric_count to i32::MAX
        upsert_metric_count(&mut conn, report_id, i32::MAX).expect("First upsert failed");

        let count: i32 = schema::metric_count_by_report::table
            .filter(schema::metric_count_by_report::report_id.eq(report_id))
            .select(schema::metric_count_by_report::metric_count)
            .first(&mut conn)
            .expect("Failed to read metric count");
        assert_eq!(count, i32::MAX);

        // Second upsert: adding 1 would overflow without the clamp
        upsert_metric_count(&mut conn, report_id, 1).expect("Second upsert failed");

        let count: i32 = schema::metric_count_by_report::table
            .filter(schema::metric_count_by_report::report_id.eq(report_id))
            .select(schema::metric_count_by_report::metric_count)
            .first(&mut conn)
            .expect("Failed to read metric count after overflow attempt");
        // Should be clamped at i32::MAX, not wrapped/truncated
        assert_eq!(count, i32::MAX);
    }

    /// Every metric carries the boundary that checked it, with that boundary's own
    /// threshold and model, and a metric without a boundary carries nothing.
    ///
    /// The thresholds are both created before either model, so a threshold identifier
    /// never equals its own model identifier. Following the wrong foreign key therefore
    /// returns the other row rather than no row at all.
    #[test]
    #[expect(clippy::too_many_lines, reason = "test data setup")]
    fn report_results_check_follows_the_boundary() {
        let mut conn = setup_test_db();
        let fixture = create_report_fixture(&mut conn);

        // A branch, a testbed, and a measure carry one threshold at most, so two
        // thresholds need two measures.
        let measure_one = create_measure(
            &mut conn,
            fixture.project_id,
            "00000000-0000-0000-0000-000000000060",
            "Latency",
            "latency",
        );
        let measure_two = create_measure(
            &mut conn,
            fixture.project_id,
            "00000000-0000-0000-0000-000000000061",
            "Throughput",
            "throughput",
        );

        let threshold_one = create_threshold(
            &mut conn,
            fixture.project_id,
            fixture.branch.branch_id,
            fixture.testbed_id,
            measure_one,
            "00000000-0000-0000-0000-0000000000a0",
        );
        let threshold_two = create_threshold(
            &mut conn,
            fixture.project_id,
            fixture.branch.branch_id,
            fixture.testbed_id,
            measure_two,
            "00000000-0000-0000-0000-0000000000a1",
        );
        // Create the models in the opposite order, so that neither threshold shares an
        // identifier with its own model.
        let model_two = create_model(
            &mut conn,
            threshold_two,
            "00000000-0000-0000-0000-0000000000b1",
            0,
        );
        let model_one = create_model(
            &mut conn,
            threshold_one,
            "00000000-0000-0000-0000-0000000000b0",
            0,
        );

        let mut add_result =
            |benchmark_index: u8,
             measure_id: MeasureId,
             threshold_model: Option<(ThresholdId, ModelId)>| {
                let benchmark_id = create_benchmark(
                    &mut conn,
                    fixture.project_id,
                    &format!("00000000-0000-0000-0000-00000000007{benchmark_index}"),
                    &format!("bench_{benchmark_index}"),
                    &format!("bench-{benchmark_index}"),
                );
                let report_benchmark = create_report_benchmark(
                    &mut conn,
                    &format!("00000000-0000-0000-0000-00000000008{benchmark_index}"),
                    fixture.report_id,
                    0,
                    benchmark_id,
                );
                let metric_id = create_metric(
                    &mut conn,
                    &format!("00000000-0000-0000-0000-00000000009{benchmark_index}"),
                    report_benchmark,
                    measure_id,
                    1.0,
                );
                if let Some((threshold_id, model_id)) = threshold_model {
                    create_boundary(
                        &mut conn,
                        &format!("00000000-0000-0000-0000-0000000000c{benchmark_index}"),
                        metric_id,
                        threshold_id,
                        model_id,
                    );
                }
            };
        add_result(0, measure_one, Some((threshold_one, model_one)));
        add_result(1, measure_two, Some((threshold_two, model_two)));
        add_result(2, measure_one, None);

        let results: Vec<ResultsQuery> = report_results_query(fixture.report_id)
            .load(&mut conn)
            .expect("Failed to load report results");

        let report_boundaries = results
            .iter()
            .map(|(_, benchmark, _, _, _, report_boundary)| {
                (
                    benchmark.name.to_string(),
                    report_boundary
                        .as_ref()
                        .map(|(threshold, model, boundary)| {
                            (
                                threshold.uuid.to_string(),
                                model.uuid.to_string(),
                                boundary.uuid.to_string(),
                            )
                        }),
                )
            })
            .collect::<Vec<_>>();

        assert_eq!(
            report_boundaries,
            vec![
                (
                    "bench_0".to_owned(),
                    Some((
                        "00000000-0000-0000-0000-0000000000a0".to_owned(),
                        "00000000-0000-0000-0000-0000000000b0".to_owned(),
                        "00000000-0000-0000-0000-0000000000c0".to_owned(),
                    ))
                ),
                (
                    "bench_1".to_owned(),
                    Some((
                        "00000000-0000-0000-0000-0000000000a1".to_owned(),
                        "00000000-0000-0000-0000-0000000000b1".to_owned(),
                        "00000000-0000-0000-0000-0000000000c1".to_owned(),
                    ))
                ),
                ("bench_2".to_owned(), None),
            ]
        );
    }

    // Kills a page that expands no report when its first is over the limit, one that expands a
    // report that passes it, one that counts a metric once however many thresholds checked it, and
    // one that leaves out what makes a metric large.
    #[test]
    fn a_page_expands_its_reports_up_to_a_limit() {
        let mut conn = setup_test_db();
        let fixture = create_report_fixture(&mut conn);
        let uuid = |kind: u8, n: usize| format!("00000000-0000-0000-00{kind:02x}-{n:012}");
        let reports = |conn: &mut DbConnection| {
            schema::report::table
                .order(schema::report::id)
                .select(QueryReport::as_select())
                .load::<QueryReport>(conn)
                .unwrap()
        };
        let first = reports(&mut conn).remove(0);
        let mut report_ids = vec![fixture.report_id];
        for n in 1..3 {
            report_ids.push(create_report(
                &mut conn,
                &uuid(1, n),
                fixture.project_id,
                first.head_id,
                first.version_id,
                fixture.testbed_id,
            ));
        }
        let measure_id = create_measure(&mut conn, fixture.project_id, &uuid(2, 0), "Time", "time");
        // 4 keys of 64 characters at values as long take more than 512 bytes, and less than twice.
        let parameters = (0..4)
            .map(|n| (n.to_string().repeat(64), "x".repeat(64).into()))
            .collect::<serde_json::Map<_, _>>();
        let parameters: ParameterSet = serde_json::from_value(parameters.into()).unwrap();
        let [short, long] = [
            ("short", ParameterSet::default()),
            (&"x".repeat(1024), parameters.clone()),
        ]
        .map(|(name, parameters)| {
            let slug = name.get(..1).unwrap();
            let uuid = uuid(3, name.len());
            let benchmark_id = create_benchmark(&mut conn, fixture.project_id, &uuid, name, slug);
            let variant_id = if parameters.is_empty() {
                get_empty_variant(&mut conn, benchmark_id)
            } else {
                create_variant(&mut conn, benchmark_id, &parameters)
            };
            (benchmark_id, variant_id)
        });
        let mut metrics = Vec::new();
        for (n, (report, (benchmark_id, variant_id))) in
            [(0, short), (0, short), (1, short), (2, long)]
                .into_iter()
                .enumerate()
        {
            let report_benchmark = create_report_benchmark_for_variant(
                &mut conn,
                &uuid(4, n),
                report_ids[report],
                i32::try_from(n).unwrap(),
                benchmark_id,
                variant_id,
            );
            metrics.push(create_metric(
                &mut conn,
                &uuid(5, n),
                report_benchmark,
                measure_id,
                1.0,
            ));
        }
        // The second report's metric, which 2 thresholds checked.
        for (n, parameters) in [None, Some(ParameterFilter::new(vec![parameters]))]
            .into_iter()
            .enumerate()
        {
            let threshold_id = create_threshold_with_dimensions(
                &mut conn,
                fixture.project_id,
                fixture.branch.branch_id,
                fixture.testbed_id,
                parameters,
                measure_id,
                None,
                &uuid(6, n),
            );
            let model_id = create_model(&mut conn, threshold_id, &uuid(7, n), 0);
            create_boundary(&mut conn, &uuid(8, n), metrics[2], threshold_id, model_id);
        }

        let reports = reports(&mut conn);
        let expanded = (0..10)
            .map(|limit| QueryReport::expanded_len(&mut conn, &reports, limit).unwrap())
            .collect::<Vec<_>>();
        // The reports count for 2, 3, and 4.
        assert_eq!(expanded, [1, 1, 1, 1, 1, 2, 2, 2, 2, 3]);
        assert_eq!(QueryReport::expanded_len(&mut conn, &[], 0).unwrap(), 0);
    }
}
