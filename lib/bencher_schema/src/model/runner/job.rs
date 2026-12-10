use std::{collections::BTreeMap, sync::Arc};

use bencher_callback::{CallbackKey, SealedRequest};
use bencher_github_client::GitHubHost;
use bencher_json::{
    BmfVersion, DateTime, ImageDigest, JobStatus, JobUuid, JsonJob, JsonJobConfig, Priority,
    ReportUuid, Timeout,
    project::{
        github::LinkedRepositoryStatus,
        report::{Adapter, JsonReportSettings, ParseOutcome},
    },
    runner::{
        JsonIterationOutput, JsonJobControl, JsonJobOutput, JsonNewCallback, JsonNewJobGitHub,
        JsonNewRunJobControl, job::JsonNewRunJob,
    },
};
use camino::Utf8PathBuf;
use diesel::{
    BoolExpressionMethods as _, ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _,
    result::QueryResult,
};
use dropshot::{ClientErrorStatusCode, HttpError};
use tokio::sync::Mutex;

use slog::Logger;

use crate::{
    auth_conn,
    context::{ApiContext, Callbacks, DbConnection, ProcessingClaim},
    error::{bad_request_error, conflict_error, issue_error, resource_not_found_err},
    macros::{
        fn_get::{fn_from_uuid, fn_get, fn_get_id, fn_get_uuid},
        sql::last_insert_rowid,
    },
    model::{
        organization::{OrganizationId, plan::PlanKind},
        project::{
            ProjectId, QueryProject,
            branch::{BranchId, UpdateBranch, head_version::HeadVersionId},
            linked_repository::QueryLinkedRepository,
            report::{
                InsertReport, QueryReport, ReportId, clear_results,
                results::{Detection, ReportBmfVersion, parse_payloads},
                warning::ReportWarnings,
            },
        },
        runner::{
            InsertJobCallback, InsertJobGitHub, QueryJobCallbackView, QueryJobGitHubView,
            QueryRunner, RunnerId, SourceIp,
            job_execution::{
                ExecutionPosition, ExecutionSide, ExecutionStatus, InsertJobExecution,
                JobExecutionId, JobExecutions, QueryJobExecution, UpdateJobExecution, end_job,
                sync_job_status,
            },
            job_outcome::{AssembleError, assemble_results, is_unparsable},
        },
        spec::{QuerySpec, SpecId},
        user::{actor::ApiActor, public::PublicUser},
    },
    schema::{self, job as job_table},
    write_conn, write_transaction,
};

crate::macros::typed_id::typed_id!(JobId);

#[derive(
    Debug, Clone, diesel::Queryable, diesel::Identifiable, diesel::Associations, diesel::Selectable,
)]
#[diesel(table_name = job_table)]
#[diesel(belongs_to(QueryRunner, foreign_key = runner_id))]
pub struct QueryJob {
    pub id: JobId,
    pub uuid: JobUuid,
    pub organization_id: OrganizationId,
    pub project_id: ProjectId,
    pub report_id: ReportId,
    pub source_ip: SourceIp,
    pub spec_id: SpecId,
    pub config: JsonJobConfig,
    pub timeout: Timeout,
    pub priority: Priority,
    pub status: JobStatus,
    /// Why the job failed, recorded with its `Failed` status. A job failed before it was
    /// recorded here has its error in its stored output.
    pub error: Option<String>,
    pub runner_id: Option<RunnerId>,
    pub claimed: Option<DateTime>,
    pub started: Option<DateTime>,
    pub completed: Option<DateTime>,
    pub last_heartbeat: Option<DateTime>,
    pub last_billed_minute: Option<i32>,
    pub created: DateTime,
    pub modified: DateTime,
}

impl QueryJob {
    fn_get!(job, JobId);
    fn_get_id!(job, JobId, JobUuid);
    fn_get_uuid!(job, JobId, JobUuid);
    fn_from_uuid!(job, JobUuid, Job);

    #[cfg(feature = "plus")]
    pub fn runner_minutes_usage(
        conn: &mut DbConnection,
        organization_id: OrganizationId,
        start_time: DateTime,
        end_time: DateTime,
    ) -> Result<u32, HttpError> {
        schema::job_duration_by_report::table
            .inner_join(schema::report::table.inner_join(schema::project::table))
            .filter(schema::project::organization_id.eq(organization_id))
            .filter(schema::report::end_time.ge(start_time))
            .filter(schema::report::end_time.le(end_time))
            .select(diesel::dsl::sum(
                (schema::job_duration_by_report::job_duration + 59) / 60,
            ))
            .get_result::<Option<i64>>(conn)
            .map_err(|e| {
                issue_error(
                    "Failed to query runner minutes usage",
                    &format!("Failed to query runner minutes usage for organization ({organization_id}) between {start_time} and {end_time}."),
                    e,
                )
            })?
            .unwrap_or_default()
            .try_into()
            .map_err(|e| {
                issue_error(
                    "Failed to count runner minutes usage",
                    &format!("Failed to count runner minutes usage for organization ({organization_id}) between {start_time} and {end_time}."),
                    e,
                )
            })
    }

    /// Process a completed job's results into its report, whole or not at all, and an
    /// experiment's control results into its control report first.
    ///
    /// Looks up the report and branch, parses benchmark output via the adapter,
    /// creates metrics/alerts, counts a license's active series, and updates the report timestamps.
    /// The control's results get no threshold detection, and commit before the candidate's
    /// detection reads the history.
    ///
    /// A server can stop at any step, and a restart processes the job again. A report that its
    /// job's duration shows is whole is left as it is: the duration commits last, after the
    /// control's results, so its control is whole too. Otherwise what an earlier try wrote to
    /// either report is cleared before the results are written, and what this try wrote is cleared
    /// when it fails, so a failed job leaves neither report with results. A report that cannot be
    /// read or cleared defers the job to the next start.
    pub async fn process_results(
        &self,
        log: &Logger,
        context: &ApiContext,
        results: &[JsonIterationOutput],
        control: Option<&[JsonIterationOutput]>,
        now: DateTime,
    ) -> Result<(), ProcessResultsError> {
        if self
            .report_is_whole(context)
            .await
            .map_err(ProcessResultsError::Deferred)?
        {
            slog::info!(log, "Job's report already holds its results"; "job_id" => ?self.id);
            return Ok(());
        }
        let control_id = self
            .control_id(context)
            .await
            .map_err(ProcessResultsError::Deferred)?;
        with_retries(log, self.id, || self.clear_earlier_try(context, control_id))
            .await
            .map_err(ProcessResultsError::Deferred)?;

        let control = control.and_then(|control| {
            if control_id.is_none() {
                slog::warn!(log, "The control report was deleted, so only the candidate is processed"; "job_id" => ?self.id);
            }
            control_id.map(|control_id| (control_id, control))
        });
        let Err(error) = self
            .write_results(log, context, results, control, now)
            .await
        else {
            return Ok(());
        };
        if let Err(cleared) =
            with_retries(log, self.id, || self.clear_failed_try(context, control_id)).await
        {
            slog::error!(log, "Failed to clear a failed job's results"; "job_id" => ?self.id, "error" => %error);
            return Err(ProcessResultsError::Deferred(cleared));
        }
        Err(ProcessResultsError::Failed(error))
    }

    /// Whether the job's report holds its results whole: its duration commits with the last of
    /// them, in the transaction that records their parse and warnings.
    async fn report_is_whole(&self, context: &ApiContext) -> Result<bool, HttpError> {
        diesel::select(diesel::dsl::exists(
            schema::job_duration_by_report::table
                .filter(schema::job_duration_by_report::report_id.eq(self.report_id)),
        ))
        .get_result(auth_conn!(context))
        .map_err(|e| {
            issue_error(
                "Failed to read a job's duration",
                &format!("Failed to read the duration of job ({}).", self.id),
                e,
            )
        })
    }

    /// The control report of an experiment's job, made at submit, unless it was deleted since.
    async fn control_id(&self, context: &ApiContext) -> Result<Option<ReportId>, HttpError> {
        if self.config.control.is_none() {
            return Ok(None);
        }
        schema::report::table
            .filter(schema::report::id.eq(self.report_id))
            .select(schema::report::control_id)
            .first(auth_conn!(context))
            .map_err(resource_not_found_err!(Report, self.report_id))
    }

    /// Clear what an earlier try that a restart cut short wrote to the job's report and to its
    /// control report, so each is as its submit left it.
    async fn clear_earlier_try(
        &self,
        context: &ApiContext,
        control_id: Option<ReportId>,
    ) -> Result<(), HttpError> {
        clear_report(context, self.report_id).await?;
        if let Some(control_id) = control_id {
            clear_control(context, control_id).await?;
        }
        Ok(())
    }

    /// Clear what a failed try wrote: the job's report keeps its parse, which says why it failed,
    /// and the control report is as its submit left it.
    async fn clear_failed_try(
        &self,
        context: &ApiContext,
        control_id: Option<ReportId>,
    ) -> Result<(), HttpError> {
        clear_results(context, self.report_id).await?;
        if let Some(control_id) = control_id {
            clear_control(context, control_id).await?;
        }
        Ok(())
    }

    /// Write the job's results to its report, and an experiment's control results to its control
    /// report first. Each iteration commits on its own, and each report's parse, warnings, and
    /// times commit together after its last. The job's duration commits with the candidate's, last
    /// of all.
    async fn write_results(
        &self,
        log: &Logger,
        context: &ApiContext,
        results: &[JsonIterationOutput],
        control: Option<(ReportId, &[JsonIterationOutput])>,
        now: DateTime,
    ) -> Result<(), HttpError> {
        let mut query_report: QueryReport = schema::report::table
            .filter(schema::report::id.eq(self.report_id))
            .first(auth_conn!(context))
            .map_err(resource_not_found_err!(Report, self.report_id))?;

        // Look up the project for plan checks
        let query_project = QueryProject::get(auth_conn!(context), query_report.project_id)?;

        // TODO: Add a RunnerKey variant to ApiActor so runner-authenticated requests use auth_conn
        let api_actor = ApiActor::Public(PublicUser::Public(None));
        let plan_kind = PlanKind::new_for_job_results(context, &query_project, &api_actor).await?;

        let executions = QueryJobExecution::of_job(auth_conn!(context), self.id).map_err(|e| {
            issue_error(
                "Failed to read a job's executions",
                &format!("Failed to read the executions of job ({}).", self.id),
                e,
            )
        })?;
        let job_executions = JobExecutions {
            job: self.clone(),
            executions,
        };
        let processing = Processing {
            log,
            context,
            plan_kind: &plan_kind,
            query_project: &query_project,
            job_executions: &job_executions,
            now,
        };

        if let Some((control_id, control)) = control {
            self.write_control(&processing, control_id, control).await?;
        }
        self.write_candidate(&processing, &mut query_report, results)
            .await?;
        // The response for this report went out when the job was submitted,
        // so the count only raises the peak of the license's term.
        plan_kind
            .license_after_report(log, context, query_project.organization_id)
            .await;
        Ok(())
    }

    /// Write the candidate's results to the job's report, with the report's times and the job's
    /// duration, which counts the executions of both sides and marks the report whole.
    async fn write_candidate(
        &self,
        processing: &Processing<'_>,
        query_report: &mut QueryReport,
        results: &[JsonIterationOutput],
    ) -> Result<(), HttpError> {
        let (started, ended, duration_secs) = processing
            .job_executions
            .clock(ExecutionSide::Candidate, processing.now);
        let (start_time, end_time) = self.report_times(started, ended);
        #[expect(
            clippy::cast_possible_truncation,
            reason = "clamped to i32::MAX before cast"
        )]
        let job_duration = duration_secs.min(i64::from(i32::MAX)) as i32;

        let report_id = self.report_id;
        self.write_side(
            processing,
            query_report,
            results,
            ExecutionSide::Candidate,
            Detection::Check,
            |conn| {
                set_report_times(conn, report_id, start_time, end_time)?;
                insert_job_duration(conn, report_id, job_duration)
            },
        )
        .await?;

        #[cfg(feature = "otel")]
        {
            #[expect(
                clippy::cast_precision_loss,
                reason = "duration seconds fits comfortably in f64"
            )]
            let duration_f64 = duration_secs as f64;
            bencher_otel::ApiMeter::record(
                bencher_otel::ApiHistogram::JobRunDuration(self.priority),
                duration_f64,
            );
        }

        Ok(())
    }

    /// Write the control's results to the control report made at submit, with no threshold
    /// detection, and with its times.
    async fn write_control(
        &self,
        processing: &Processing<'_>,
        control_id: ReportId,
        results: &[JsonIterationOutput],
    ) -> Result<(), HttpError> {
        let mut control: QueryReport = schema::report::table
            .filter(schema::report::id.eq(control_id))
            .first(auth_conn!(processing.context))
            .map_err(resource_not_found_err!(Report, control_id))?;
        let (started, ended, _) = processing
            .job_executions
            .clock(ExecutionSide::Control, processing.now);
        let (start_time, end_time) = self.report_times(started, ended);
        self.write_side(
            processing,
            &mut control,
            results,
            ExecutionSide::Control,
            Detection::Skip,
            |conn| set_report_times(conn, control_id, start_time, end_time),
        )
        .await
    }

    /// Write one side's results to its report, and once every iteration is written, `finish` in
    /// the transaction that records the report's parse and warnings.
    async fn write_side<F>(
        &self,
        processing: &Processing<'_>,
        query_report: &mut QueryReport,
        results: &[JsonIterationOutput],
        side: ExecutionSide,
        detection: Detection,
        finish: F,
    ) -> Result<(), HttpError>
    where
        F: FnOnce(&mut DbConnection) -> QueryResult<()>,
    {
        let Processing {
            log,
            context,
            plan_kind,
            query_project,
            ..
        } = *processing;
        let branch_id = schema::head::table
            .filter(schema::head::id.eq(query_report.head_id))
            .select(schema::head::branch_id)
            .first(auth_conn!(context))
            .map_err(resource_not_found_err!(Head, query_report.head_id))?;

        // Each runner iteration is one report iteration. Each file parses on its own and merges
        // into its iteration, so with fold, the iterations fold and not the files.
        let parser = OutputParser::new(self, query_report, side);
        let iterations: Vec<Vec<&str>> = results.iter().map(|run| parser.payloads(run)).collect();
        query_report
            .process_iteration_results_then(
                log,
                context,
                branch_id,
                &iterations,
                parser.adapter,
                parser.settings,
                parser.report_version,
                ReportWarnings::default(),
                detection,
                plan_kind,
                #[cfg(feature = "otel")]
                self.priority,
                query_project,
                finish,
            )
            .await
    }

    /// A report's start and end, moved to the job's backdate if it has one.
    fn report_times(&self, started: DateTime, ended: DateTime) -> (DateTime, DateTime) {
        if let Some(backdate) = self.config.backdate {
            let elapsed = ended.into_inner() - started.into_inner();
            (backdate, DateTime::from(backdate.into_inner() + elapsed))
        } else {
            (started, ended)
        }
    }

    /// How a side's output parses, from the job's report.
    pub async fn output_parser(
        &self,
        context: &ApiContext,
        side: ExecutionSide,
    ) -> Result<OutputParser, HttpError> {
        let query_report: QueryReport = schema::report::table
            .filter(schema::report::id.eq(self.report_id))
            .first(auth_conn!(context))
            .map_err(resource_not_found_err!(Report, self.report_id))?;
        Ok(OutputParser::new(self, &query_report, side))
    }

    /// Convert to JSON for public API (config is not included); the caller selects `report_uuid`
    /// and `callback` in the same query as the job, so a list needs no lookup per job.
    pub fn into_json(
        self,
        conn: &mut DbConnection,
        report_uuid: ReportUuid,
        callback: Option<QueryJobCallbackView>,
    ) -> Result<JsonJob, HttpError> {
        self.into_json_with_github(conn, report_uuid, callback, None)
    }

    /// With the state of the job's GitHub post, which the caller selects in the same query too.
    pub fn into_json_with_github(
        self,
        conn: &mut DbConnection,
        report_uuid: ReportUuid,
        callback: Option<QueryJobCallbackView>,
        github: Option<QueryJobGitHubView>,
    ) -> Result<JsonJob, HttpError> {
        let runner_uuid = if let Some(runner_id) = self.runner_id {
            Some(QueryRunner::get(conn, runner_id)?.uuid)
        } else {
            None
        };

        let json_spec = QuerySpec::get(conn, self.spec_id)?.into_json();

        Ok(JsonJob {
            uuid: self.uuid,
            report: report_uuid,
            spec: json_spec,
            config: None,
            timeout: self.timeout,
            status: self.status,
            runner: runner_uuid,
            claimed: self.claimed,
            started: self.started,
            completed: self.completed,
            callback: callback.map(Into::into),
            github: github.map(Into::into),
            created: self.created,
            modified: self.modified,
            output: None,
        })
    }
}

/// Why a job's results were not processed.
#[derive(Debug, thiserror::Error)]
pub enum ProcessResultsError {
    /// Processing failed, and neither of the job's reports holds any of its results.
    #[error("{0}")]
    Failed(HttpError),
    /// A report could not be read or cleared, so it may hold an earlier try's results: the job
    /// stays `Completed`, and the next start processes it again.
    #[error("{0}")]
    Deferred(HttpError),
}

/// What processing a job's results reads on each side.
#[derive(Clone, Copy)]
struct Processing<'a> {
    log: &'a Logger,
    context: &'a ApiContext,
    plan_kind: &'a PlanKind,
    query_project: &'a QueryProject,
    job_executions: &'a JobExecutions,
    now: DateTime,
}

/// Set a report's start and end.
fn set_report_times(
    conn: &mut DbConnection,
    report_id: ReportId,
    start_time: DateTime,
    end_time: DateTime,
) -> QueryResult<()> {
    let updated = diesel::update(schema::report::table.filter(schema::report::id.eq(report_id)))
        .set((
            schema::report::start_time.eq(start_time),
            schema::report::end_time.eq(end_time),
        ))
        .execute(conn)?;
    if updated == 0 {
        return Err(diesel::result::Error::NotFound);
    }
    Ok(())
}

/// Clear a report's results and how it parsed, so it is as its submit left it.
async fn clear_report(context: &ApiContext, report_id: ReportId) -> Result<(), HttpError> {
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

/// Clear an experiment's control report as [`clear_report`] does, and its warnings too, which
/// only its processing writes, so it is as its submit left it.
async fn clear_control(context: &ApiContext, control_id: ReportId) -> Result<(), HttpError> {
    clear_report(context, control_id).await?;
    let warned = diesel::select(diesel::dsl::exists(
        schema::report_warning::table.filter(schema::report_warning::report_id.eq(control_id)),
    ))
    .get_result::<bool>(auth_conn!(context))
    .map_err(|e| {
        issue_error(
            "Failed to read report warnings",
            &format!("Failed to read the warnings of report ({control_id})."),
            e,
        )
    })?;
    if !warned {
        return Ok(());
    }
    diesel::delete(
        schema::report_warning::table.filter(schema::report_warning::report_id.eq(control_id)),
    )
    .execute(write_conn!(context))
    .map_err(|e| {
        issue_error(
            "Failed to clear report warnings",
            &format!("Failed to clear the warnings of report ({control_id})."),
            e,
        )
    })?;
    Ok(())
}

/// How a job's output parses: with its report's adapter, at the job's BMF version and settings.
pub struct OutputParser {
    adapter: Adapter,
    settings: JsonReportSettings,
    report_version: ReportBmfVersion,
    file_paths: Vec<Utf8PathBuf>,
}

impl OutputParser {
    /// How a side's output parses: the job's settings, with the side's own files.
    fn new(job: &QueryJob, report: &QueryReport, side: ExecutionSide) -> Self {
        let file_paths = match side {
            ExecutionSide::Candidate => job.config.file_paths.clone(),
            ExecutionSide::Control => job
                .config
                .control
                .as_ref()
                .and_then(|control| control.file_paths.clone()),
        };
        Self {
            adapter: report.adapter,
            settings: JsonReportSettings {
                adapter: Some(report.adapter),
                average: job.config.average,
                fold: job.config.fold,
                measures: job.config.measures.clone(),
                benchmark_prefix: job.config.benchmark_prefix.clone(),
            },
            report_version: ReportBmfVersion::job(report.bmf_version, job.config.bmf_version),
            file_paths: file_paths.unwrap_or_default(),
        }
    }

    /// Parse the runs of 1 execution, numbered from `iteration`, as the job's results parse, and
    /// keep nothing. The error names the first run whose output Bencher cannot read.
    pub fn parse_execution(
        &self,
        iteration: i32,
        runs: &[JsonIterationOutput],
    ) -> Result<(), String> {
        for (iteration, run) in (iteration..).zip(runs) {
            let payloads = self.payloads(run);
            parse_payloads(
                &payloads,
                self.adapter,
                &self.settings,
                self.report_version,
                &mut ReportWarnings::default(),
            )
            .map_err(|e| {
                format!(
                    "Failed to parse the output of iteration {iteration}: {}",
                    e.external_message
                )
            })?;
        }
        Ok(())
    }

    /// A run's payloads: its files in the job's file order, or else its stdout.
    fn payloads<'a>(&self, run: &'a JsonIterationOutput) -> Vec<&'a str> {
        if let Some(output) = &run.output {
            in_file_order(output, &self.file_paths)
        } else {
            run.stdout.as_deref().into_iter().collect()
        }
    }
}

/// The contents of a runner iteration's files, in the job's file order, then any file the
/// job did not list, in path order.
fn in_file_order<'a>(
    output: &'a BTreeMap<Utf8PathBuf, String>,
    file_paths: &[Utf8PathBuf],
) -> Vec<&'a str> {
    let mut output: BTreeMap<&Utf8PathBuf, &str> = output
        .iter()
        .map(|(path, contents)| (path, contents.as_str()))
        .collect();
    let mut files: Vec<&str> = file_paths
        .iter()
        .filter_map(|path| output.remove(path))
        .collect();
    files.extend(output.into_values());
    files
}

#[derive(Debug, diesel::Insertable)]
#[diesel(table_name = job_table)]
pub struct InsertJob {
    pub uuid: JobUuid,
    pub organization_id: OrganizationId,
    pub project_id: ProjectId,
    pub report_id: ReportId,
    pub source_ip: SourceIp,
    pub spec_id: SpecId,
    pub config: JsonJobConfig,
    pub timeout: Timeout,
    pub priority: Priority,
    pub status: JobStatus,
    pub created: DateTime,
    pub modified: DateTime,
}

impl InsertJob {
    #[expect(
        clippy::too_many_arguments,
        reason = "job creation has many dimensions"
    )]
    fn new(
        uuid: JobUuid,
        organization_id: OrganizationId,
        project_id: ProjectId,
        report_id: ReportId,
        source_ip: SourceIp,
        spec_id: SpecId,
        config: JsonJobConfig,
        timeout: Timeout,
        priority: Priority,
        now: DateTime,
    ) -> Self {
        Self {
            uuid,
            organization_id,
            project_id,
            report_id,
            source_ip,
            spec_id,
            config,
            timeout,
            priority,
            status: JobStatus::default(),
            created: now,
            modified: now,
        }
    }
}

/// Pre-validated job that is ready to be inserted once a report ID is available.
///
/// This separates async validation (registry checks, OCI digest resolution) from
/// the actual database insert, allowing callers to validate the job *before*
/// inserting the report — making report + job creation atomic.
pub struct PendingInsertJob {
    uuid: JobUuid,
    organization_id: OrganizationId,
    project_id: ProjectId,
    source_ip: SourceIp,
    spec_id: SpecId,
    config: JsonJobConfig,
    timeout: Timeout,
    priority: Priority,
    /// Whether the run asked to split its job.
    asked_split: bool,
    callback: Option<PendingCallback>,
    github: Option<JsonNewJobGitHub>,
}

impl PendingInsertJob {
    #[expect(
        clippy::too_many_arguments,
        reason = "job creation has many dimensions"
    )]
    pub async fn from_run(
        context: &ApiContext,
        query_project: &QueryProject,
        source_ip: SourceIp,
        spec_id: SpecId,
        plan_kind: &PlanKind,
        is_claimed: bool,
        new_run_job: JsonNewRunJob,
        settings: &JsonReportSettings,
        bmf_version: BmfVersion,
    ) -> Result<Self, HttpError> {
        let JsonNewRunJob {
            image,
            // The spec was resolved to `spec_id` with the testbed.
            spec: _,
            entrypoint,
            cmd,
            env,
            timeout,
            file_paths,
            build_time,
            file_size,
            iter,
            allow_failure,
            split,
            backdate,
            callback,
            github,
            control,
        } = new_run_job;

        // 1. Validate registry and resolve each image's digest
        let (image, digest) = resolve_image(context, query_project, image).await?;
        let control = if let Some(control) = control {
            Some(resolve_control(context, query_project, control).await?)
        } else {
            None
        };
        let registry_url: bencher_json::Url = context.registry_url().clone().into();

        // 2. Determine priority
        let priority = plan_kind.priority(is_claimed);

        // 3. Resolve timeout (clamped by plan tier)
        let timeout = resolve_timeout(timeout, plan_kind, is_claimed);

        // A job splits only for a claimed project on a paid plan, and otherwise runs 1 execution
        // at a time.
        let asked_split = split.unwrap_or_default();
        let split = (asked_split && is_claimed && plan_kind.is_paid()).then_some(true);

        // 4. Build config
        let config = JsonJobConfig {
            registry: registry_url,
            project: query_project.uuid,
            digest,
            image: Some(image),
            entrypoint,
            cmd,
            env,
            timeout,
            file_paths,
            build_time,
            file_size,
            average: settings.average,
            iter,
            fold: settings.fold,
            measures: settings.measures.clone(),
            benchmark_prefix: settings.benchmark_prefix.clone(),
            bmf_version: Some(bmf_version),
            allow_failure,
            split,
            backdate,
            control,
        };

        // 5. Seal the callback to the job now, so no crypto runs while the writer lock is held
        let uuid = JobUuid::new();
        let callback = callback
            .map(|callback| {
                PendingCallback::new(
                    &context.callback_key,
                    uuid,
                    plan_kind,
                    is_claimed,
                    &callback,
                )
            })
            .transpose()?;

        Ok(Self {
            uuid,
            organization_id: query_project.organization_id,
            project_id: query_project.id,
            source_ip,
            spec_id,
            config,
            timeout,
            priority,
            asked_split,
            callback,
            github,
        })
    }

    /// Whether the job splits, if the run asked it to.
    pub fn split(&self) -> Option<bool> {
        self.asked_split
            .then(|| self.config.split.unwrap_or_default())
    }

    /// Whether Bencher posts the job's GitHub check and comment.
    pub fn posts_to_github(&self) -> bool {
        self.github.is_some()
    }

    /// Whether the job has a callback, and if so, whether the callback was skipped.
    #[cfg(feature = "otel")]
    pub fn callback_skipped(&self) -> Option<bool> {
        self.callback
            .as_ref()
            .map(|callback| matches!(callback, PendingCallback::Skipped))
    }

    /// Finalize the pending job with a report ID and insert it into the database, and for an
    /// experiment, its control report.
    ///
    /// Accepts a `&mut DbConnection` and `DateTime` directly so it can be called
    /// inside a diesel `transaction()` closure for atomicity with the report insert.
    pub fn insert(
        self,
        conn: &mut DbConnection,
        report_id: ReportId,
        now: DateTime,
    ) -> QueryResult<JobId> {
        let Self {
            uuid,
            organization_id,
            project_id,
            source_ip,
            spec_id,
            config,
            timeout,
            priority,
            asked_split: _,
            callback,
            github,
        } = self;
        let is_experiment = config.control.is_some();
        let bmf_version = config.bmf_version;
        let insert_job = InsertJob::new(
            uuid,
            organization_id,
            project_id,
            report_id,
            source_ip,
            spec_id,
            config,
            timeout,
            priority,
            now,
        );
        diesel::insert_into(schema::job::table)
            .values(&insert_job)
            .execute(conn)?;
        let job_id = diesel::select(last_insert_rowid()).get_result::<JobId>(conn)?;

        if let Some(callback) = callback {
            match callback {
                PendingCallback::Sealed(sealed) => InsertJobCallback::pending(job_id, sealed, now),
                PendingCallback::Skipped => InsertJobCallback::skipped(job_id, now),
            }
            .insert(conn)?;
        }
        if let Some(github) = github {
            InsertJobGitHub::pending(job_id, github, now).insert(conn)?;
        }
        if is_experiment {
            insert_control_report(conn, report_id, bmf_version, now)?;
        }
        Ok(job_id)
    }
}

/// Make an experiment's control report beside its candidate report, with no results: on the head
/// and at the version the candidate head was cloned from, or for a head with no start point, on
/// the candidate head at the candidate's version. The control's branch is unarchived, as any
/// report unarchives its branch.
fn insert_control_report(
    conn: &mut DbConnection,
    candidate_id: ReportId,
    bmf_version: Option<BmfVersion>,
    now: DateTime,
) -> QueryResult<()> {
    let candidate: QueryReport = schema::report::table
        .filter(schema::report::id.eq(candidate_id))
        .first(conn)?;
    let start_point: Option<HeadVersionId> = schema::head::table
        .filter(schema::head::id.eq(candidate.head_id))
        .select(schema::head::start_point_id)
        .first(conn)?;
    let (head_id, version_id) = if let Some(start_point) = start_point {
        schema::head_version::table
            .filter(schema::head_version::id.eq(start_point))
            .select((
                schema::head_version::head_id,
                schema::head_version::version_id,
            ))
            .first(conn)?
    } else {
        (candidate.head_id, candidate.version_id)
    };
    let insert = InsertReport::control(
        &candidate,
        head_id,
        version_id,
        ReportBmfVersion::job(candidate.bmf_version, bmf_version).version,
        now,
    );
    diesel::insert_into(schema::report::table)
        .values(&insert)
        .execute(conn)?;
    let control_id = diesel::select(last_insert_rowid()).get_result::<ReportId>(conn)?;
    diesel::update(schema::report::table.filter(schema::report::id.eq(candidate_id)))
        .set(schema::report::control_id.eq(control_id))
        .execute(conn)?;
    let branch_id: BranchId = schema::head::table
        .filter(schema::head::id.eq(head_id))
        .select(schema::head::branch_id)
        .first(conn)?;
    diesel::update(
        schema::branch::table
            .filter(schema::branch::id.eq(branch_id))
            .filter(schema::branch::archived.is_not_null()),
    )
    .set(&UpdateBranch::unarchive())
    .execute(conn)?;
    Ok(())
}

/// A run's callback: sealed to its job for a claimed project on a paid plan, and skipped otherwise.
enum PendingCallback {
    Sealed(SealedRequest),
    Skipped,
}

impl PendingCallback {
    fn new(
        key: &CallbackKey,
        job: JobUuid,
        plan_kind: &PlanKind,
        is_claimed: bool,
        callback: &JsonNewCallback,
    ) -> Result<Self, HttpError> {
        if is_claimed && plan_kind.is_paid() {
            let plaintext = serde_json::to_vec(callback).map_err(|e| {
                issue_error(
                    "Failed to serialize job callback",
                    &format!("Failed to serialize the callback for job ({job})."),
                    e,
                )
            })?;
            key.seal(job, &plaintext).map(Self::Sealed).map_err(|e| {
                issue_error(
                    "Failed to seal job callback",
                    &format!("Failed to seal the callback for job ({job})."),
                    e,
                )
            })
        } else {
            Ok(Self::Skipped)
        }
    }
}

/// Refuse the dispatch with no token that an older `bencher run` sends for a detached run, which
/// Bencher no longer mints a token for, before the run creates anything.
pub fn check_tokenless_dispatch(callback: Option<&JsonNewCallback>) -> Result<(), HttpError> {
    if callback.is_some_and(JsonNewCallback::is_tokenless_dispatch) {
        Err(bad_request_error(TOKENLESS_DISPATCH))
    } else {
        Ok(())
    }
}

/// Refuse a run whose GitHub check and comment Bencher could never post, before it creates anything.
///
/// It makes no GitHub call, so it cannot know whether the installation has approved the app's
/// permissions; the post finds that out.
pub async fn check_job_github(
    context: &ApiContext,
    query_project: &QueryProject,
    is_claimed: bool,
    github: Option<&JsonNewJobGitHub>,
) -> Result<(), HttpError> {
    let Some(github) = github else {
        return Ok(());
    };
    let Some(app) = context.github_app.as_deref() else {
        return Err(bad_request_error(NO_APP_TO_POST));
    };
    let host = app.host();
    let api_url = github
        .api_url
        .clone()
        .map(url::Url::try_from)
        .transpose()
        .map_err(|e| bad_request_error(format!("Invalid GitHub API URL: {e}")))?
        .unwrap_or_else(|| GitHubHost::default().api());
    if !host.is_api(&api_url) {
        return Err(conflict_error(format!(
            "This detached run is on the GitHub API at ({}), but this Bencher server posts only to the GitHub at ({host}), so Bencher cannot post this detached run's check and pull request comment. Run it against a Bencher server for that GitHub, or run without `--detach` to post them from the workflow.",
            api_url.as_str().trim_end_matches('/')
        )));
    }
    context.check_github_license(host).await?;
    let slug = &query_project.slug;
    if !is_claimed {
        return Err(conflict_error(format!(
            "Project ({slug}) is not claimed, so it has no linked GitHub repository for Bencher to post this detached run's check and pull request comment to. Claim the project, then link the repository in its Settings."
        )));
    }
    let link = QueryLinkedRepository::get(auth_conn!(context), query_project.id)
        .map_err(resource_not_found_err!(LinkedRepository, query_project))?;
    let Some(link) = link else {
        return Err(conflict_error(format!(
            "Project ({slug}) has no linked GitHub repository, so Bencher cannot post this detached run's check and pull request comment. Link the repository in the project's Settings."
        )));
    };
    let full_name = &link.full_name;
    if link.status == LinkedRepositoryStatus::Disconnected {
        return Err(conflict_error(format!(
            "The GitHub repository ({full_name}) linked to project ({slug}) is disconnected, so Bencher cannot post this detached run's check and pull request comment. Reconnect it in the project's Settings."
        )));
    }
    if link.repository_id != github.repository_id {
        return Err(conflict_error(format!(
            "This detached run is in the GitHub repository with ID {repository}, but project ({slug}) is linked to the GitHub repository ({full_name}). Bencher posts a check and pull request comment only to the project's linked repository.",
            repository = github.repository_id
        )));
    }
    Ok(())
}

const NO_APP_TO_POST: &str = "This server has no GitHub App, so Bencher cannot post this detached run's check and pull request comment. Run without `--detach` to post them from the workflow.";
const TOKENLESS_DISPATCH: &str = "This detached run's callback is the GitHub Actions dispatch with no token that `bencher run` v0.6.16 and v0.6.17 send, and Bencher no longer sends it. Upgrade the Bencher CLI: a newer release asks Bencher to post the GitHub Check and pull request comment instead.";

/// An image of the run, in the project's registry, with its digest.
async fn resolve_image(
    context: &ApiContext,
    query_project: &QueryProject,
    image: bencher_json::ImageReference,
) -> Result<(bencher_json::ImageReference, ImageDigest), HttpError> {
    let registry_url = context.registry_url();
    let registry_host = registry_url
        .host_str()
        .ok_or_else(|| bad_request_error(format!("Registry URL has no host: {registry_url}")))?;
    image
        .validate_registry(registry_host, registry_url.port_or_known_default())
        .map_err(|e| bad_request_error(e.to_string()))?;
    let digest = resolve_digest(&image, &query_project.uuid, context.oci_storage()).await?;
    Ok((image, digest))
}

/// An experiment's control as the job stores it, with its image resolved as the candidate's is.
async fn resolve_control(
    context: &ApiContext,
    query_project: &QueryProject,
    control: JsonNewRunJobControl,
) -> Result<JsonJobControl, HttpError> {
    let JsonNewRunJobControl {
        image,
        entrypoint,
        cmd,
        env,
        file_paths,
        file_size,
    } = control;
    let (image, digest) = resolve_image(context, query_project, image).await?;
    Ok(JsonJobControl {
        digest,
        image: Some(image),
        entrypoint,
        cmd,
        env,
        file_paths,
        file_size,
    })
}

async fn resolve_digest(
    image: &bencher_json::ImageReference,
    project_uuid: &bencher_json::ProjectUuid,
    oci_storage: &bencher_oci_storage::OciStorage,
) -> Result<ImageDigest, HttpError> {
    if image.is_digest() {
        image
            .reference()
            .parse()
            .map_err(|e| bad_request_error(format!("Invalid image digest for `{image}`: {e}")))
    } else {
        let tag: bencher_oci_storage::Tag = image
            .reference()
            .parse()
            .map_err(|e| bad_request_error(format!("Invalid image tag for `{image}`: {e}")))?;
        let oci_digest = oci_storage
            .resolve_tag(project_uuid, &tag)
            .await
            .map_err(|e| {
                let msg = format!("Failed to resolve image tag for `{image}`: {e}");
                if e.status_code().is_server_error() {
                    issue_error(&msg, &msg, e)
                } else {
                    bad_request_error(msg)
                }
            })?;
        oci_digest.as_str().parse().map_err(|e| {
            bad_request_error(format!(
                "Failed to parse resolved digest for `{image}`: {e}"
            ))
        })
    }
}

/// Resolve the job timeout, clamping to plan-tier maximums.
/// - Unclaimed: max 1 min
/// - Free (`PlanKind::None`): max 5 min
/// - Plus (Metered/Licensed): default 1 hour, no upper bound
fn resolve_timeout(requested: Option<Timeout>, plan_kind: &PlanKind, is_claimed: bool) -> Timeout {
    if !is_claimed {
        return requested.map_or(Timeout::UNCLAIMED_MAX, |t| {
            t.clamp_max(Timeout::UNCLAIMED_MAX)
        });
    }
    match plan_kind {
        PlanKind::None => requested.map_or(Timeout::FREE_MAX, |t| t.clamp_max(Timeout::FREE_MAX)),
        PlanKind::Metered(_) | PlanKind::Licensed(_) => requested.unwrap_or(Timeout::PLUS_DEFAULT),
    }
}

/// Insert the job duration summary for a report.
///
/// Uses `on_conflict.do_nothing()` for idempotency: the first write wins.
fn insert_job_duration(
    conn: &mut DbConnection,
    report_id: ReportId,
    job_duration: i32,
) -> QueryResult<()> {
    diesel::insert_into(schema::job_duration_by_report::table)
        .values((
            schema::job_duration_by_report::report_id.eq(report_id),
            schema::job_duration_by_report::job_duration.eq(job_duration),
        ))
        .on_conflict(schema::job_duration_by_report::report_id)
        .do_nothing()
        .execute(conn)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use bencher_json::DateTime;
    use pretty_assertions::assert_eq;

    use super::*;
    use crate::{
        error::{
            BencherResource, payment_required_error, resource_not_found_error, too_many_requests,
        },
        macros::sql::last_insert_rowid,
        model::organization::{license::OrganizationLicense, plan::MeteredPlan},
        test_util::{
            create_base_entities, create_branch_with_head, create_head_version, create_testbed,
            create_version, setup_test_db,
        },
    };

    fn metered_plan() -> PlanKind {
        PlanKind::Metered(MeteredPlan {
            customer_id: "cus_test".into(),
            current_period_start: DateTime::TEST,
            current_period_end: DateTime::TEST,
        })
    }

    fn licensed_plan() -> PlanKind {
        PlanKind::Licensed(OrganizationLicense::test())
    }

    // --- results_error tests ---

    /// Kills: recording only a 400, which leaves a plan refusal or a daily limit an unknown error;
    /// and recording every error, which for a 500 names its internal error and for a 404 a row ID.
    #[test]
    fn a_jobs_results_error_is_only_a_client_refusals_message() {
        let refusals = [
            bad_request_error(
                "Results parsed as BMF version 1, but the remote job was accepted at BMF version 0.",
            ),
            payment_required_error(
                "No plan (subscription or license) found for organization with private project",
            ),
            too_many_requests(
                "Unclaimed organization has exceeded the daily rate limit (4). Please, reduce your daily usage.",
            ),
        ];
        for error in refusals {
            assert_eq!(
                results_error(&error).as_deref(),
                Some(error.external_message.as_str()),
                "{error}"
            );
        }
        for error in [
            issue_error(
                "Failed to load report thresholds",
                "Failed to load the thresholds for a report:",
                "database is locked",
            ),
            resource_not_found_error(BencherResource::Report, 7, "Record not found"),
            conflict_error("Report already exists"),
        ] {
            assert_eq!(results_error(&error), None, "{error}");
        }
    }

    // --- resolve_timeout tests ---

    #[test]
    fn timeout_unclaimed_default() {
        let timeout = resolve_timeout(None, &PlanKind::None, false);
        assert_eq!(u32::from(timeout), u32::from(Timeout::UNCLAIMED_MAX));
    }

    #[test]
    fn timeout_unclaimed_clamped() {
        let requested = Timeout::try_from(120).unwrap(); // 2 min > 1 min max
        let timeout = resolve_timeout(Some(requested), &PlanKind::None, false);
        assert_eq!(u32::from(timeout), u32::from(Timeout::UNCLAIMED_MAX));
    }

    #[test]
    fn timeout_unclaimed_below_max() {
        let requested = Timeout::try_from(30).unwrap(); // 30 sec < 1 min max
        let timeout = resolve_timeout(Some(requested), &PlanKind::None, false);
        assert_eq!(u32::from(timeout), 30);
    }

    #[test]
    fn timeout_free_default() {
        let timeout = resolve_timeout(None, &PlanKind::None, true);
        assert_eq!(u32::from(timeout), u32::from(Timeout::FREE_MAX));
    }

    #[test]
    fn timeout_free_clamped() {
        let requested = Timeout::try_from(600).unwrap(); // 10 min > 5 min max
        let timeout = resolve_timeout(Some(requested), &PlanKind::None, true);
        assert_eq!(u32::from(timeout), u32::from(Timeout::FREE_MAX));
    }

    #[test]
    fn timeout_free_below_max() {
        let requested = Timeout::try_from(120).unwrap();
        let timeout = resolve_timeout(Some(requested), &PlanKind::None, true);
        assert_eq!(u32::from(timeout), 120);
    }

    #[test]
    fn timeout_metered_default() {
        let timeout = resolve_timeout(None, &metered_plan(), true);
        assert_eq!(u32::from(timeout), u32::from(Timeout::PLUS_DEFAULT));
    }

    #[test]
    fn timeout_metered_custom() {
        let requested = Timeout::try_from(7200).unwrap(); // 2 hours, no cap
        let timeout = resolve_timeout(Some(requested), &metered_plan(), true);
        assert_eq!(u32::from(timeout), 7200);
    }

    #[test]
    fn timeout_licensed_default() {
        let plan = licensed_plan();
        let timeout = resolve_timeout(None, &plan, true);
        assert_eq!(u32::from(timeout), u32::from(Timeout::PLUS_DEFAULT));
    }

    #[test]
    fn timeout_licensed_custom() {
        let plan = licensed_plan();
        let requested = Timeout::try_from(86400).unwrap(); // 24 hours, no cap
        let timeout = resolve_timeout(Some(requested), &plan, true);
        assert_eq!(u32::from(timeout), 86400);
    }

    // --- PlanKind::priority tests ---

    #[test]
    fn priority_unclaimed() {
        assert_eq!(PlanKind::None.priority(false), Priority::Unclaimed);
    }

    #[test]
    fn priority_unclaimed_ignores_plan() {
        // Even with a Plus plan, unclaimed is always Unclaimed
        assert_eq!(metered_plan().priority(false), Priority::Unclaimed);
    }

    #[test]
    fn priority_free() {
        assert_eq!(PlanKind::None.priority(true), Priority::Free);
    }

    #[test]
    fn priority_metered() {
        assert_eq!(metered_plan().priority(true), Priority::Plus);
    }

    #[test]
    fn priority_licensed() {
        assert_eq!(licensed_plan().priority(true), Priority::Plus);
    }

    // --- runner_minutes_usage tests ---

    #[test]
    fn runner_minutes_no_jobs() {
        let mut conn = setup_test_db();
        let base = create_base_entities(&mut conn);
        let result = QueryJob::runner_minutes_usage(
            &mut conn,
            base.organization_id,
            DateTime::TEST,
            DateTime::TEST,
        )
        .unwrap();
        assert_eq!(result, 0);
    }

    #[test]
    fn runner_minutes_exact_boundary() {
        let mut conn = setup_test_db();
        let (report_id, org_id) = create_report_for_job_duration_test(&mut conn);
        insert_job_duration(&mut conn, report_id, 60).unwrap();
        let result =
            QueryJob::runner_minutes_usage(&mut conn, org_id, DateTime::TEST, DateTime::TEST)
                .unwrap();
        assert_eq!(result, 1);
    }

    #[test]
    fn runner_minutes_partial_minute() {
        let mut conn = setup_test_db();
        let (report_id, org_id) = create_report_for_job_duration_test(&mut conn);
        insert_job_duration(&mut conn, report_id, 61).unwrap();
        let result =
            QueryJob::runner_minutes_usage(&mut conn, org_id, DateTime::TEST, DateTime::TEST)
                .unwrap();
        assert_eq!(result, 2);
    }

    #[test]
    fn runner_minutes_one_second() {
        let mut conn = setup_test_db();
        let (report_id, org_id) = create_report_for_job_duration_test(&mut conn);
        insert_job_duration(&mut conn, report_id, 1).unwrap();
        let result =
            QueryJob::runner_minutes_usage(&mut conn, org_id, DateTime::TEST, DateTime::TEST)
                .unwrap();
        assert_eq!(result, 1);
    }

    #[test]
    fn runner_minutes_zero_seconds() {
        let mut conn = setup_test_db();
        let (report_id, org_id) = create_report_for_job_duration_test(&mut conn);
        insert_job_duration(&mut conn, report_id, 0).unwrap();
        let result =
            QueryJob::runner_minutes_usage(&mut conn, org_id, DateTime::TEST, DateTime::TEST)
                .unwrap();
        assert_eq!(result, 0);
    }

    #[test]
    fn runner_minutes_outside_range() {
        let mut conn = setup_test_db();
        let (report_id, org_id) = create_report_for_job_duration_test(&mut conn);
        insert_job_duration(&mut conn, report_id, 120).unwrap();
        let start = DateTime::from(DateTime::TEST.into_inner() + chrono::Duration::seconds(100));
        let end = DateTime::from(DateTime::TEST.into_inner() + chrono::Duration::seconds(200));
        let result = QueryJob::runner_minutes_usage(&mut conn, org_id, start, end).unwrap();
        assert_eq!(result, 0);
    }

    // --- insert_job_duration tests ---

    fn create_report_for_job_duration_test(conn: &mut DbConnection) -> (ReportId, OrganizationId) {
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

        conn.immediate_transaction(|conn| {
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
        .map(|report_id| (report_id, base.organization_id))
        .expect("Failed to insert report")
    }

    #[test]
    fn insert_job_duration_basic() {
        let mut conn = setup_test_db();
        let (report_id, _) = create_report_for_job_duration_test(&mut conn);

        insert_job_duration(&mut conn, report_id, 42).expect("Insert failed");

        let duration: i32 = schema::job_duration_by_report::table
            .filter(schema::job_duration_by_report::report_id.eq(report_id))
            .select(schema::job_duration_by_report::job_duration)
            .first(&mut conn)
            .expect("Failed to read job duration");
        assert_eq!(duration, 42);
    }

    #[test]
    fn insert_job_duration_idempotent() {
        let mut conn = setup_test_db();
        let (report_id, _) = create_report_for_job_duration_test(&mut conn);

        // First insert
        insert_job_duration(&mut conn, report_id, 100).expect("First insert failed");

        // Second insert with different value — should be ignored (do_nothing)
        insert_job_duration(&mut conn, report_id, 999).expect("Second insert failed");

        let duration: i32 = schema::job_duration_by_report::table
            .filter(schema::job_duration_by_report::report_id.eq(report_id))
            .select(schema::job_duration_by_report::job_duration)
            .first(&mut conn)
            .expect("Failed to read job duration");
        // First write wins
        assert_eq!(duration, 100);
    }

    // --- callback tests ---

    fn callback() -> JsonNewCallback {
        JsonNewCallback::new(
            "https://receiver.example/hooks",
            [("Authorization".to_owned(), "Bearer token".to_owned())],
            None,
        )
        .unwrap()
    }

    /// The GitHub Actions dispatch that `bencher run` composed with `--ci-callback-token`.
    fn bencher_run_dispatch() -> JsonNewCallback {
        JsonNewCallback::new(
            "https://api.github.com/repos/owner/repo/dispatches",
            [
                ("Accept", "application/vnd.github+json"),
                ("Authorization", "Bearer token"),
                ("X-GitHub-Api-Version", "2022-11-28"),
            ]
            .map(|(name, value)| (name.to_owned(), value.to_owned())),
            Some(serde_json::json!({
                "event_type": "bencher_run",
                "client_payload": { "bencher": { "job": "{{ job.uuid }}" } },
            })),
        )
        .unwrap()
    }

    fn unpaid_plans() -> [PlanKind; 1] {
        [PlanKind::None]
    }

    fn callback_key() -> CallbackKey {
        CallbackKey::new(&"callback-test-secret".parse().unwrap()).unwrap()
    }

    #[test]
    fn a_paid_plan_seals_the_callback_to_its_job() {
        let key = callback_key();
        let job = JobUuid::new();
        for plan_kind in [metered_plan(), licensed_plan()] {
            for callback in [callback(), bencher_run_dispatch()] {
                let PendingCallback::Sealed(sealed) =
                    PendingCallback::new(&key, job, &plan_kind, true, &callback).unwrap()
                else {
                    panic!("a paid plan seals its callback");
                };
                assert_eq!(
                    key.open(job, &sealed).unwrap(),
                    serde_json::to_vec(&callback).unwrap(),
                    "the sealed plaintext is the request as JSON"
                );
                assert!(
                    key.open(JobUuid::new(), &sealed).is_err(),
                    "the seal binds the job"
                );
            }
        }
    }

    // Kills a gate that still lets the GitHub Actions dispatch through without a paid plan.
    #[test]
    fn an_unpaid_plan_skips_every_callback() {
        for plan_kind in unpaid_plans() {
            for (callback, what) in [
                (callback(), "another URL"),
                (bencher_run_dispatch(), "the bencher_run dispatch"),
            ] {
                let pending = PendingCallback::new(
                    &callback_key(),
                    JobUuid::new(),
                    &plan_kind,
                    true,
                    &callback,
                )
                .unwrap();
                assert!(matches!(pending, PendingCallback::Skipped), "{what}");
            }
        }
    }

    #[test]
    fn an_unclaimed_project_skips_every_callback() {
        for plan_kind in [PlanKind::None, licensed_plan(), metered_plan()] {
            for (callback, what) in [
                (bencher_run_dispatch(), "the bencher_run dispatch"),
                (callback(), "another URL"),
            ] {
                let pending = PendingCallback::new(
                    &callback_key(),
                    JobUuid::new(),
                    &plan_kind,
                    false,
                    &callback,
                )
                .unwrap();
                assert!(matches!(pending, PendingCallback::Skipped), "{what}");
            }
        }
    }

    #[test]
    fn a_callback_is_stored_for_the_job_inserted_beside_it() {
        use crate::{
            model::runner::QueryJobCallback,
            test_util::{create_job, create_job_fixture},
        };
        use bencher_json::runner::JobCallbackState;

        let mut conn = setup_test_db();
        let fixture = create_job_fixture(&mut conn);
        // An earlier job, so a new job's ID differs from its report's.
        create_job(&mut conn, fixture, JobStatus::Pending);
        let key = callback_key();
        let config: JsonJobConfig = serde_json::from_value(serde_json::json!({
            "registry": "https://registry.bencher.dev",
            "project": "00000000-0000-0000-0000-000000000002",
            "digest": format!("sha256:{}", "0".repeat(64)),
            "timeout": 3600
        }))
        .unwrap();
        for (plan_kind, state) in [
            (metered_plan(), JobCallbackState::Pending),
            (PlanKind::None, JobCallbackState::Skipped),
        ] {
            let uuid = JobUuid::new();
            let pending_job = PendingInsertJob {
                uuid,
                organization_id: fixture.organization_id,
                project_id: fixture.project_id,
                source_ip: SourceIp::new(std::net::Ipv4Addr::LOCALHOST.into()),
                spec_id: fixture.spec_id,
                config: config.clone(),
                timeout: Timeout::PLUS_DEFAULT,
                priority: Priority::Plus,
                asked_split: false,
                callback: Some(
                    PendingCallback::new(&key, uuid, &plan_kind, true, &callback()).unwrap(),
                ),
                github: None,
            };
            conn.immediate_transaction(|conn| {
                pending_job.insert(conn, fixture.report_id, DateTime::TEST)
            })
            .unwrap();

            let job = QueryJob::from_uuid(&mut conn, uuid).unwrap();
            assert_ne!(
                i32::from(job.id),
                i32::from(fixture.report_id),
                "the job and report IDs differ"
            );
            let stored = QueryJobCallback::get(&mut conn, job.id).unwrap();
            assert_eq!(stored.state, state, "the callback row is the job's");
        }
        assert_eq!(
            schema::job_callback::table
                .count()
                .get_result::<i64>(&mut conn)
                .unwrap(),
            2,
            "one row per callback"
        );
    }

    /// Revert every migration down to and including the job project migration, so the
    /// migrations above it are reverted first and `run_pending_migrations` restores them all.
    fn revert_to_job_project_migration(conn: &mut DbConnection) {
        use diesel_migrations::MigrationHarness as _;

        const JOB_PROJECT_MIGRATION: &str = "20260927130000";

        loop {
            let version = conn
                .revert_last_migration(crate::MIGRATIONS)
                .expect("Failed to revert a migration");
            if version.to_string() == JOB_PROJECT_MIGRATION {
                break;
            }
        }
    }

    /// Revert to before the job project migration, run `between`, then run every migration again.
    fn around_job_project_migration(
        conn: &mut DbConnection,
        between: impl FnOnce(&mut DbConnection),
    ) {
        use diesel::connection::SimpleConnection as _;
        use diesel_migrations::MigrationHarness as _;

        // Foreign keys cannot be toggled inside a transaction, and Diesel runs each
        // migration in one, so they are disabled around the revert and re-apply.
        conn.batch_execute("PRAGMA foreign_keys = OFF")
            .expect("Failed to disable foreign keys");
        revert_to_job_project_migration(conn);
        between(conn);
        conn.run_pending_migrations(crate::MIGRATIONS)
            .expect("Failed to re-apply the migrations");
        conn.batch_execute("PRAGMA foreign_keys = ON")
            .expect("Failed to enable foreign keys");
    }

    /// A second project in the fixture's organization with one report, so that its ID
    /// differs from the organization's and the report's differs from the job's.
    fn create_second_project_report(conn: &mut DbConnection) -> (ProjectId, ReportId) {
        use crate::test_util::{create_report, create_testbed};

        diesel::sql_query(
            "INSERT INTO project (uuid, organization_id, name, slug, visibility, bmf_version, created, modified)
                VALUES ('00000000-0000-0000-0000-000000000060', 1, 'Second', 'second', 0, 0, 0, 0)",
        )
        .execute(conn)
        .expect("Failed to insert the second project");
        let project_id: ProjectId = diesel::select(last_insert_rowid())
            .get_result(conn)
            .expect("Failed to get the second project's ID");
        let branch = create_branch_with_head(
            conn,
            project_id,
            "00000000-0000-0000-0000-000000000061",
            "main",
            "main",
            "00000000-0000-0000-0000-000000000062",
        );
        let testbed_id = create_testbed(
            conn,
            project_id,
            "00000000-0000-0000-0000-000000000063",
            "localhost",
            "localhost",
        );
        let version_id = create_version(
            conn,
            project_id,
            "00000000-0000-0000-0000-000000000064",
            0,
            None,
        );
        create_head_version(conn, branch.head_id, version_id);
        let report_id = create_report(
            conn,
            "00000000-0000-0000-0000-000000000065",
            project_id,
            branch.head_id,
            version_id,
            testbed_id,
        );
        (project_id, report_id)
    }

    /// Another report of the same project, head, version, and testbed as `report_id`.
    fn create_sibling_report(conn: &mut DbConnection, report_id: ReportId) -> ReportId {
        diesel::sql_query(
            "INSERT INTO report (uuid, project_id, head_id, version_id, testbed_id, adapter,
                    start_time, end_time, created)
                SELECT lower(hex(randomblob(16))), project_id, head_id, version_id, testbed_id,
                    adapter, start_time, end_time, created
                FROM report WHERE id = ?",
        )
        .bind::<diesel::sql_types::Integer, _>(report_id)
        .execute(conn)
        .expect("Failed to insert a sibling report");
        diesel::select(last_insert_rowid())
            .get_result(conn)
            .expect("Failed to get the sibling report's ID")
    }

    /// Every job's ID, report, project, and status, in ID order.
    fn job_rows(conn: &mut DbConnection) -> Vec<(JobId, ReportId, ProjectId, JobStatus)> {
        schema::job::table
            .order(schema::job::id.asc())
            .select((
                schema::job::id,
                schema::job::report_id,
                schema::job::project_id,
                schema::job::status,
            ))
            .load(conn)
            .expect("Failed to load jobs")
    }

    /// Every column of every job, in ID order, as one JSON array per row.
    fn job_rows_whole(conn: &mut DbConnection) -> Vec<String> {
        #[derive(diesel::QueryableByName)]
        struct Row {
            #[diesel(sql_type = diesel::sql_types::Text)]
            row: String,
        }

        diesel::sql_query(
            "SELECT json_array(id, uuid, organization_id, project_id, report_id, source_ip, spec_id,
                config, timeout, priority, status, runner_id, claimed, started, completed,
                last_heartbeat, last_billed_minute, created, modified) AS row
                FROM job ORDER BY id",
        )
        .load::<Row>(conn)
        .expect("Failed to load jobs")
        .into_iter()
        .map(|row| row.row)
        .collect()
    }

    #[test]
    fn migration_backfills_each_jobs_project_from_its_report() {
        use crate::test_util::create_job_fixture;

        let mut conn = setup_test_db();
        let fixture = create_job_fixture(&mut conn);
        let (second_project_id, second_project_report_id) = create_second_project_report(&mut conn);
        // Siblings, so that no job's report ID matches its project's ID or its own ID.
        let second_report_id = create_sibling_report(&mut conn, second_project_report_id);
        let first_report_id = create_sibling_report(&mut conn, fixture.report_id);

        around_job_project_migration(&mut conn, |conn| {
            // The job table as it stood before the migration, without `project_id`.
            for report_id in [second_report_id, first_report_id] {
                diesel::sql_query(
                    "INSERT INTO job (uuid, report_id, organization_id, source_ip, spec_id, config, created, modified)
                        VALUES (lower(hex(randomblob(16))), ?, ?, '127.0.0.1', ?, '{}', 0, 0)",
                )
                .bind::<diesel::sql_types::Integer, _>(report_id)
                .bind::<diesel::sql_types::Integer, _>(fixture.organization_id)
                .bind::<diesel::sql_types::Integer, _>(fixture.spec_id)
                .execute(conn)
                .expect("Failed to insert a job without a project");
            }
        });

        let expected = vec![
            (second_report_id, second_project_id),
            (first_report_id, fixture.project_id),
        ];
        let rows = job_rows(&mut conn);
        for ((job_id, _, _, _), (report_id, project_id)) in rows.iter().zip(&expected) {
            let report_id = i32::from(*report_id);
            assert_ne!(
                report_id,
                i32::from(*project_id),
                "a report's ID is not its project's"
            );
            assert_ne!(
                report_id,
                i32::from(*job_id),
                "a report's ID is not its job's"
            );
        }
        let projects: Vec<(ReportId, ProjectId)> = rows
            .into_iter()
            .map(|(_, report_id, project_id, _)| (report_id, project_id))
            .collect();
        assert_eq!(projects, expected, "every job carries its report's project");
    }

    #[test]
    fn migration_down_and_up_keeps_every_job() {
        use crate::test_util::{JobFixture, create_job, create_job_fixture};

        let mut conn = setup_test_db();
        let fixture = create_job_fixture(&mut conn);
        // A report whose ID is neither its project's nor either job's.
        create_sibling_report(&mut conn, fixture.report_id);
        let report_id = create_sibling_report(&mut conn, fixture.report_id);
        let fixture = JobFixture {
            report_id,
            ..fixture
        };
        create_job(&mut conn, fixture, JobStatus::Pending);
        create_job(&mut conn, fixture, JobStatus::Running);
        // Every nullable column holds a value on one of the jobs.
        diesel::sql_query(
            "INSERT INTO runner (uuid, name, slug, key_hash, created, modified)
                VALUES ('00000000-0000-0000-0000-000000000070', 'Runner', 'runner', 'hash', 0, 0)",
        )
        .execute(&mut conn)
        .expect("Failed to insert a runner");
        diesel::sql_query(
            "UPDATE job SET runner_id = last_insert_rowid(), claimed = 1, started = 2,
                completed = 3, last_heartbeat = 4, last_billed_minute = 5 WHERE status = 2",
        )
        .execute(&mut conn)
        .expect("Failed to fill the running job");
        let before = job_rows_whole(&mut conn);

        around_job_project_migration(&mut conn, |_| {});

        assert_eq!(
            job_rows_whole(&mut conn),
            before,
            "down and up keep every column of every job"
        );
    }
}

#[derive(Debug, Default, diesel::AsChangeset)]
#[diesel(table_name = job_table)]
pub struct UpdateJob {
    pub status: Option<JobStatus>,
    pub error: Option<Option<String>>,
    pub runner_id: Option<Option<RunnerId>>,
    pub claimed: Option<Option<DateTime>>,
    pub started: Option<Option<DateTime>>,
    pub completed: Option<Option<DateTime>>,
    pub last_heartbeat: Option<Option<DateTime>>,
    pub last_billed_minute: Option<Option<i32>>,
    pub modified: Option<DateTime>,
}

impl UpdateJob {
    /// Terminal status + completed timestamp.
    pub fn terminate(status: JobStatus, now: DateTime) -> Self {
        debug_assert!(
            status.has_run(),
            "terminate() called with non-terminal status: {status:?}"
        );
        Self {
            status: Some(status),
            completed: Some(Some(now)),
            modified: Some(now),
            ..Default::default()
        }
    }

    /// Status-only transition (no completed timestamp).
    pub fn set_status(status: JobStatus, now: DateTime) -> Self {
        Self {
            status: Some(status),
            modified: Some(now),
            ..Default::default()
        }
    }

    /// `Failed`, with why, for a job that already has its completed timestamp.
    pub fn fail(error: Option<String>, now: DateTime) -> Self {
        Self {
            error: Some(error),
            ..Self::set_status(JobStatus::Failed, now)
        }
    }

    /// Update heartbeat timestamp only.
    pub fn heartbeat(now: DateTime) -> Self {
        Self {
            last_heartbeat: Some(Some(now)),
            modified: Some(now),
            ..Default::default()
        }
    }

    /// Update heartbeat timestamp and billing minute together.
    pub fn heartbeat_with_billing(now: DateTime, billed_minute: i32) -> Self {
        Self {
            last_heartbeat: Some(Some(now)),
            last_billed_minute: Some(Some(billed_minute)),
            modified: Some(now),
            ..Default::default()
        }
    }

    /// Update billing minute only (no heartbeat timestamp).
    ///
    /// Used by final billing when the job is already in a terminal state.
    pub fn final_billing(billed_minute: i32, now: DateTime) -> Self {
        Self {
            last_billed_minute: Some(Some(billed_minute)),
            modified: Some(now),
            ..Default::default()
        }
    }

    /// Transition to Running (Claimed -> Running).
    pub fn start(now: DateTime) -> Self {
        Self {
            status: Some(JobStatus::Running),
            started: Some(Some(now)),
            last_heartbeat: Some(Some(now)),
            modified: Some(now),
            ..Default::default()
        }
    }

    /// Claim a pending job.
    pub fn claim(runner_id: RunnerId, now: DateTime) -> Self {
        Self {
            status: Some(JobStatus::Claimed),
            runner_id: Some(Some(runner_id)),
            claimed: Some(Some(now)),
            last_heartbeat: Some(Some(now)),
            modified: Some(now),
            ..Default::default()
        }
    }

    /// Apply this changeset to a job unconditionally (no status filter).
    pub fn execute(&self, conn: &mut DbConnection, job_id: JobId) -> QueryResult<usize> {
        diesel::update(schema::job::table.filter(schema::job::id.eq(job_id)))
            .set(self)
            .execute(conn)
    }

    /// Apply this changeset to a job, filtering on the expected current status.
    ///
    /// Returns the number of rows updated (0 if the job was not in the expected status).
    pub fn execute_if_status(
        &self,
        conn: &mut DbConnection,
        job_id: JobId,
        expected_status: JobStatus,
    ) -> QueryResult<usize> {
        diesel::update(
            schema::job::table
                .filter(schema::job::id.eq(job_id))
                .filter(schema::job::status.eq(expected_status)),
        )
        .set(self)
        .execute(conn)
    }

    /// Apply this changeset to a job, filtering on either of two expected statuses.
    ///
    /// Returns the number of rows updated (0 if the job was not in either expected status).
    pub fn execute_if_either_status(
        &self,
        conn: &mut DbConnection,
        job_id: JobId,
        status_a: JobStatus,
        status_b: JobStatus,
    ) -> QueryResult<usize> {
        diesel::update(
            schema::job::table
                .filter(schema::job::id.eq(job_id))
                .filter(
                    schema::job::status
                        .eq(status_a)
                        .or(schema::job::status.eq(status_b)),
                ),
        )
        .set(self)
        .execute(conn)
    }

    /// Apply this changeset to a job, filtering on any of the expected statuses.
    ///
    /// Returns the number of rows updated (0 if the job was not in any expected status).
    pub fn execute_if_any_status(
        &self,
        conn: &mut DbConnection,
        job_id: JobId,
        expected_statuses: &[JobStatus],
    ) -> QueryResult<usize> {
        diesel::update(
            schema::job::table
                .filter(schema::job::id.eq(job_id))
                .filter(schema::job::status.eq_any(expected_statuses)),
        )
        .set(self)
        .execute(conn)
    }
}

/// How long an execution may go without a heartbeat, and how long past its budget it may run.
#[derive(Debug, Clone, Copy)]
pub struct JobTimeout {
    pub heartbeat: std::time::Duration,
    pub grace_period: std::time::Duration,
}

impl JobTimeout {
    /// Spawn a background task that marks an execution as unknown if no heartbeat is received
    /// within the heartbeat timeout. This handles both "disconnected runner" recovery
    /// and startup recovery for executions in flight.
    ///
    /// Also enforces the job's timeout: once its executions have run longer than its `timeout`
    /// plus the grace period, or this execution longer than its own budget plus the grace period,
    /// the job is marked as Canceled so its runner receives a Cancel on its next heartbeat. An
    /// unknown execution hears no heartbeats, so the task then waits for its deadline and checks
    /// again.
    pub fn spawn(
        self,
        log: Logger,
        connection: Arc<Mutex<DbConnection>>,
        execution_id: JobExecutionId,
        heartbeat_tasks: &crate::context::HeartbeatTasks,
        clock: bencher_json::Clock,
        callbacks: Callbacks,
    ) {
        let Self {
            heartbeat: heartbeat_timeout,
            grace_period,
        } = self;
        let join_handle = tokio::spawn(async move {
            let heartbeat_timeout_secs =
                i64::try_from(heartbeat_timeout.as_secs()).unwrap_or(i64::MAX);
            let mut wait = heartbeat_timeout;
            loop {
                tokio::time::sleep(wait).await;

                let mut conn = connection.lock().await;
                let now = clock.now();

                let state = QueryJobExecution::get(&mut conn, execution_id).and_then(|execution| {
                    JobExecutions::get(&mut conn, execution.job_id)
                        .map(|job_executions| (execution, job_executions))
                });
                let (execution, job_executions) = match state {
                    Ok(state) => state,
                    Err(e) => {
                        slog::error!(log, "Failed to read execution for heartbeat timeout"; "execution_id" => ?execution_id, "error" => %e);
                        return;
                    },
                };

                // Once the execution or its job has its outcome, nothing is left to do
                if !execution.status.is_in_flight()
                    || !super::job_execution::is_in_progress(job_executions.job.status)
                {
                    return;
                }

                if job_executions.is_past_deadline(now, grace_period)
                    || execution.is_past_deadline(now, grace_period)
                {
                    let job_id = execution.job_id;
                    slog::warn!(log, "Job timeout exceeded, marking as canceled"; "job_id" => ?job_id, "execution_id" => ?execution_id);
                    match end_job(&mut conn, job_id, JobStatus::Canceled, now) {
                        Ok(true) => {
                            callbacks.fire(&log, job_id);
                            #[cfg(feature = "otel")]
                            bencher_otel::ApiMeter::increment(
                                bencher_otel::ApiCounter::RunnerJobTimeout,
                            );
                        },
                        Ok(false) => {},
                        Err(e) => {
                            slog::error!(log, "Failed to cancel timed-out job"; "job_id" => ?job_id, "error" => %e);
                        },
                    }
                    return;
                }

                // If the runner sent a recent heartbeat, check again once it could be stale
                let elapsed = (now.timestamp() - execution.last_heartbeat.timestamp()).max(0);
                if elapsed < heartbeat_timeout_secs {
                    let secs = u64::try_from(heartbeat_timeout_secs - elapsed).unwrap_or(0);
                    wait = std::time::Duration::from_secs(secs.max(1));
                    continue;
                }

                if matches!(
                    execution.status,
                    ExecutionStatus::Sent | ExecutionStatus::Running
                ) {
                    slog::warn!(log, "Heartbeat timeout, marking execution as unknown"; "execution_id" => ?execution_id, "job_id" => ?execution.job_id);
                    let marked = UpdateJobExecution::set_status(ExecutionStatus::Unknown)
                        .execute_if_any_status(
                            &mut conn,
                            execution_id,
                            &[ExecutionStatus::Sent, ExecutionStatus::Running],
                        )
                        .and_then(|updated| {
                            sync_job_status(&mut conn, execution.job_id, now)?;
                            Ok(updated)
                        });
                    match marked {
                        Ok(0) => {
                            slog::info!(log, "Heartbeat timeout: execution already changed state"; "execution_id" => ?execution_id);
                        },
                        Ok(_) => {
                            #[cfg(feature = "otel")]
                            {
                                bencher_otel::ApiMeter::increment(
                                    bencher_otel::ApiCounter::RunnerHeartbeatTimeout,
                                );
                                bencher_otel::ApiMeter::increment(
                                    bencher_otel::ApiCounter::RunnerJobUpdate(
                                        bencher_otel::JobStatusKind::Unknown,
                                    ),
                                );
                            }
                        },
                        Err(e) => {
                            slog::error!(log, "Failed to mark execution as unknown"; "execution_id" => ?execution_id, "error" => %e);
                        },
                    }
                }

                // Check again just past the execution's deadline
                wait = execution
                    .until_deadline(now, grace_period)
                    .unwrap_or_default()
                    + std::time::Duration::from_secs(1);
            }
        });

        heartbeat_tasks.insert(execution_id, join_handle.abort_handle());
    }
}

/// Mark an orphaned Completed job, which an older server ran whole, as Unknown and arm its
/// heartbeat timeout.
///
/// Called when a Completed job has no readable stored output and no executions to rebuild it from,
/// meaning its results were lost, once its report is cleared. A job with executions never comes
/// here, so its execution at iteration 0 never collides with one the job already has.
/// Transitions to Unknown, preserving the original completed timestamp, with 1 Unknown execution
/// under the job's own UUID, as the migration to executions gave every job in flight.
///
/// **Why Unknown instead of leaving as Completed?**
/// If the job stays in Completed, the runner's retry of the Completed message
/// is silently dropped as an "idempotent duplicate". By marking it as Unknown, the
/// runner's retry lands on the job's execution and goes through the full processing path
/// (store output → process results → Processed).
/// If no retry arrives, the execution's deadline ends the job.
async fn mark_orphaned_completed_unknown(log: &Logger, context: &ApiContext, job: &QueryJob) {
    let now = context.clock.now();
    let marked = write_transaction!(context, |conn| {
        let updated = UpdateJob::set_status(JobStatus::Unknown, now).execute_if_status(
            conn,
            job.id,
            JobStatus::Completed,
        )?;
        if updated == 0 {
            return Ok(None);
        }
        // A job never sent to a runner has no execution to wait on.
        let Some(runner_id) = job.runner_id else {
            return Ok(Some(None));
        };
        diesel::insert_into(schema::job_execution::table)
            .values(InsertJobExecution {
                uuid: job.uuid,
                job_id: job.id,
                report_id: job.report_id,
                side: ExecutionSide::Candidate,
                iteration: 0,
                position: ExecutionPosition::First,
                runner_id,
                timeout: job.timeout,
                status: ExecutionStatus::Unknown,
                sent: job.claimed.unwrap_or(job.created),
                started: job.started,
                last_heartbeat: job.last_heartbeat.unwrap_or(now),
            })
            .execute(conn)?;
        diesel::select(last_insert_rowid())
            .get_result::<JobExecutionId>(conn)
            .map(|execution_id| Some(Some(execution_id)))
    });
    match marked {
        Ok(Some(execution_id)) => {
            slog::info!(log, "Marked orphaned completed job as Unknown"; "job_id" => ?job.id);
            #[cfg(feature = "otel")]
            bencher_otel::ApiMeter::increment(bencher_otel::ApiCounter::RunnerJobUpdate(
                bencher_otel::JobStatusKind::Unknown,
            ));
            let Some(execution_id) = execution_id else {
                slog::warn!(log, "Orphaned completed job has no runner, not scheduling its deadline"; "job_id" => ?job.id);
                return;
            };
            JobTimeout {
                heartbeat: context.heartbeat_timeout,
                grace_period: context.job_timeout_grace_period,
            }
            .spawn(
                log.clone(),
                context.database.connection.clone(),
                execution_id,
                &context.heartbeat_tasks,
                context.clock.clone(),
                context.callbacks.clone(),
            );
        },
        Ok(None) => {
            slog::info!(log, "Job already changed state during orphan recovery"; "job_id" => ?job.id);
        },
        Err(e) => {
            slog::error!(log, "Failed to mark orphaned completed job as Unknown"; "job_id" => ?job.id, "error" => %e);
        },
    }
}

/// Reprocess jobs stuck in `Completed` status on startup.
///
/// These are jobs whose result processing (adapter parsing, metrics, alerts) failed or was
/// interrupted, or that a start completed unprocessed because the store could not read their
/// executions' outputs. Reads each job's output, or rebuilds it from its executions, runs
/// `process_results`, and transitions to `Processed` on success.
pub async fn reprocess_completed_jobs(log: &Logger, context: &ApiContext) {
    let loaded = schema::job::table
        .filter(schema::job::status.eq(JobStatus::Completed))
        .load(write_conn!(context));
    let completed_jobs: Vec<QueryJob> = match loaded {
        Ok(jobs) => jobs,
        Err(e) => {
            slog::error!(log, "Failed to query completed jobs for reprocessing"; "error" => %e);
            return;
        },
    };

    let count = completed_jobs.len();
    if count == 0 {
        return;
    }
    slog::info!(log, "Reprocessing {count} completed job(s)");

    for job in &completed_jobs {
        let Some(_processing) = claim_completed(log, context, job).await else {
            continue;
        };
        reprocess_single_completed_job(log, context, job).await;
    }
}

/// Attempt to reprocess a single Completed job.
///
/// A report its last try made whole needs nothing more, whatever became of the job's output.
/// Otherwise the job's output is its stored output, or the output its executions rebuild, and its
/// results are processed again.
async fn reprocess_single_completed_job(log: &Logger, context: &ApiContext, job: &QueryJob) {
    let now = context.clock.now();
    match job.report_is_whole(context).await {
        Ok(true) => {
            slog::info!(log, "Job's report already holds its results"; "job_id" => ?job.id);
            if let Err(e) = finish_completed(
                log,
                context,
                job,
                UpdateJob::set_status(JobStatus::Processed, now),
            )
            .await
            {
                slog::error!(log, "Failed to mark a whole report's job as Processed"; "job_id" => ?job.id, "error" => %e);
            }
            return;
        },
        Ok(false) => {},
        Err(e) => {
            slog::error!(log, "Failed to read a completed job's report, leaving it Completed"; "job_id" => ?job.id, "error" => %e);
            return;
        },
    }
    let Some((output, control)) = completed_output(log, context, job).await else {
        return;
    };
    let processed = job
        .process_results(log, context, &output.results, control.as_deref(), now)
        .await;
    if let Err(ProcessResultsError::Failed(e)) = &processed {
        slog::warn!(log, "Failed to reprocess job results, marking as Failed"; "job_id" => ?job.id, "error" => %e);
    }
    if let Err(e) = finish_processing(log, context, job, output, processed, now).await {
        slog::error!(log, "Failed to give a reprocessed job its outcome"; "job_id" => ?job.id, "error" => %e);
    }
}

/// The output of a `Completed` job whose report is not whole, and for an experiment, its control's
/// results, which no job output stores: they are rebuilt from the control's executions each time.
///
/// A job whose output is lost, missing or unreadable with no rebuild, has its reports cleared
/// first, then moves on: a job an older server ran whole, which has no executions, goes `Unknown`
/// to wait for its runner to send its result again, and any other job fails. A store or a database
/// that could not be read leaves the job `Completed` for the next start.
async fn completed_output(
    log: &Logger,
    context: &ApiContext,
    job: &QueryJob,
) -> Option<(JsonJobOutput, Option<Vec<JsonIterationOutput>>)> {
    let output = completed_candidate(log, context, job).await?;
    if job.config.control.is_none() {
        return Some((output, None));
    }
    let error = match rebuild_control(context, job).await {
        Ok(control) => return Some((output, Some(control))),
        Err(e) => e,
    };
    if !error.is_lost() {
        slog::error!(log, "Failed to rebuild a completed job's control output from its executions, leaving it Completed"; "job_id" => ?job.id, "error" => %error);
        return None;
    }
    if clear_lost(log, context, job).await {
        fail_lost(log, context, job, &error, output.results).await;
    }
    None
}

/// The candidate's output of a `Completed` job whose report is not whole: its stored output, or
/// else the output its executions rebuild, which is stored again for the job's reader.
async fn completed_candidate(
    log: &Logger,
    context: &ApiContext,
    job: &QueryJob,
) -> Option<JsonJobOutput> {
    let stored = context
        .oci_storage()
        .job_output()
        .get(job.config.project, job.uuid)
        .await;
    let stored_error = match stored {
        Ok(Some(output)) => return Some(output),
        Ok(None) => None,
        Err(e) => {
            slog::warn!(log, "Failed to read a completed job's stored output, rebuilding it"; "job_id" => ?job.id, "error" => %e);
            Some(e)
        },
    };
    let rebuilt = match rebuild_results(context, job).await {
        Ok(Some(results)) => {
            let output = JsonJobOutput {
                results,
                error: None,
            };
            store_output(log, context, job, &output).await;
            return Some(output);
        },
        Ok(None) => None,
        Err(e) => Some(e),
    };
    if let Some(e) = stored_error.filter(|e| !is_unparsable(e)) {
        slog::error!(log, "Failed to read a completed job's stored output, leaving it Completed"; "job_id" => ?job.id, "error" => %e, "rebuild_error" => ?rebuilt.as_ref().map(ToString::to_string));
        return None;
    }
    if let Some(e) = rebuilt.as_ref().filter(|e| !e.is_lost()) {
        slog::error!(log, "Failed to rebuild a completed job's output from its executions, leaving it Completed"; "job_id" => ?job.id, "error" => %e);
        return None;
    }
    if !clear_lost(log, context, job).await {
        return None;
    }
    if let Some(e) = rebuilt {
        fail_lost(log, context, job, &e, Vec::new()).await;
    } else {
        // See mark_orphaned_completed_unknown doc comment.
        slog::warn!(log, "No output for completed job, marking as Unknown"; "job_id" => ?job.id);
        mark_orphaned_completed_unknown(log, context, job).await;
    }
    None
}

/// Clear the reports of a `Completed` job whose output is lost, before it moves on. Returns
/// whether they are clear: a job whose reports could not be cleared stays `Completed`.
async fn clear_lost(log: &Logger, context: &ApiContext, job: &QueryJob) -> bool {
    let cleared = match job.control_id(context).await {
        Ok(control_id) => {
            with_retries(log, job.id, || job.clear_earlier_try(context, control_id)).await
        },
        Err(e) => Err(e),
    };
    if let Err(e) = cleared {
        slog::error!(log, "Failed to clear a completed job's report, leaving it Completed"; "job_id" => ?job.id, "error" => %e);
        return false;
    }
    true
}

/// Fail a `Completed` job whose output is lost, once its reports are clear, and store why with
/// `results` as its output.
async fn fail_lost(
    log: &Logger,
    context: &ApiContext,
    job: &QueryJob,
    error: &RebuildError,
    results: Vec<JsonIterationOutput>,
) {
    slog::error!(log, "Failed to rebuild a completed job's output, marking as Failed"; "job_id" => ?job.id, "error" => %error);
    let now = context.clock.now();
    let error = error.to_string();
    match finish_completed(log, context, job, UpdateJob::fail(Some(error.clone()), now)).await {
        Ok(true) => {
            let output = JsonJobOutput {
                results,
                error: Some(error),
            };
            store_output(log, context, job, &output).await;
        },
        Ok(false) => {},
        Err(e) => {
            slog::error!(log, "Failed to mark a completed job as Failed"; "job_id" => ?job.id, "error" => %e);
        },
    }
}

/// Give a `Completed` job the outcome of processing its results.
///
/// A failure records the error a reader may see in the write that fails the job, and only then
/// stores it with the job's output too. A success first stores the job's output without any error
/// an earlier try left on it. A deferred job stays `Completed` for the next start.
pub async fn finish_processing(
    log: &Logger,
    context: &ApiContext,
    job: &QueryJob,
    output: JsonJobOutput,
    processed: Result<(), ProcessResultsError>,
    now: DateTime,
) -> QueryResult<()> {
    match processed {
        Ok(()) => {
            if output.error.is_some() {
                let output = JsonJobOutput {
                    error: None,
                    ..output
                };
                store_output(log, context, job, &output).await;
            }
            finish_completed(
                log,
                context,
                job,
                UpdateJob::set_status(JobStatus::Processed, now),
            )
            .await?;
        },
        Err(ProcessResultsError::Failed(e)) => {
            let error = results_error(&e);
            let failed =
                finish_completed(log, context, job, UpdateJob::fail(error.clone(), now)).await?;
            if failed && let Some(error) = error {
                let output = JsonJobOutput {
                    error: Some(error),
                    ..output
                };
                store_output(log, context, job, &output).await;
            }
        },
        Err(ProcessResultsError::Deferred(e)) => {
            slog::error!(log, "Failed to clear a job's report, leaving it Completed"; "job_id" => ?job.id, "error" => %e);
        },
    }
    Ok(())
}

/// Move a `Completed` job on with `update`, and fire its callback if this call moved it. Returns
/// whether it did.
async fn finish_completed(
    log: &Logger,
    context: &ApiContext,
    job: &QueryJob,
    update: UpdateJob,
) -> QueryResult<bool> {
    let status = update.status;
    let updated = update.execute_if_status(write_conn!(context), job.id, JobStatus::Completed)?;
    if updated == 0 {
        slog::info!(log, "Job already changed state after processing"; "job_id" => ?job.id);
        return Ok(false);
    }
    slog::info!(log, "Job has its outcome"; "job_id" => ?job.id, "status" => ?status);
    context.callbacks.fire(log, job.id);
    #[cfg(feature = "otel")]
    bencher_otel::ApiMeter::increment(bencher_otel::ApiCounter::RunnerJobUpdate(
        if status == Some(JobStatus::Processed) {
            bencher_otel::JobStatusKind::Processed
        } else {
            bencher_otel::JobStatusKind::Failed
        },
    ));
    Ok(true)
}

/// Claim the job's processing, unless another task holds it or the job is no longer `Completed`.
///
/// The server takes requests during recovery, so the task that completed the job may be
/// processing it, or may have given it its outcome since the startup read it.
async fn claim_completed(
    log: &Logger,
    context: &ApiContext,
    job: &QueryJob,
) -> Option<ProcessingClaim> {
    let Some(processing) = context.processing_jobs.claim(job.id) else {
        slog::info!(log, "Job's results are being processed by another task"; "job_id" => ?job.id);
        return None;
    };
    let status = QueryJob::get(write_conn!(context), job.id).map(|current| current.status);
    match status {
        Ok(JobStatus::Completed) => Some(processing),
        Ok(_) => {
            slog::info!(log, "Job already changed state before reprocessing"; "job_id" => ?job.id);
            None
        },
        Err(e) => {
            slog::error!(log, "Failed to read a completed job for reprocessing"; "job_id" => ?job.id, "error" => %e);
            None
        },
    }
}

/// The tries a clear of a job's report gets before the job is left `Completed` for the next start.
const CLEAR_TRIES: u32 = 3;

/// The wait between the tries of a clear.
const CLEAR_RETRY_WAIT: std::time::Duration = std::time::Duration::from_millis(100);

/// Run `clear` until it succeeds, [`CLEAR_TRIES`] times at most, so a passing database error does
/// not leave a job for the next start.
async fn with_retries<F, Fut>(log: &Logger, job_id: JobId, mut clear: F) -> Result<(), HttpError>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<(), HttpError>>,
{
    let mut tries = 1;
    loop {
        let Err(e) = clear().await else {
            return Ok(());
        };
        if tries == CLEAR_TRIES {
            return Err(e);
        }
        slog::warn!(log, "Failed to clear a job's report, trying again"; "job_id" => ?job_id, "try" => tries, "error" => %e);
        tries += 1;
        tokio::time::sleep(CLEAR_RETRY_WAIT).await;
    }
}

/// Store a job's output where a job's output is stored.
async fn store_output(log: &Logger, context: &ApiContext, job: &QueryJob, output: &JsonJobOutput) {
    if let Err(e) = context
        .oci_storage()
        .job_output()
        .put(job.config.project, job.uuid, output)
        .await
    {
        slog::error!(log, "Failed to store job output"; "job_id" => ?job.id, "error" => %e);
    }
}

/// Only a refusal a report sent with the same results shows its sender is recorded, while other
/// errors can carry internal detail.
fn results_error(error: &HttpError) -> Option<String> {
    [
        ClientErrorStatusCode::BAD_REQUEST,
        ClientErrorStatusCode::PAYMENT_REQUIRED,
        ClientErrorStatusCode::TOO_MANY_REQUESTS,
    ]
    .iter()
    .any(|status_code| error.status_code == *status_code)
    .then(|| error.external_message.clone())
}

/// The results of a Completed job with executions, from each execution's stored output, or
/// `None` for a job that an older server ran whole.
async fn rebuild_results(
    context: &ApiContext,
    job: &QueryJob,
) -> Result<Option<Vec<JsonIterationOutput>>, RebuildError> {
    let job_executions = read_executions(context, job).await?;
    if job_executions.executions.is_empty() {
        return Ok(None);
    }
    Ok(Some(
        assemble_results(context, &job_executions, ExecutionSide::Candidate).await?,
    ))
}

/// The results of an experiment's control, from each of its executions' stored output.
async fn rebuild_control(
    context: &ApiContext,
    job: &QueryJob,
) -> Result<Vec<JsonIterationOutput>, RebuildError> {
    let job_executions = read_executions(context, job).await?;
    Ok(assemble_results(context, &job_executions, ExecutionSide::Control).await?)
}

/// The job with its executions.
async fn read_executions(context: &ApiContext, job: &QueryJob) -> Result<JobExecutions, HttpError> {
    let executions = QueryJobExecution::of_job(auth_conn!(context), job.id).map_err(|e| {
        issue_error(
            "Failed to read a job's executions",
            &format!("Failed to read the executions of job ({}).", job.id),
            e,
        )
    })?;
    Ok(JobExecutions {
        job: job.clone(),
        executions,
    })
}

/// Why a job's output could not be rebuilt from its executions.
#[derive(Debug, thiserror::Error)]
enum RebuildError {
    /// The database could not be read.
    #[error(transparent)]
    Database(#[from] HttpError),
    #[error(transparent)]
    Assemble(#[from] AssembleError),
}

impl RebuildError {
    /// Whether an execution's output is missing or unparsable, so no later start rebuilds it, as
    /// against a database or a store that could not be read.
    fn is_lost(&self) -> bool {
        match self {
            Self::Database(_) => false,
            Self::Assemble(e) => e.is_lost(),
        }
    }
}
