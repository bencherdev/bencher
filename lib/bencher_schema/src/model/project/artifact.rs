//! A report's artifacts: the output files a run stores with its report.
//!
//! Each row is one file of one iteration. The bytes are content addressed per project, and a row
//! that is not evicted holds them. The bytes go once no row holds them: when the last report
//! that holds them is deleted, when their project or organization is deleted, or when their last
//! row is evicted to keep its organization under its total.
//!
//! A row is written only once its bytes are stored, and bytes are deleted only once no row holds
//! them, both under the storage's lock on holds. A crash after a row's delete commits and before
//! its bytes go leaks the bytes, which [`sweep_artifacts`] deletes later. No row ever points at
//! missing bytes.

use std::collections::{HashMap, HashSet};

use bencher_json::{
    ArtifactDigest, ArtifactKind, ArtifactPath, ArtifactSize, ArtifactUuid, DateTime, JobUuid,
    JsonArtifact, JsonArtifactUpload, JsonJobConfig, JsonNewArtifact, Jwt, PlanLevel, PlanStatus,
    ProjectResourceId, ProjectUuid, ReportUuid, project::report::Iteration, runner::JsonJobOutput,
    unclaimed_artifacts,
};
use bencher_oci_storage::{
    ArtifactUpload, Digest, OciStorageError, UploadId, UploadOwner, UploadSession, UploadWriteError,
};
use diesel::{
    BelongingToDsl as _, BoolExpressionMethods as _, ExpressionMethods as _, JoinOnDsl as _,
    OptionalExtension as _, QueryDsl as _, RunQueryDsl as _, SelectableHelper as _, dsl::exists,
    result::QueryResult,
};
use dropshot::HttpError;
use slog::Logger;

use crate::{
    auth_conn,
    context::{ApiContext, DbConnection},
    error::{
        BencherResource, ErrorCode, api_error, issue_error, resource_conflict_err,
        resource_not_found_err,
    },
    model::{
        organization::{OrganizationId, QueryOrganization, license::OrganizationLicense, plan},
        project::{ProjectId, QueryProject, ci_access::CiAccessId, report::ReportId},
        runner::{JobExecutionId, JobId, QueryJob, QueryJobExecution},
        user::actor::CiActor,
    },
    schema::{self, artifact as artifact_table},
    write_transaction,
};

crate::macros::typed_id::typed_id!(ArtifactId);

/// A decimal gigabyte, the unit of every limit.
const GB: u64 = 1_000_000_000;

/// The bytes of artifacts that each plan level may store. Enterprise has no limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ArtifactLimits {
    pub free: ArtifactLimit,
    pub pro: ArtifactLimit,
}

/// The bytes of artifacts that one plan level may store.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ArtifactLimit {
    /// The bytes of one run's rows
    pub per_run: u64,
    /// The bytes of an organization's rows that hold their bytes, each row counted in full
    pub total: u64,
}

impl Default for ArtifactLimits {
    fn default() -> Self {
        Self {
            free: ArtifactLimit {
                per_run: GB,
                total: 10 * GB,
            },
            pro: ArtifactLimit {
                per_run: 10 * GB,
                total: 100 * GB,
            },
        }
    }
}

impl ArtifactLimits {
    pub fn for_plan(self, level: PlanLevel) -> Option<ArtifactLimit> {
        match level {
            PlanLevel::Free => Some(self.free),
            PlanLevel::Pro => Some(self.pro),
            PlanLevel::Enterprise => None,
        }
    }
}

#[derive(Debug, Clone, diesel::Queryable, diesel::Selectable, diesel::Identifiable)]
#[diesel(table_name = artifact_table)]
pub struct QueryArtifact {
    pub id: ArtifactId,
    pub uuid: ArtifactUuid,
    pub report_id: ReportId,
    pub job_execution_id: Option<JobExecutionId>,
    pub iteration: Iteration,
    pub path: ArtifactPath,
    pub kind: ArtifactKind,
    pub digest: ArtifactDigest,
    pub size: ArtifactSize,
    pub created: DateTime,
    pub evicted: Option<DateTime>,
}

impl QueryArtifact {
    /// The report's artifacts, in the order of their iterations and then their uploads.
    pub fn for_report(
        conn: &mut DbConnection,
        report_id: ReportId,
    ) -> QueryResult<Vec<JsonArtifact>> {
        let artifacts: Vec<Self> = schema::artifact::table
            .filter(schema::artifact::report_id.eq(report_id))
            .order((schema::artifact::iteration, schema::artifact::id))
            .select(Self::as_select())
            .load(conn)?;
        let profile_execution = if artifacts
            .iter()
            .any(|artifact| artifact.job_execution_id.is_some())
        {
            profile_execution(conn, report_id)?
        } else {
            None
        };
        Ok(artifacts
            .into_iter()
            .map(|artifact| artifact.into_json(profile_execution))
            .collect())
    }

    /// The profile that Bencher took of its report's job.
    pub fn into_profile_json(self) -> JsonArtifact {
        let profile_execution = self.job_execution_id;
        self.into_json(profile_execution)
    }

    /// `profile_execution` is the execution that took the profile of the report's job, if one did:
    /// it alone uploads what Bencher took, and a user's upload names no execution.
    fn into_json(self, profile_execution: Option<JobExecutionId>) -> JsonArtifact {
        let Self {
            job_execution_id,
            uuid,
            iteration,
            path,
            kind,
            digest,
            size,
            created,
            evicted,
            ..
        } = self;
        JsonArtifact {
            uuid,
            iteration,
            path,
            kind,
            size,
            digest,
            profile: (job_execution_id.is_some() && job_execution_id == profile_execution)
                .then_some(true),
            created,
            evicted,
        }
    }
}

/// Whether the execution that takes the job's profile stored it.
fn profile_is_stored(conn: &mut DbConnection, job_id: JobId) -> QueryResult<bool> {
    let report_id = schema::job::table
        .filter(schema::job::id.eq(job_id))
        .select(schema::job::report_id)
        .first(conn)?;
    Ok(
        if let Some(execution_id) = profile_execution(conn, report_id)? {
            execution_paths(conn, execution_id)?.contains(&ArtifactPath::profile())
        } else {
            false
        },
    )
}

/// The execution that takes the profile of the report's job, once one was sent.
fn profile_execution(
    conn: &mut DbConnection,
    report_id: ReportId,
) -> QueryResult<Option<JobExecutionId>> {
    let job: Option<(JobId, JsonJobConfig)> = schema::job::table
        .filter(schema::job::report_id.eq(report_id))
        .select((schema::job::id, schema::job::config))
        .first(conn)
        .optional()?;
    let Some((job_id, iteration)) = job.and_then(|(job_id, config)| {
        let iteration = i32::try_from(config.profile_iteration()?).ok()?;
        Some((job_id, iteration))
    }) else {
        return Ok(None);
    };
    schema::job_execution::table
        .filter(schema::job_execution::job_id.eq(job_id))
        .filter(schema::job_execution::iteration.eq(iteration))
        .select(schema::job_execution::id)
        .first(conn)
        .optional()
}

#[derive(Debug, diesel::Insertable)]
#[diesel(table_name = artifact_table)]
struct InsertArtifact {
    uuid: ArtifactUuid,
    report_id: ReportId,
    job_execution_id: Option<JobExecutionId>,
    iteration: Iteration,
    path: ArtifactPath,
    kind: ArtifactKind,
    digest: ArtifactDigest,
    size: ArtifactSize,
    created: DateTime,
    evicted: Option<DateTime>,
}

/// Bytes whose row no longer holds them, which go once no other row does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Released {
    pub project: ProjectUuid,
    pub digest: ArtifactDigest,
}

/// What a runner's token for one execution may upload: the artifacts its job declared, to its
/// job's report, under its iteration, while it is in flight.
///
/// The execution that takes the job's profile uploads the profile and nothing the job declared.
///
/// The token names only the execution, so the execution's own row decides the rest, and an
/// execution that has its result uploads nothing more.
#[derive(Debug, Clone)]
pub struct ExecutionUpload {
    execution: JobUuid,
    project_id: ProjectId,
    report: ReportUuid,
    iteration: Iteration,
    paths: Vec<ArtifactPath>,
}

impl ExecutionUpload {
    /// The upload that the request's bearer token allows, or `None` for a credential that is no
    /// runner's token for an execution.
    pub async fn from_bearer(
        context: &ApiContext,
        jwt: Option<&Jwt>,
    ) -> Result<Option<Self>, HttpError> {
        let Some(jwt) = jwt else {
            return Ok(None);
        };
        let claims = match context
            .token_key
            .validate_runner_artifact(jwt, context.clock.now())
        {
            Ok(claims) => claims,
            Err(bencher_token::TokenError::Expired { .. }) => {
                return Err(api_error(
                    ErrorCode::ExecutionTokenInvalid,
                    "The runner's token for this execution expired with its timeout and the grace period.",
                ));
            },
            Err(_not_a_runner_token) => return Ok(None),
        };
        let execution = claims.sub;
        let conn = auth_conn!(context);
        let query_execution = QueryJobExecution::from_uuid(conn, execution)
            .map_err(resource_not_found_err!(Job, execution))?
            .ok_or_else(|| execution_not_found(execution))?;
        if !query_execution.status.is_in_flight() {
            return Err(api_error(
                ErrorCode::ExecutionTokenScope,
                format!("Execution ({execution}) has its result, so it uploads no more artifacts."),
            ));
        }
        // Only a runner that ran the execution uploads its files.
        context
            .handouts
            .reports(query_execution.runner_id, execution);
        let query_job = QueryJob::get(conn, query_execution.job_id)?;
        let report = schema::report::table
            .filter(schema::report::id.eq(query_execution.report_id))
            .select(schema::report::uuid)
            .first(conn)
            .map_err(resource_not_found_err!(Report, query_execution.report_id))?;
        Ok(Some(Self {
            execution,
            project_id: query_job.project_id,
            report,
            iteration: Iteration(u32::try_from(query_execution.iteration).unwrap_or_default()),
            paths: if query_execution.is_profile(&query_job) {
                vec![ArtifactPath::profile()]
            } else {
                query_job.config.artifact_paths.unwrap_or_default()
            },
        }))
    }

    pub fn execution(&self) -> JobUuid {
        self.execution
    }

    /// The project that the request names, if it is the execution's own.
    pub fn find_project(
        &self,
        conn: &mut DbConnection,
        project: &ProjectResourceId,
    ) -> Result<QueryProject, HttpError> {
        let query_project = QueryProject::from_resource_id(conn, project)?;
        if query_project.id == self.project_id {
            Ok(query_project)
        } else if !query_project.is_public() {
            Err(QueryProject::not_found(project))
        } else {
            Err(api_error(
                ErrorCode::ExecutionTokenScope,
                format!(
                    "The token of execution ({}) uploads only to the project of its job.",
                    self.execution
                ),
            ))
        }
    }

    /// Refuses a new upload but of a declared file of the execution, to its report.
    pub fn check_new(
        &self,
        report: ReportUuid,
        new_artifact: &JsonNewArtifact,
    ) -> Result<(), HttpError> {
        self.check(report, new_artifact.iteration, &new_artifact.path)
    }

    /// Refuses an upload, or its row, but of a declared file of the execution, to its report.
    pub async fn check_upload(
        &self,
        context: &ApiContext,
        query_project: &QueryProject,
        report: ReportUuid,
        upload: ArtifactUuid,
    ) -> Result<(), HttpError> {
        self.check_report(report)?;
        let report_id = report_id(auth_conn!(context), query_project, report)?;
        if let Some(row) = row_of_upload(auth_conn!(context), report_id, upload)? {
            return self.check(report, row.iteration, &row.path);
        }
        let session = report_session(context, query_project, report, upload).await?;
        let Some(artifact) = session.artifact() else {
            return Err(upload_not_found(upload));
        };
        self.check(report, artifact.iteration, &artifact.path)
    }

    fn check(
        &self,
        report: ReportUuid,
        iteration: Iteration,
        path: &ArtifactPath,
    ) -> Result<(), HttpError> {
        self.check_report(report)?;
        let execution = self.execution;
        if iteration != self.iteration {
            return Err(api_error(
                ErrorCode::ExecutionTokenScope,
                format!(
                    "The token of execution ({execution}) uploads only under its iteration ({}), not {iteration}.",
                    self.iteration
                ),
            ));
        }
        if !self.paths.contains(path) {
            return Err(api_error(
                ErrorCode::ExecutionTokenScope,
                format!("The token of execution ({execution}) does not upload artifact ({path})."),
            ));
        }
        Ok(())
    }

    fn check_report(&self, report: ReportUuid) -> Result<(), HttpError> {
        if report == self.report {
            Ok(())
        } else {
            Err(api_error(
                ErrorCode::ExecutionTokenScope,
                format!(
                    "The token of execution ({}) uploads only to the report of its job ({}).",
                    self.execution, self.report
                ),
            ))
        }
    }
}

/// An execution went back to the queue, so what its runner uploads belongs to no execution.
fn execution_not_found(execution: JobUuid) -> HttpError {
    api_error(
        ErrorCode::ExecutionTokenInvalid,
        format!("Execution ({execution}) of the token was not found."),
    )
}

/// The paths of the rows that the execution's runner stored.
pub fn execution_paths(
    conn: &mut DbConnection,
    job_execution_id: JobExecutionId,
) -> QueryResult<Vec<ArtifactPath>> {
    schema::artifact::table
        .filter(schema::artifact::job_execution_id.eq(job_execution_id))
        .select(schema::artifact::path)
        .load(conn)
}

/// The job's output without each failure that a runner listed for a file an execution of the job
/// stored after all, as a finish that the completion overtook stores it: the stored row wins.
///
/// So does the row of the job's profile, over why the job has none. How the command of a profile
/// failed is said only beside its row.
pub fn without_stored_failures(
    conn: &mut DbConnection,
    job_id: JobId,
    mut output: JsonJobOutput,
) -> QueryResult<JsonJobOutput> {
    if output.missing_profile.is_some() || output.profile_exit_code.is_some() {
        if profile_is_stored(conn, job_id)? {
            output.missing_profile = None;
        } else {
            output.profile_exit_code = None;
        }
    }
    if output
        .results
        .iter()
        .all(|run| run.failed_artifacts.is_none())
    {
        return Ok(output);
    }
    let mut stored: HashMap<i32, HashSet<ArtifactPath>> = HashMap::new();
    for (iteration, path) in schema::artifact::table
        .inner_join(schema::job_execution::table)
        .filter(schema::job_execution::job_id.eq(job_id))
        .select((schema::artifact::iteration, schema::artifact::path))
        .load::<(i32, ArtifactPath)>(conn)?
    {
        stored.entry(iteration).or_default().insert(path);
    }
    // Result `i` is iteration `i`: each execution holds its iteration's place, and only a failed
    // job's last execution, which comes after every other, may hold more or fewer than 1 run.
    for (iteration, run) in output.results.iter_mut().enumerate() {
        let Some(paths) = i32::try_from(iteration)
            .ok()
            .and_then(|iteration| stored.get(&iteration))
        else {
            continue;
        };
        if let Some(failed) = run.failed_artifacts.take() {
            let kept: Vec<_> = failed
                .into_iter()
                .filter(|failure| !paths.contains(&failure.path))
                .collect();
            run.failed_artifacts = (!kept.is_empty()).then_some(kept);
        }
    }
    Ok(output)
}

/// Starts the upload of a file of the project's report, which the plan's limit per run must
/// still have room for.
pub async fn start_upload(
    context: &ApiContext,
    query_project: &QueryProject,
    report: ReportUuid,
    new_artifact: JsonNewArtifact,
) -> Result<JsonArtifactUpload, HttpError> {
    let report_id = report_id(auth_conn!(context), query_project, report)?;
    let query_organization = query_project.organization(auth_conn!(context))?;
    let level = plan_level(context, &query_organization).await?;
    // The limit per run is checked inside the write lock, as the finish checks it again.
    if let Some(limit) = context.artifact_limits.for_plan(level) {
        let size = u64::from(new_artifact.size);
        let report_size = write_transaction!(context, |conn| report_size(conn, report_id))
            .map_err(resource_not_found_err!(Report, report_id))?;
        if report_size.saturating_add(size) > limit.per_run {
            return Err(per_run_error(
                report_size,
                size,
                limit.per_run,
                report,
                level,
            ));
        }
    }
    let JsonNewArtifact {
        iteration,
        path,
        size,
    } = new_artifact;
    let session = context
        .oci_storage
        .start_artifact_upload(
            &query_project.uuid,
            ArtifactUpload {
                report,
                iteration,
                path,
                size,
            },
        )
        .await
        .map_err(artifact_storage_error)?;
    Ok(JsonArtifactUpload {
        upload: artifact_uuid(session.id())?,
        offset: session.offset(),
        chunk_size: session.part_size(),
    })
}

/// Where an upload of the project's report stands.
pub async fn upload_status(
    context: &ApiContext,
    query_project: &QueryProject,
    report: ReportUuid,
    upload: ArtifactUuid,
) -> Result<JsonArtifactUpload, HttpError> {
    let session = report_session(context, query_project, report, upload).await?;
    Ok(JsonArtifactUpload {
        upload,
        offset: session.offset(),
        chunk_size: session.part_size(),
    })
}

/// Cancels an upload of the project's report.
pub async fn cancel_upload(
    context: &ApiContext,
    query_project: &QueryProject,
    report: ReportUuid,
    upload: ArtifactUuid,
) -> Result<(), HttpError> {
    report_session(context, query_project, report, upload).await?;
    context
        .oci_storage
        .cancel_upload(&upload_id(upload)?)
        .await
        .map_err(artifact_storage_error)
}

/// An upload that its finish may complete, or the row a finish sent before wrote.
pub enum Finish {
    /// The row takes the upload's UUID, so a finish sent again after its answer was lost
    /// returns the same row.
    Written(Box<JsonArtifact>),
    Ready(Box<Ready>),
}

/// An upload that holds every byte it declared.
pub struct Ready {
    pub session: UploadSession,
    pub owner: UploadOwner,
    pub finishing: Finishing,
}

/// What a finish writes once the upload's bytes are whole at their key.
pub struct Finishing {
    report: ReportUuid,
    report_id: ReportId,
    upload: ArtifactUuid,
    /// The execution whose runner uploads the file, for a remote job
    execution: Option<JobUuid>,
    artifact: ArtifactUpload,
    query_organization: QueryOrganization,
    level: PlanLevel,
}

/// Starts the finish of an upload of the project's report.
pub async fn begin_finish(
    context: &ApiContext,
    query_project: &QueryProject,
    report: ReportUuid,
    upload: ArtifactUuid,
    execution: Option<JobUuid>,
) -> Result<Finish, HttpError> {
    let report_id = report_id(auth_conn!(context), query_project, report)?;
    let row = row_of_upload(auth_conn!(context), report_id, upload)?;
    if let Some(row) = row {
        // A restart after the row and before its session ended leaves the session for this.
        end_session(context, upload).await;
        let json = finished_json(auth_conn!(context), row)?;
        return Ok(Finish::Written(Box::new(json)));
    }
    let session = report_session(context, query_project, report, upload).await?;
    let Some(artifact) = session.artifact().cloned() else {
        return Err(upload_not_found(upload));
    };
    let size = u64::from(artifact.size);
    if session.offset() != size {
        return Err(api_error(
            ErrorCode::UploadIncomplete,
            format!(
                "Upload ({upload}) holds {} of the {size} bytes it declared. Send the rest before it finishes.",
                session.offset()
            ),
        ));
    }
    let query_organization = query_project.organization(auth_conn!(context))?;
    let level = plan_level(context, &query_organization).await?;
    Ok(Finish::Ready(Box::new(Ready {
        session,
        owner: UploadOwner::Organization(query_organization.uuid),
        finishing: Finishing {
            report,
            report_id,
            upload,
            execution,
            artifact,
            query_organization,
            level,
        },
    })))
}

/// Writes the row of an upload whose bytes are whole at their key.
///
/// In one transaction, the row is written once the limit per run still has room for it, and then
/// the organization's oldest rows are evicted until its rows count at most its total. A run's own
/// rows are its organization's newest, and they count at most the limit per run, which is below
/// the total, so an upload never evicts its own run.
///
/// The upload's session stays until the row commits or is refused for good: its report is gone, its
/// execution went back to the queue, the limit per run refuses it, or its bytes are missing. A
/// restart, or a failure of the write itself, keeps the session and the bytes, so the finish sent
/// again completes from the session: before the bytes are whole at their key, it resumes the
/// storage finish; once they are, it finds them there and writes the row. No row holds the bytes
/// before the row commits, so a finish never sent again leaves them for the sweep, and the session
/// for the stale upload sweep. Once the row commits, the bytes that eviction released and that no
/// row holds any more are deleted, and a restart before that leaks them for the sweep. A finish
/// sent again after the row commits returns the row, and ends a session a restart left.
pub async fn end_finish(
    log: &Logger,
    context: &ApiContext,
    query_project: &QueryProject,
    finishing: Finishing,
    digest: ArtifactDigest,
) -> Result<JsonArtifact, HttpError> {
    let Finishing {
        report,
        report_id,
        upload,
        execution,
        artifact,
        query_organization,
        level,
    } = finishing;
    let limit = context.artifact_limits.for_plan(level);
    let size = u64::from(artifact.size);
    let storage_digest = storage_digest(&digest)?;

    let holds = context.oci_storage.lock_artifact_holds().await;
    let stored = context
        .oci_storage
        .artifact_exists(&query_project.uuid, &storage_digest, size)
        .await
        .map_err(artifact_storage_error)?;
    let written = if stored {
        let insert = InsertArtifact {
            uuid: upload,
            report_id,
            job_execution_id: None,
            iteration: artifact.iteration,
            kind: artifact.path.kind(),
            path: artifact.path,
            digest: digest.clone(),
            size: artifact.size,
            created: context.clock.now(),
            evicted: None,
        };
        write_row(
            context,
            query_project,
            &query_organization,
            insert,
            execution,
            limit,
        )
        .await
    } else {
        Err(WriteRow::Refused(api_error(
            ErrorCode::UploadDeleted,
            format!(
                "The bytes of upload ({upload}) were deleted before its row was written. Upload the file again."
            ),
        )))
    };
    let released = match &written {
        Ok((_row, evicted)) => evicted.clone(),
        // The finish sent again needs the bytes.
        Err(WriteRow::Failed(_error)) => Vec::new(),
        Err(WriteRow::Refused(_) | WriteRow::PerRun { .. }) => vec![Released {
            project: query_project.uuid,
            digest,
        }],
    };
    delete_unheld(log, context, &released).await;
    drop(holds);
    // Once the row is written or refused for good, no finish needs the session again.
    if !matches!(written, Err(WriteRow::Failed(_))) {
        end_session(context, upload).await;
    }

    match written {
        Ok((row, _evicted)) => finished_json(auth_conn!(context), row),
        Err(WriteRow::Refused(error) | WriteRow::Failed(error)) => Err(error),
        Err(WriteRow::PerRun { report_size }) => Err(per_run_error(
            report_size,
            size,
            limit.map_or(0, |limit| limit.per_run),
            report,
            level,
        )),
    }
}

/// Why a row was not written.
enum WriteRow {
    /// Refused for good: the report or the execution is gone, or the bytes are missing.
    Refused(HttpError),
    /// The write itself failed, as a locked database fails it, and a finish sent again may succeed.
    Failed(HttpError),
    /// The run's rows already count `report_size` bytes, and the new row does not fit.
    PerRun { report_size: u64 },
}

/// Writes the row once the limit per run has room for it, and evicts the organization's oldest
/// rows until it is under its total, in one transaction.
///
/// It looks up the `execution` that uploaded the file in that transaction too, since the execution
/// may have gone back to the queue in the meantime, which removes its row.
async fn write_row(
    context: &ApiContext,
    query_project: &QueryProject,
    query_organization: &QueryOrganization,
    mut insert: InsertArtifact,
    execution: Option<JobUuid>,
    limit: Option<ArtifactLimit>,
) -> Result<(QueryArtifact, Vec<Released>), WriteRow> {
    let report_id = insert.report_id;
    let size = u64::from(insert.size);
    let now = insert.created;
    let upload = insert.uuid;
    let written = write_transaction!(context, |conn| {
        let live = schema::report::table
            .inner_join(schema::project::table)
            .filter(schema::report::id.eq(report_id))
            .filter(schema::project::deleted.is_null())
            .count()
            .get_result::<i64>(conn)?;
        if live == 0 {
            return Ok(Err(WriteRow::Refused(api_error(
                ErrorCode::NotFound(BencherResource::Report),
                format!("The report of upload ({upload}) is gone, so its file is not stored."),
            ))));
        }
        if let Some(execution) = execution {
            let Some(query_execution) = QueryJobExecution::from_uuid(conn, execution)? else {
                return Ok(Err(WriteRow::Refused(execution_not_found(execution))));
            };
            insert.job_execution_id = Some(query_execution.id);
        }
        if let Some(limit) = limit {
            let report_size = report_size(conn, report_id)?;
            if report_size.saturating_add(size) > limit.per_run {
                return Ok(Err(WriteRow::PerRun { report_size }));
            }
        }
        diesel::insert_into(schema::artifact::table)
            .values(&insert)
            .execute(conn)?;
        let evicted = if let Some(limit) = limit {
            evict_oldest(conn, query_organization.id, limit.total, now)?
        } else {
            Vec::new()
        };
        let row = schema::artifact::table
            .filter(schema::artifact::uuid.eq(upload))
            .select(QueryArtifact::as_select())
            .first(conn)?;
        QueryResult::Ok(Ok((row, evicted)))
    });
    written.map_err(|e| {
        WriteRow::Failed(resource_conflict_err!(Artifact, (query_project, upload))(e))
    })?
}

/// Evicts the organization's oldest rows that hold their bytes until its rows count at most
/// `total` bytes, and returns the bytes each evicted row held.
fn evict_oldest(
    conn: &mut DbConnection,
    organization_id: OrganizationId,
    total: u64,
    now: DateTime,
) -> QueryResult<Vec<Released>> {
    let mut held = organization_size(conn, organization_id)?;
    if held <= total {
        return Ok(Vec::new());
    }
    let oldest: Vec<(ArtifactId, ArtifactSize, ArtifactDigest, ProjectUuid)> =
        schema::artifact::table
            .inner_join(schema::report::table.inner_join(schema::project::table))
            .filter(schema::project::organization_id.eq(organization_id))
            .filter(schema::artifact::evicted.is_null())
            .order((schema::artifact::created, schema::artifact::id))
            .select((
                schema::artifact::id,
                schema::artifact::size,
                schema::artifact::digest,
                schema::project::uuid,
            ))
            .load(conn)?;
    let mut evicted = Vec::new();
    let mut released = Vec::new();
    for (id, size, digest, project) in oldest {
        if held <= total {
            break;
        }
        held = held.saturating_sub(u64::from(size));
        evicted.push(id);
        released.push(Released { project, digest });
    }
    diesel::update(schema::artifact::table.filter(schema::artifact::id.eq_any(evicted)))
        .set(schema::artifact::evicted.eq(now))
        .execute(conn)?;
    Ok(released)
}

/// Evicts every row of the project, as its delete does, and returns how many it evicted.
pub fn evict_project(
    conn: &mut DbConnection,
    project_id: ProjectId,
    now: DateTime,
) -> QueryResult<usize> {
    let reports = schema::report::table
        .filter(schema::report::project_id.eq(project_id))
        .select(schema::report::id);
    diesel::update(
        schema::artifact::table
            .filter(schema::artifact::report_id.eq_any(reports))
            .filter(schema::artifact::evicted.is_null()),
    )
    .set(schema::artifact::evicted.eq(now))
    .execute(conn)
}

/// The bytes that the report's rows hold, for its delete to release once its rows are gone.
pub fn report_holds(conn: &mut DbConnection, report_id: ReportId) -> QueryResult<Vec<Released>> {
    let held: Vec<(ArtifactDigest, ProjectUuid)> = schema::artifact::table
        .inner_join(schema::report::table.inner_join(schema::project::table))
        .filter(schema::artifact::report_id.eq(report_id))
        .filter(schema::artifact::evicted.is_null())
        .select((schema::artifact::digest, schema::project::uuid))
        .distinct()
        .load(conn)?;
    Ok(held
        .into_iter()
        .map(|(digest, project)| Released { project, digest })
        .collect())
}

/// Deletes each of the released bytes that no row holds any more.
pub async fn release(log: &Logger, context: &ApiContext, released: &[Released]) {
    if released.is_empty() {
        return;
    }
    let holds = context.oci_storage.lock_artifact_holds().await;
    delete_unheld(log, context, released).await;
    drop(holds);
}

/// Deletes the bytes of every artifact of the projects, whose rows are gone or evicted.
pub async fn release_projects(log: &Logger, context: &ApiContext, projects: &[ProjectUuid]) {
    if projects.is_empty() {
        return;
    }
    let holds = context.oci_storage.lock_artifact_holds().await;
    for project in projects {
        if let Err(error) = context.oci_storage.delete_project_artifacts(project).await {
            slog::warn!(log, "Failed to delete the artifacts of a deleted project, which the sweep deletes later"; "project" => %project, "error" => %error);
        }
    }
    drop(holds);
}

/// Deletes each of the bytes that no row holds, under the lock on holds that the caller has.
async fn delete_unheld(log: &Logger, context: &ApiContext, released: &[Released]) {
    for Released { project, digest } in released {
        let held = match auth_conn_for(context).await {
            Ok(mut conn) => is_held(&mut conn, *project, digest),
            Err(error) => {
                slog::warn!(log, "Failed to read the holds on artifact bytes, which the sweep deletes later"; "error" => %error);
                continue;
            },
        };
        match held {
            Ok(true) => {},
            Ok(false) => {
                let deleted = match storage_digest(digest) {
                    Ok(storage_digest) => context
                        .oci_storage
                        .delete_artifact(project, &storage_digest)
                        .await
                        .map_err(|e| e.to_string()),
                    Err(error) => Err(error.to_string()),
                };
                if let Err(error) = deleted {
                    slog::warn!(log, "Failed to delete artifact bytes no row holds, which the sweep deletes later"; "project" => %project, "digest" => %digest, "error" => error);
                }
            },
            Err(error) => {
                slog::warn!(log, "Failed to read the holds on artifact bytes, which the sweep deletes later"; "project" => %project, "digest" => %digest, "error" => %error);
            },
        }
    }
}

/// Deletes the stored artifact bytes that no row holds and that are older than any open upload,
/// which a restart between a row's delete and the delete of its bytes leaks.
///
/// Bytes younger than an upload session may live are kept: an upload that has just put them
/// may still write the row that holds them.
pub async fn sweep_artifacts(log: &Logger, context: &ApiContext) {
    let artifacts = match context.oci_storage.list_artifacts().await {
        Ok(artifacts) => artifacts,
        Err(error) => {
            slog::warn!(log, "Failed to list the stored artifacts to sweep"; "error" => %error);
            return;
        },
    };
    let timeout = i64::try_from(context.oci_storage.upload_timeout()).unwrap_or(i64::MAX);
    let cutoff = context.clock.now().timestamp().saturating_sub(timeout);
    let released: Vec<Released> = artifacts
        .into_iter()
        .filter(|artifact| artifact.last_modified < cutoff)
        .filter_map(|artifact| {
            Some(Released {
                project: artifact.project,
                digest: artifact.digest.as_str().parse().ok()?,
            })
        })
        .collect();
    let count = released.len();
    release(log, context, &released).await;
    slog::info!(log, "Swept the stored artifacts"; "older than any upload" => count);
}

/// The plan level of the organization's artifact limits.
///
/// On Bencher Cloud, a subscription that is active, in its trial, or past due has its plan's
/// level, read from Stripe, and any other is Free. On Bencher Self-Hosted, a valid license, its
/// grace included, is Enterprise, and no license or an expired one is Free.
async fn plan_level(
    context: &ApiContext,
    query_organization: &QueryOrganization,
) -> Result<PlanLevel, HttpError> {
    if !context.is_bencher_cloud {
        return Ok(
            if OrganizationLicense::get_valid(
                &context.licensor,
                query_organization,
                context.clock.now(),
            )
            .is_some()
            {
                PlanLevel::Enterprise
            } else {
                PlanLevel::Free
            },
        );
    }
    let biller = context.biller()?;
    let Some(query_plan) = plan::QueryPlan::belonging_to(query_organization)
        .first::<plan::QueryPlan>(auth_conn!(context))
        .optional()
        .map_err(resource_not_found_err!(Plan, query_organization))?
    else {
        return Ok(PlanLevel::Free);
    };
    Ok(query_plan
        .to_metered_plan(biller)
        .await?
        // A past due subscription keeps its plan while Stripe retries the payment.
        .filter(|json_plan| json_plan.status.is_active() || json_plan.status == PlanStatus::PastDue)
        .map_or(PlanLevel::Free, |json_plan| json_plan.level))
}

/// Refuses an upload to a project of an unclaimed organization, with the way to claim it.
pub fn check_claimed(
    conn: &mut DbConnection,
    context: &ApiContext,
    query_project: &QueryProject,
) -> Result<(), HttpError> {
    let query_organization = query_project.organization(conn)?;
    if query_organization.is_claimed(conn)? {
        return Ok(());
    }
    Err(api_error(
        ErrorCode::ArtifactsNeedClaim,
        unclaimed_artifacts(
            &query_project.slug,
            query_organization.uuid,
            Some(context.console_url.clone()),
        ),
    ))
}

/// Refuses a job in CI a report that its own CI access did not send. A long run gets a new token
/// between its report and its files, so the access decides and not the token.
pub fn check_ci_access(
    conn: &mut DbConnection,
    query_project: &QueryProject,
    report: ReportUuid,
    ci_actor: &CiActor,
) -> Result<(), HttpError> {
    let sender: Option<CiAccessId> = schema::report::table
        .filter(schema::report::project_id.eq(query_project.id))
        .filter(schema::report::uuid.eq(report))
        .select(schema::report::ci_access_id)
        .first(conn)
        .map_err(resource_not_found_err!(Report, (query_project, report)))?;
    if sender == Some(ci_actor.access_id) {
        Ok(())
    } else {
        Err(api_error(
            ErrorCode::CiTokenNotAllowed,
            format!(
                "Report ({report}) was not sent through this job's CI access, so the job cannot upload artifacts to it. Use an API key."
            ),
        ))
    }
}

fn per_run_error(
    report_size: u64,
    size: u64,
    per_run: u64,
    report: ReportUuid,
    level: PlanLevel,
) -> HttpError {
    let plan = match level {
        PlanLevel::Free => "Free",
        PlanLevel::Pro => "Pro",
        PlanLevel::Enterprise => "Enterprise",
    };
    api_error(
        ErrorCode::ArtifactLimit,
        format!(
            "A file of {} would take the artifacts of report ({report}) to {}, over the {plan} plan's limit of {} per run.",
            bytes(size),
            bytes(report_size.saturating_add(size)),
            bytes(per_run)
        ),
    )
}

/// Bytes in the largest decimal unit that holds them whole.
fn bytes(bytes: u64) -> String {
    const MB: u64 = 1_000_000;
    if bytes >= GB && bytes.is_multiple_of(GB) {
        format!("{} GB", bytes.div_euclid(GB))
    } else if bytes >= MB && bytes.is_multiple_of(MB) {
        format!("{} MB", bytes.div_euclid(MB))
    } else {
        format!("{bytes} bytes")
    }
}

fn report_id(
    conn: &mut DbConnection,
    query_project: &QueryProject,
    report: ReportUuid,
) -> Result<ReportId, HttpError> {
    schema::report::table
        .filter(schema::report::project_id.eq(query_project.id))
        .filter(schema::report::uuid.eq(report))
        .select(schema::report::id)
        .first(conn)
        .map_err(resource_not_found_err!(Report, (query_project, report)))
}

/// The row of the project's report that a finish of the upload wrote, if one did.
pub fn finished_row(
    conn: &mut DbConnection,
    query_project: &QueryProject,
    report: ReportUuid,
    upload: ArtifactUuid,
) -> Result<Option<JsonArtifact>, HttpError> {
    let report_id = report_id(conn, query_project, report)?;
    row_of_upload(conn, report_id, upload)?
        .map(|row| finished_json(conn, row))
        .transpose()
}

fn finished_json(conn: &mut DbConnection, row: QueryArtifact) -> Result<JsonArtifact, HttpError> {
    let profile_execution = profile_execution(conn, row.report_id)
        .map_err(resource_not_found_err!(Artifact, row.uuid))?;
    Ok(row.into_json(profile_execution))
}

fn row_of_upload(
    conn: &mut DbConnection,
    report_id: ReportId,
    upload: ArtifactUuid,
) -> Result<Option<QueryArtifact>, HttpError> {
    schema::artifact::table
        .filter(schema::artifact::report_id.eq(report_id))
        .filter(schema::artifact::uuid.eq(upload))
        .select(QueryArtifact::as_select())
        .first(conn)
        .optional()
        .map_err(resource_not_found_err!(Artifact, (report_id, upload)))
}

/// The row of an artifact of the project's report.
pub fn get_artifact(
    conn: &mut DbConnection,
    query_project: &QueryProject,
    report: ReportUuid,
    artifact: ArtifactUuid,
) -> Result<QueryArtifact, HttpError> {
    let report_id = report_id(conn, query_project, report)?;
    row_of_upload(conn, report_id, artifact)?.ok_or_else(|| {
        api_error(
            ErrorCode::NotFound(BencherResource::Artifact),
            format!("Artifact ({artifact}) of report ({report}) was not found."),
        )
    })
}

/// The bytes that the report's rows hold, each row counted in full.
fn report_size(conn: &mut DbConnection, report_id: ReportId) -> QueryResult<u64> {
    let sizes: Vec<ArtifactSize> = schema::artifact::table
        .filter(schema::artifact::report_id.eq(report_id))
        .filter(schema::artifact::evicted.is_null())
        .select(schema::artifact::size)
        .load(conn)?;
    Ok(sum(sizes))
}

/// The bytes that the organization's rows hold, each row counted in full.
fn organization_size(conn: &mut DbConnection, organization_id: OrganizationId) -> QueryResult<u64> {
    let sizes: Vec<ArtifactSize> = schema::artifact::table
        .inner_join(schema::report::table.inner_join(schema::project::table))
        .filter(schema::project::organization_id.eq(organization_id))
        .filter(schema::artifact::evicted.is_null())
        .select(schema::artifact::size)
        .load(conn)?;
    Ok(sum(sizes))
}

fn sum(sizes: Vec<ArtifactSize>) -> u64 {
    sizes
        .into_iter()
        .map(u64::from)
        .fold(0, u64::saturating_add)
}

/// Whether any row of the project holds the bytes of `digest`.
fn is_held(
    conn: &mut DbConnection,
    project: ProjectUuid,
    digest: &ArtifactDigest,
) -> QueryResult<bool> {
    diesel::select(exists(
        schema::artifact::table
            .inner_join(
                schema::report::table
                    .inner_join(schema::project::table)
                    .on(schema::report::id.eq(schema::artifact::report_id)),
            )
            .filter(schema::project::uuid.eq(project))
            .filter(
                schema::artifact::digest
                    .eq(digest)
                    .and(schema::artifact::evicted.is_null()),
            ),
    ))
    .get_result(conn)
}

async fn auth_conn_for(
    context: &ApiContext,
) -> Result<impl std::ops::DerefMut<Target = DbConnection> + '_, HttpError> {
    context.database.get_auth_conn().await
}

/// Loads an upload's session, which must be an artifact's of the project's report.
pub async fn report_session(
    context: &ApiContext,
    query_project: &QueryProject,
    report: ReportUuid,
    upload: ArtifactUuid,
) -> Result<UploadSession, HttpError> {
    let session = context
        .oci_storage
        .artifact_upload_session(&upload_id(upload)?, &query_project.uuid)
        .await
        .map_err(|error| {
            if let OciStorageError::UploadNotFound(_) = error {
                upload_not_found(upload)
            } else {
                artifact_storage_error(error)
            }
        })?;
    if session
        .artifact()
        .is_some_and(|artifact| artifact.report == report)
    {
        Ok(session)
    } else {
        Err(upload_not_found(upload))
    }
}

fn upload_not_found(upload: ArtifactUuid) -> HttpError {
    api_error(
        ErrorCode::UploadNotFound,
        format!("Upload ({upload}) was not found, or it has ended. Start the upload again."),
    )
}

/// Ends the upload's session. A session left by a failure here goes with the stale upload sweep.
async fn end_session(context: &ApiContext, upload: ArtifactUuid) {
    if let Ok(upload_id) = upload_id(upload) {
        context.oci_storage.end_artifact_upload(&upload_id).await;
    }
}

/// The upload whose ID is the artifact's UUID.
fn upload_id(upload: ArtifactUuid) -> Result<UploadId, HttpError> {
    upload
        .to_string()
        .parse()
        .map_err(|_e| upload_not_found(upload))
}

fn artifact_uuid(upload_id: &UploadId) -> Result<ArtifactUuid, HttpError> {
    upload_id.as_str().parse().map_err(|e| {
        issue_error(
            "Failed to read an upload ID",
            &format!("Upload ID ({upload_id}) is not a UUID"),
            e,
        )
    })
}

fn storage_digest(digest: &ArtifactDigest) -> Result<Digest, HttpError> {
    digest
        .as_ref()
        .parse()
        .map_err(|e| api_error(ErrorCode::UploadInvalid, e))
}

/// The answer to a failed storage request of an artifact upload.
pub fn artifact_storage_error(error: OciStorageError) -> HttpError {
    match error {
        OciStorageError::SizeExceeded { size, max } => api_error(
            ErrorCode::UploadOverSize,
            format!("The upload would hold {size} bytes, past the {max} bytes it declared."),
        ),
        OciStorageError::DigestMismatch { expected, actual } => api_error(
            ErrorCode::UploadDigestMismatch,
            format!("The uploaded bytes hash to {actual}, not {expected}. Upload the file again."),
        ),
        OciStorageError::PartStalled(_) => api_error(ErrorCode::UploadStalled, error),
        OciStorageError::UploadNotFound(_) | OciStorageError::BlobNotFound(_) => {
            api_error(ErrorCode::UploadNotFound, error)
        },
        OciStorageError::InvalidContent(_) | OciStorageError::BlobUploadInvalidContent(_) => {
            api_error(ErrorCode::UploadInvalid, error)
        },
        OciStorageError::Storage(_)
        | OciStorageError::ManifestNotFound(_)
        | OciStorageError::Config(_)
        | OciStorageError::Json(_)
        | OciStorageError::EtagMismatch(_) => issue_error(
            "Failed to store an artifact",
            "Artifact storage failed",
            error,
        ),
    }
}

/// The answer to a failed request body or storage request of an artifact upload.
pub fn artifact_write_error(error: UploadWriteError<HttpError>) -> HttpError {
    match error {
        UploadWriteError::Body(error) => error,
        UploadWriteError::Storage(error) => artifact_storage_error(error),
    }
}

#[cfg(test)]
mod tests {
    use super::bytes;

    #[test]
    fn bytes_names_the_largest_whole_unit() {
        assert_eq!(bytes(1_000_000_000), "1 GB");
        assert_eq!(bytes(100_000_000_000), "100 GB");
        assert_eq!(bytes(1_500_000_000), "1500 MB");
        assert_eq!(bytes(10), "10 bytes");
        assert_eq!(bytes(1_000_001), "1000001 bytes");
    }
}
