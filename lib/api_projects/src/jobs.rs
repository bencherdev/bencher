#![cfg(feature = "plus")]

use std::collections::HashMap;

use bencher_endpoint::{CorsResponse, Endpoint, Get, ResponseOk, TotalCount};
use bencher_json::{
    JobStatus, JobUuid, JsonDirection, JsonJob, JsonPagination, ProjectResourceId, ProjectUuid,
    ReportUuid,
    runner::{JsonJobOutput, JsonJobs},
};
use bencher_schema::{
    actor_conn,
    context::ApiContext,
    error::{resource_not_found_err, with_auth_hint},
    model::{
        project::{
            QueryProject, artifact,
            project_setup::{QueryProjectSetup, SetupSender},
        },
        runner::{JobId, QueryJob, QueryJobCallbackView, QueryJobGitHubView},
        user::actor::ApiActor,
    },
    schema,
};
use diesel::{ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _, SelectableHelper as _};
use dropshot::{HttpError, Path, Query, RequestContext, endpoint};
use schemars::JsonSchema;
use serde::Deserialize;

#[derive(Deserialize, JsonSchema)]
pub struct ProjJobsParams {
    /// The slug or UUID for a project.
    pub project: ProjectResourceId,
}

pub type ProjJobsPagination = JsonPagination<ProjJobsSort>;

#[derive(Debug, Clone, Copy, Default, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ProjJobsSort {
    /// Sort by creation date time.
    #[default]
    Created,
}

#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
pub struct ProjJobsQuery {
    /// Filter by job status.
    pub status: Option<JobStatus>,
}

#[endpoint {
    method = OPTIONS,
    path = "/v0/projects/{project}/jobs",
    tags = ["jobs"]
}]
pub async fn proj_jobs_options(
    _rqctx: RequestContext<ApiContext>,
    _path_params: Path<ProjJobsParams>,
    _pagination_params: Query<ProjJobsPagination>,
    _query_params: Query<ProjJobsQuery>,
) -> Result<CorsResponse, HttpError> {
    Ok(Endpoint::cors(&[Get.into()]))
}

/// List jobs for a project
///
/// ➕ Bencher Plus: List all jobs for a project.
/// The job output is not included in the list response.
/// If the project is public, then the user does not need to be authenticated.
/// If the project is private, then the user must be authenticated and have `view` permissions for the project,
/// or provide a valid project key for the project.
/// By default, the jobs are sorted by creation date time in reverse chronological order.
/// The HTTP response header `X-Total-Count` contains the total number of jobs.
#[endpoint {
    method = GET,
    path = "/v0/projects/{project}/jobs",
    tags = ["jobs"]
}]
pub async fn proj_jobs_get(
    rqctx: RequestContext<ApiContext>,
    path_params: Path<ProjJobsParams>,
    pagination_params: Query<ProjJobsPagination>,
    query_params: Query<ProjJobsQuery>,
) -> Result<ResponseOk<JsonJobs>, HttpError> {
    let api_actor = ApiActor::new(&rqctx).await?;
    let (json, total_count) = get_ls_inner(
        rqctx.context(),
        path_params.into_inner(),
        pagination_params.into_inner(),
        query_params.into_inner(),
        &api_actor,
    )
    .await
    .map_err(with_auth_hint)?;
    Ok(Get::response_ok_with_total_count(
        json,
        api_actor.is_auth(),
        total_count,
    ))
}

/// NOTE: Job output is intentionally not fetched for list responses.
///
/// Output is only included in single-job GET responses for terminal jobs,
/// since fetching output from blob storage for every job in a list would
/// be a performance concern.
pub async fn get_ls_inner(
    context: &ApiContext,
    path_params: ProjJobsParams,
    pagination_params: ProjJobsPagination,
    query_params: ProjJobsQuery,
    api_actor: &ApiActor,
) -> Result<(JsonJobs, TotalCount), HttpError> {
    let query_project = QueryProject::is_allowed_actor_pub(
        actor_conn!(context, api_actor),
        &context.rbac,
        &context.rate_limiting,
        &path_params.project,
        api_actor,
    )?;

    let json_jobs = actor_conn!(context, api_actor, |conn| {
        // The page is picked from the project's index alone, so an offset skips index
        // entries, and only the page's jobs are joined to their report and callback.
        let page = get_ls_query(&query_project, &pagination_params, &query_params)
            .offset(pagination_params.offset())
            .limit(pagination_params.limit())
            .load::<JobId>(conn)
            .map_err(resource_not_found_err!(
                Job,
                (&query_project, &pagination_params, &query_params)
            ))?;
        let mut jobs = schema::job::table
            .inner_join(schema::report::table)
            .left_join(schema::job_callback::table)
            .left_join(schema::job_github::table)
            .filter(schema::job::id.eq_any(&page))
            .select((
                QueryJob::as_select(),
                schema::report::uuid,
                Option::<QueryJobCallbackView>::as_select(),
                Option::<QueryJobGitHubView>::as_select(),
            ))
            .load::<(
                QueryJob,
                ReportUuid,
                Option<QueryJobCallbackView>,
                Option<QueryJobGitHubView>,
            )>(conn)
            .map_err(resource_not_found_err!(
                Job,
                (&query_project, &pagination_params, &query_params)
            ))?
            .into_iter()
            .map(|row| (row.0.id, row))
            .collect::<HashMap<_, _>>();
        page.iter()
            .filter_map(|job_id| jobs.remove(job_id))
            .map(|(job, report_uuid, callback, github)| {
                job.into_json_with_github(conn, report_uuid, callback, github)
            })
            .collect::<Result<Vec<_>, _>>()?
    });

    let total_count = get_ls_count_query(&query_project, &query_params)
        .count()
        .get_result::<i64>(actor_conn!(context, api_actor))
        .map_err(resource_not_found_err!(
            Job,
            (&query_project, &pagination_params, &query_params)
        ))?
        .try_into()?;

    Ok((json_jobs.into(), total_count))
}

fn get_ls_query<'q>(
    query_project: &'q QueryProject,
    pagination_params: &ProjJobsPagination,
    query_params: &'q ProjJobsQuery,
) -> schema::job::BoxedQuery<'q, diesel::sqlite::Sqlite, diesel::sql_types::Integer> {
    let mut query = schema::job::table
        .filter(schema::job::project_id.eq(query_project.id))
        .select(schema::job::id)
        .into_boxed();

    if let Some(status) = query_params.status {
        query = query.filter(schema::job::status.eq(status));
    }

    // The id breaks ties in creation time, so paging in either direction is a total order.
    match pagination_params.order() {
        ProjJobsSort::Created => match pagination_params.direction {
            Some(JsonDirection::Asc) => {
                query.order((schema::job::created.asc(), schema::job::id.asc()))
            },
            Some(JsonDirection::Desc) | None => {
                query.order((schema::job::created.desc(), schema::job::id.desc()))
            },
        },
    }
}

/// The count reads `job` alone, so it never visits a report or a callback.
fn get_ls_count_query<'q>(
    query_project: &'q QueryProject,
    query_params: &'q ProjJobsQuery,
) -> schema::job::BoxedQuery<'q, diesel::sqlite::Sqlite> {
    let query = schema::job::table
        .filter(schema::job::project_id.eq(query_project.id))
        .into_boxed();
    if let Some(status) = query_params.status {
        query.filter(schema::job::status.eq(status))
    } else {
        query
    }
}

#[derive(Deserialize, JsonSchema)]
pub struct ProjJobParams {
    /// The slug or UUID for a project.
    pub project: ProjectResourceId,
    /// The UUID for a job.
    pub job: JobUuid,
}

#[endpoint {
    method = OPTIONS,
    path = "/v0/projects/{project}/jobs/{job}",
    tags = ["jobs"]
}]
pub async fn proj_job_options(
    _rqctx: RequestContext<ApiContext>,
    _path_params: Path<ProjJobParams>,
) -> Result<CorsResponse, HttpError> {
    Ok(Endpoint::cors(&[Get.into()]))
}

/// View a job
///
/// ➕ Bencher Plus: View a job for a project.
/// If the project is public, then the user does not need to be authenticated.
/// If the project is private, then the user must be authenticated and have `view` permissions for the project,
/// or provide a valid project key for the project.
/// The job output is only included in the response for terminal (completed, failed, or canceled) jobs
/// when the user is authenticated and has `view` permissions for the project.
#[endpoint {
    method = GET,
    path = "/v0/projects/{project}/jobs/{job}",
    tags = ["jobs"]
}]
pub async fn proj_job_get(
    rqctx: RequestContext<ApiContext>,
    path_params: Path<ProjJobParams>,
) -> Result<ResponseOk<JsonJob>, HttpError> {
    let api_actor = ApiActor::new_with_ci(&rqctx).await?;
    let json = get_one_inner(
        rqctx.context(),
        path_params.into_inner(),
        &api_actor,
        &rqctx.log,
    )
    .await
    .map_err(with_auth_hint)?;
    Ok(Get::response_ok(json, api_actor.is_auth()))
}

pub async fn get_one_inner(
    context: &ApiContext,
    path_params: ProjJobParams,
    api_actor: &ApiActor,
    log: &slog::Logger,
) -> Result<JsonJob, HttpError> {
    let query_project = QueryProject::is_allowed_actor_pub(
        actor_conn!(context, api_actor),
        &context.rbac,
        &context.rate_limiting,
        &path_params.project,
        api_actor,
    )?;

    let job_uuid = path_params.job;

    let (query_job, report_uuid, callback, github): (
        QueryJob,
        ReportUuid,
        Option<QueryJobCallbackView>,
        Option<QueryJobGitHubView>,
    ) = schema::job::table
        .inner_join(schema::report::table)
        .left_join(schema::job_callback::table)
        .left_join(schema::job_github::table)
        .filter(schema::job::project_id.eq(query_project.id))
        .filter(schema::job::uuid.eq(job_uuid))
        .select((
            QueryJob::as_select(),
            schema::report::uuid,
            Option::<QueryJobCallbackView>::as_select(),
            Option::<QueryJobGitHubView>::as_select(),
        ))
        .first(actor_conn!(context, api_actor))
        .map_err(resource_not_found_err!(Job, (&query_project, job_uuid)))?;
    // Between 2 runs an agent waits here
    QueryProjectSetup::note(context, query_project.id, SetupSender::of(api_actor)).await;

    let output = if query_job.status.has_run() && api_actor.is_auth() {
        job_output(context, api_actor, log, query_project.uuid, &query_job).await?
    } else {
        None
    };
    let mut job = query_job.into_json_with_github(
        actor_conn!(context, api_actor),
        report_uuid,
        callback,
        github,
    )?;
    job.output = output;

    Ok(job)
}

/// The output of a job that ran, for an authenticated reader: its stored output with the error
/// its job recorded, without a listed failure of a file that is stored.
async fn job_output(
    context: &ApiContext,
    api_actor: &ApiActor,
    log: &slog::Logger,
    project: ProjectUuid,
    query_job: &QueryJob,
) -> Result<Option<JsonJobOutput>, HttpError> {
    let stored = match context
        .oci_storage()
        .job_output()
        .get(project, query_job.uuid)
        .await
    {
        Ok(output) => output,
        Err(e) => {
            slog::warn!(log, "Failed to retrieve job output"; "job_uuid" => %query_job.uuid, "error" => %e);
            None
        },
    };
    let Some(output) = with_recorded_error(stored, query_job.status, query_job.error.clone())
    else {
        return Ok(None);
    };
    artifact::without_stored_failures(actor_conn!(context, api_actor), query_job.id, output)
        .map(Some)
        .map_err(resource_not_found_err!(Artifact, query_job.uuid))
}

/// A job's stored output with the error its job recorded when it failed. A job failed before jobs
/// recorded their error keeps it in its stored output alone, and a job that did not fail shows
/// none, whatever an earlier try left in its stored output.
fn with_recorded_error(
    stored: Option<JsonJobOutput>,
    status: JobStatus,
    error: Option<String>,
) -> Option<JsonJobOutput> {
    if status != JobStatus::Failed {
        return stored.map(|output| JsonJobOutput {
            error: None,
            ..output
        });
    }
    let Some(error) = error else {
        return stored;
    };
    Some(match stored {
        Some(output) => JsonJobOutput {
            error: Some(error),
            ..output
        },
        None => JsonJobOutput {
            results: Vec::new(),
            error: Some(error),
            missing_profile: None,
            profile_exit_code: None,
        },
    })
}
