use std::iter;

use bencher_endpoint::{
    CorsResponse, Delete, Endpoint, Get, Post, ResponseCreated, ResponseDeleted, ResponseOk,
    TotalCount, TypedBody,
};
use bencher_json::{
    JsonDirection, JsonNewReport, JsonPagination, JsonReport, JsonReports, ProjectResourceId,
    ReportUuid,
    project::{
        alert::AlertStatus,
        head::VersionNumber,
        report::{JsonReportQuery, JsonReportQueryParams, ReportAlerts},
    },
};
use bencher_rbac::project::Permission;
#[cfg(feature = "plus")]
use bencher_schema::model::project::{artifact, testbed::RunTestbed};
use bencher_schema::{
    actor_conn, auth_conn,
    context::ApiContext,
    error::{
        ErrorCode, api_error, resource_conflict_err, resource_not_found_err, resource_write_err,
        touched, with_auth_hint, with_token_hint,
    },
    model::{
        project::{
            QueryProject,
            branch::{head::HeadId, version::VersionId},
            report::{
                DeleteResultsError, NewRunReport, QueryReport, ReportId, ReportMode, ReportOrigin,
                SharedReads, delete_report_benchmarks,
            },
        },
        user::{
            actor::{ApiActor, PubCiBearerToken, PubProjectBearerToken},
            auth::{AuthUser, BearerToken},
        },
    },
    schema, write_conn, write_transaction,
};
use diesel::{
    BelongingToDsl as _, BoolExpressionMethods as _, ExpressionMethods as _, JoinOnDsl as _,
    OptionalExtension as _, QueryDsl as _, RunQueryDsl as _, SelectableHelper as _, sqlite::Sqlite,
};
use dropshot::{HttpError, Path, Query, RequestContext, endpoint};
use futures::{StreamExt as _, stream::FuturesOrdered};
use schemars::JsonSchema;
use serde::Deserialize;
use slog::Logger;

use crate::macros::{filter_branch_name_id, filter_testbed_name_id};

#[derive(Deserialize, JsonSchema)]
pub struct ProjReportsParams {
    /// The slug or UUID for a project.
    pub project: ProjectResourceId,
}

pub type ProjReportsPagination = JsonPagination<ProjReportsSort>;

/// The most metrics of the reports that one page expands, as [`QueryReport::expanded_len`] counts
/// them.
const MAX_EXPANDED_METRICS: i64 = 1 << 16;

#[derive(Debug, Clone, Copy, Default, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ProjReportsSort {
    /// Sort by date time.
    #[default]
    DateTime,
}

#[endpoint {
    method = OPTIONS,
    path =  "/v0/projects/{project}/reports",
    tags = ["reports"]
}]
pub async fn proj_reports_options(
    _rqctx: RequestContext<ApiContext>,
    _path_params: Path<ProjReportsParams>,
    _pagination_params: Query<ProjReportsPagination>,
    _query_params: Query<JsonReportQueryParams>,
) -> Result<CorsResponse, HttpError> {
    Ok(Endpoint::cors(&[Get.into(), Post.into()]))
}

/// List reports for a project
///
/// List all reports for a project.
/// If the project is public, then the user does not need to be authenticated.
/// If the project is private, then the user must be authenticated and have `view` permissions for the project,
/// or provide a valid project key for the project.
/// By default, the reports are sorted by date time in reverse chronological order.
/// By default, the results and alerts for each report are omitted and only their counts are included.
/// Set the `expand` query param to `true` to include the full results and alerts.
/// An expanded page holds at most 65,536 metrics.
/// A metric counts once for each threshold that checked it, or once when none did,
/// and each time once more for each 512 bytes of its benchmark's name, its parameters, and the threshold's parameters together.
/// The first report is always expanded, even when it holds more.
/// The results and alerts of the first later report that does not fit, and of each report after it, are omitted.
/// View such a report by its UUID to get them.
/// The HTTP response header `X-Total-Count` contains the total number of reports.
#[endpoint {
    method = GET,
    path =  "/v0/projects/{project}/reports",
    tags = ["reports"]
}]
pub async fn proj_reports_get(
    rqctx: RequestContext<ApiContext>,
    path_params: Path<ProjReportsParams>,
    pagination_params: Query<ProjReportsPagination>,
    query_params: Query<JsonReportQueryParams>,
) -> Result<ResponseOk<JsonReports>, HttpError> {
    // Second round of marshaling
    let json_report_query = query_params
        .into_inner()
        .try_into()
        .map_err(|e| api_error(ErrorCode::InvalidQuery, e))?;

    let api_actor = ApiActor::new(&rqctx).await?;
    let (json, total_count) = get_ls_inner(
        &rqctx.log,
        rqctx.context(),
        path_params.into_inner(),
        pagination_params.into_inner(),
        json_report_query,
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

pub async fn get_ls_inner(
    log: &Logger,
    context: &ApiContext,
    path_params: ProjReportsParams,
    pagination_params: ProjReportsPagination,
    query_params: JsonReportQuery,
    api_actor: &ApiActor,
) -> Result<(JsonReports, TotalCount), HttpError> {
    let query_project = QueryProject::is_allowed_actor_pub(
        actor_conn!(context, api_actor),
        &context.rbac,
        #[cfg(feature = "plus")]
        &context.rate_limiting,
        &path_params.project,
        api_actor,
    )?;

    let reports = page_query(&query_project, &pagination_params, &query_params)
        .load(actor_conn!(context, api_actor))
        .map_err(resource_not_found_err!(
            Report,
            (&query_project, &pagination_params, &query_params)
        ))?;

    let json_reports = page_json(
        log,
        context,
        &query_project,
        reports,
        query_params.expand.unwrap_or_default(),
        api_actor,
    )
    .await?;

    let total_count = get_ls_query(&query_project, &pagination_params, &query_params)
        .count()
        .get_result::<i64>(actor_conn!(context, api_actor))
        .map_err(resource_not_found_err!(
            Report,
            (&query_project, &pagination_params, &query_params)
        ))?
        .try_into()?;

    Ok((json_reports.into(), total_count))
}

/// The reports of a page, collapsed, or with `expand` as many of them whole as fit in 1 page.
async fn page_json(
    log: &Logger,
    context: &ApiContext,
    query_project: &QueryProject,
    reports: Vec<QueryReport>,
    expand: bool,
    api_actor: &ApiActor,
) -> Result<Vec<JsonReport>, HttpError> {
    let expanded = if expand {
        QueryReport::expanded_len(
            actor_conn!(context, api_actor),
            &reports,
            MAX_EXPANDED_METRICS,
        )
        .map_err(resource_not_found_err!(Report, query_project))?
    } else {
        0
    };
    let modes =
        iter::repeat_n(ReportMode::Expanded, expanded).chain(iter::repeat(ReportMode::Collapsed));
    let shared = &actor_conn!(context, api_actor, |conn| {
        let github = context.github_linking(conn)?;
        SharedReads::new(
            conn,
            github,
            query_project.id,
            #[cfg(feature = "plus")]
            reports.get(..expanded).unwrap_or_default(),
        )?
    });
    // Drop connection lock before iterating
    let json_reports = reports
        .into_iter()
        .zip(modes)
        .map(|(report, mode)| async move {
            report.into_json_with(log, actor_conn!(context, api_actor), mode, shared)
        })
        .collect::<FuturesOrdered<_>>()
        .collect::<Vec<_>>()
        .await
        .into_iter()
        .filter_map(|report| match report {
            Ok(report) => Some(report),
            Err(err) => {
                debug_assert!(false, "{err}");
                #[cfg(feature = "sentry")]
                sentry::capture_error(&err);
                None
            },
        })
        .collect();
    Ok(json_reports)
}

/// Sort reports by date time, and those of the same times by their ID, so that they have 1 order
/// over all pages.
macro_rules! order_reports {
    ($query:expr, $pagination_params:expr) => {
        match $pagination_params.order() {
            ProjReportsSort::DateTime => match $pagination_params.direction {
                Some(JsonDirection::Asc) => $query.order((
                    schema::report::start_time.asc(),
                    schema::report::end_time.asc(),
                    schema::report::created.asc(),
                    schema::report::id.asc(),
                )),
                Some(JsonDirection::Desc) | None => $query.order((
                    schema::report::start_time.desc(),
                    schema::report::end_time.desc(),
                    schema::report::created.desc(),
                    schema::report::id.asc(),
                )),
            },
        }
    };
}

/// The reports of a page. The index that the list is read from holds no more of a report than says
/// where it is in the list, so only those of the page are read whole.
fn page_query<'q>(
    query_project: &'q QueryProject,
    pagination_params: &ProjReportsPagination,
    query_params: &'q JsonReportQuery,
) -> schema::report::BoxedQuery<'q, Sqlite> {
    let page = get_ls_query(query_project, pagination_params, query_params)
        .select(schema::report::id)
        .offset(pagination_params.offset())
        .limit(pagination_params.limit());
    let reports = schema::report::table
        .filter(schema::report::id.eq_any(page))
        .into_boxed();
    order_reports!(reports, pagination_params)
}

fn get_ls_query<'q>(
    query_project: &'q QueryProject,
    pagination_params: &ProjReportsPagination,
    query_params: &'q JsonReportQuery,
) -> BoxedQuery<'q> {
    let mut query =
        QueryReport::belonging_to(query_project)
            .inner_join(schema::head::table.inner_join(
                schema::branch::table.on(schema::head::branch_id.eq(schema::branch::id)),
            ))
            .inner_join(schema::testbed::table)
            .into_boxed();

    if let Some(branch) = query_params.branch.as_ref() {
        filter_branch_name_id!(query, branch, query_project.id);
    }
    if let Some(testbed) = query_params.testbed.as_ref() {
        filter_testbed_name_id!(query, testbed, query_project.id);
    }
    if let Some(adapter) = query_params.adapter {
        query = query.filter(schema::report::adapter.eq_any(adapter.listed_from()));
    }

    if let Some(start_time) = query_params.start_time {
        query = query.filter(schema::report::start_time.ge(start_time));
    }
    if let Some(end_time) = query_params.end_time {
        // By itself, an end would have SQLite read all reports before it by their end, and sort them.
        query = query.filter((schema::report::end_time + 0).le(end_time));
    }

    if let Some(alerts) = query_params.alerts {
        // Drawn from the project's active alerts, which are few, rather than probing every report.
        let alerting = schema::alert::table
            .inner_join(
                schema::boundary::table.on(schema::boundary::id.eq(schema::alert::boundary_id)),
            )
            .inner_join(
                schema::metric::table.on(schema::metric::id.eq(schema::boundary::metric_id)),
            )
            .inner_join(
                schema::report_benchmark::table
                    .on(schema::report_benchmark::id.eq(schema::metric::report_benchmark_id)),
            )
            .filter(schema::alert::project_id.eq(query_project.id))
            .filter(schema::alert::status.eq(AlertStatus::Active))
            .select(schema::report_benchmark::report_id);
        query = match alerts {
            ReportAlerts::Active => query.filter(schema::report::id.eq_any(alerting)),
        };
    }

    if let Some(true) = query_params.archived {
        query = query.filter(
            schema::branch::archived
                .is_not_null()
                .or(schema::testbed::archived.is_not_null()),
        );
    } else {
        query = query.filter(
            schema::branch::archived
                .is_null()
                .and(schema::testbed::archived.is_null()),
        );
    }

    order_reports!(query, pagination_params).select(QueryReport::as_select())
}

// TODO refactor out internal types
type BoxedQuery<'q> = diesel::internal::table_macro::BoxedSelectStatement<
    'q,
    diesel::helper_types::AsSelect<QueryReport, Sqlite>,
    diesel::internal::table_macro::FromClause<
        diesel::helper_types::InnerJoinQuerySource<
            diesel::helper_types::InnerJoinQuerySource<
                schema::report::table,
                diesel::internal::table_macro::SelectStatement<
                    diesel::internal::table_macro::FromClause<
                        diesel::helper_types::InnerJoinQuerySource<
                            schema::head::table,
                            schema::branch::table,
                            diesel::dsl::Eq<
                                schema::head::columns::branch_id,
                                schema::branch::columns::id,
                            >,
                        >,
                    >,
                >,
            >,
            schema::testbed::table,
        >,
    >,
    Sqlite,
>;

/// Create a report
///
/// Create a report for a project.
/// The user must have `create` permissions for the project,
/// or provide a valid project key for the project.
/// If using the Bencher CLI, it is recommended to use the `bencher run` subcommand
/// instead of trying to create a report manually.
#[endpoint {
    method = POST,
    path =  "/v0/projects/{project}/reports",
    tags = ["reports"]
}]
// For simplicity, this query makes the assumption that all posts are perfectly
// chronological. That is, a report will never be posted for X after Y has
// already been submitted when X really happened before Y. For implementing git
// bisect more complex logic will be required.
pub async fn proj_report_post(
    rqctx: RequestContext<ApiContext>,
    bearer_token: PubProjectBearerToken,
    path_params: Path<ProjReportsParams>,
    body: TypedBody<JsonNewReport>,
) -> Result<ResponseCreated<JsonReport>, HttpError> {
    let body = body.read(&rqctx).await?;
    let api_actor = ApiActor::from_token(
        &rqctx.log,
        rqctx.context(),
        #[cfg(feature = "plus")]
        rqctx.request.headers(),
        bearer_token,
    )
    .await?;
    let json = post_inner(
        &rqctx.log,
        rqctx.context(),
        path_params.into_inner(),
        body.into_inner(),
        api_actor,
    )
    .await
    .map_err(with_auth_hint)?;
    Ok(Post::auth_response_created(json))
}

pub async fn post_inner(
    log: &Logger,
    context: &ApiContext,
    path_params: ProjReportsParams,
    json_report: JsonNewReport,
    api_actor: ApiActor,
) -> Result<JsonReport, HttpError> {
    // Verify that the user is allowed
    let query_project = QueryProject::is_allowed_actor_auth(
        auth_conn!(context),
        &context.rbac,
        #[cfg(feature = "plus")]
        &context.rate_limiting,
        &path_params.project,
        &api_actor,
        Permission::Create,
    )?;

    let new_run_report = NewRunReport {
        report: json_report,
        idempotency_key: None,
        origin: ReportOrigin::default(),
        #[cfg(feature = "plus")]
        is_claimed: true,
        #[cfg(feature = "plus")]
        testbed: RunTestbed::Explicit,
        #[cfg(feature = "plus")]
        spec_reset: false,
        #[cfg(feature = "plus")]
        job: None,
    };

    QueryReport::create(log, context, &query_project, new_run_report, &api_actor)
        .await
        .map_err(Into::into)
}

#[derive(Deserialize, JsonSchema)]
pub struct ProjReportParams {
    /// The slug or UUID for a project.
    pub project: ProjectResourceId,
    /// The UUID for a report.
    pub report: ReportUuid,
}

#[endpoint {
    method = OPTIONS,
    path =  "/v0/projects/{project}/reports/{report}",
    tags = ["reports"]
}]
pub async fn proj_report_options(
    _rqctx: RequestContext<ApiContext>,
    _path_params: Path<ProjReportParams>,
) -> Result<CorsResponse, HttpError> {
    Ok(Endpoint::cors(&[Get.into(), Delete.into()]))
}

/// View a report
///
/// View a report for a project.
/// If the project is public, then the user does not need to be authenticated.
/// If the project is private, then the user must be authenticated and have `view` permissions for the project,
/// or provide a valid project key for the project.
#[endpoint {
    method = GET,
    path =  "/v0/projects/{project}/reports/{report}",
    tags = ["reports"]
}]
pub async fn proj_report_get(
    rqctx: RequestContext<ApiContext>,
    bearer_token: PubCiBearerToken,
    path_params: Path<ProjReportParams>,
) -> Result<ResponseOk<JsonReport>, HttpError> {
    let api_actor = ApiActor::from_ci_token(
        &rqctx.log,
        rqctx.context(),
        #[cfg(feature = "plus")]
        rqctx.request.headers(),
        bearer_token,
    )
    .await?;
    let json = get_one_inner(
        &rqctx.log,
        rqctx.context(),
        path_params.into_inner(),
        &api_actor,
    )
    .await
    .map_err(with_auth_hint)?;
    Ok(Get::response_ok(json, api_actor.is_auth()))
}

pub async fn get_one_inner(
    log: &Logger,
    context: &ApiContext,
    path_params: ProjReportParams,
    api_actor: &ApiActor,
) -> Result<JsonReport, HttpError> {
    let query_project = QueryProject::is_allowed_actor_pub(
        actor_conn!(context, api_actor),
        &context.rbac,
        #[cfg(feature = "plus")]
        &context.rate_limiting,
        &path_params.project,
        api_actor,
    )?;

    actor_conn!(context, api_actor, |conn| {
        let query_report = QueryReport::belonging_to(&query_project)
            .filter(schema::report::uuid.eq(path_params.report.to_string()))
            .first::<QueryReport>(conn)
            .map_err(resource_not_found_err!(
                Report,
                (&query_project, path_params.report)
            ))?;
        let github = context.github_linking(conn)?;
        query_report.into_json(log, conn, ReportMode::Full, github)
    })
}

/// Delete a report
///
/// Delete a report for a project.
/// The user must have `delete` permissions for the project.
/// If there are no more reports for a branch version, then that version will be deleted.
/// All later branch versions will have their version numbers decremented.
#[endpoint {
    method = DELETE,
    path =  "/v0/projects/{project}/reports/{report}",
    tags = ["reports"]
}]
pub async fn proj_report_delete(
    rqctx: RequestContext<ApiContext>,
    bearer_token: BearerToken,
    path_params: Path<ProjReportParams>,
) -> Result<ResponseDeleted, HttpError> {
    let auth_user = AuthUser::from_token(rqctx.context(), bearer_token).await?;
    delete_inner(
        #[cfg(feature = "plus")]
        &rqctx.log,
        rqctx.context(),
        path_params.into_inner(),
        &auth_user,
    )
    .await
    .map_err(with_token_hint)?;
    Ok(Delete::auth_response_deleted())
}

async fn delete_inner(
    #[cfg(feature = "plus")] log: &Logger,
    context: &ApiContext,
    path_params: ProjReportParams,
    auth_user: &AuthUser,
) -> Result<(), HttpError> {
    // Verify that the user is allowed
    let query_project = QueryProject::is_allowed(
        auth_conn!(context),
        &context.rbac,
        &path_params.project,
        auth_user,
        Permission::Delete,
    )?;

    let (report_id, version_id) = QueryReport::belonging_to(&query_project)
        .filter(schema::report::uuid.eq(path_params.report.to_string()))
        .select((schema::report::id, schema::report::version_id))
        .first::<(ReportId, VersionId)>(auth_conn!(context))
        .map_err(resource_not_found_err!(
            Report,
            (&query_project, path_params.report)
        ))?;
    delete_report_results(context, &query_project, report_id).await?;

    // The bytes the report's artifacts hold go once its rows are gone and no other row holds them.
    #[cfg(feature = "plus")]
    let released = artifact::report_holds(auth_conn!(context), report_id)
        .map_err(resource_not_found_err!(Report, (&query_project, report_id)))?;
    diesel::delete(schema::report::table.filter(schema::report::id.eq(report_id)))
        .execute(write_conn!(context))
        .and_then(touched)
        .map_err(resource_write_err!(Report, report_id))?;
    #[cfg(feature = "plus")]
    artifact::release(log, context, &released).await;

    #[cfg(feature = "otel")]
    bencher_otel::ApiMeter::increment(bencher_otel::ApiCounter::ReportDelete);

    // Several reports can share a version via a git hash, so the version and its
    // renumbering only go once no report uses it.
    write_transaction!(context, |conn| {
        let remaining = schema::report::table
            .filter(schema::report::version_id.eq(version_id))
            .count()
            .get_result::<i64>(conn)?;
        if remaining != 0 {
            return Ok(());
        }
        let Some(number) = schema::version::table
            .filter(schema::version::id.eq(version_id))
            .select(schema::version::number)
            .first::<VersionNumber>(conn)
            .optional()?
        else {
            return Ok(());
        };
        let heads = schema::head_version::table
            .filter(schema::head_version::version_id.eq(version_id))
            .select(schema::head_version::head_id)
            .load::<HeadId>(conn)?;
        let head_versions = schema::head_version::table
            .filter(schema::head_version::head_id.eq_any(heads))
            .select(schema::head_version::version_id);
        diesel::update(
            schema::version::table
                .filter(schema::version::id.eq_any(head_versions))
                .filter(schema::version::number.gt(number)),
        )
        .set(schema::version::number.eq(schema::version::number - 1))
        .execute(conn)?;
        diesel::delete(schema::version::table.filter(schema::version::id.eq(version_id)))
            .execute(conn)
            .map(|_| ())
    })
    .map_err(resource_conflict_err!(
        Version,
        (&query_project, report_id, version_id)
    ))
}

/// Delete a report's results in bounded chunks, each in its own write
/// statement, so a large report does not hold the single writer connection
/// for its entire cascade (`report_benchmark` -> metric -> boundary -> alert).
/// Other writers interleave between chunks. Any rows that land between the
/// final chunk and the report row delete are cleaned up by the report's own
/// cascade.
///
/// The deletion is deliberately not atomic: if the server fails mid-loop, the
/// report remains visible with a partial set of results (and a stale
/// `metric_count_by_report` rollup) until the delete is retried. This is
/// acceptable because reports are immutable after creation, the delete is
/// idempotent, and the report was already condemned by the caller.
async fn delete_report_results(
    context: &ApiContext,
    query_project: &QueryProject,
    report_id: ReportId,
) -> Result<(), HttpError> {
    delete_report_benchmarks(context, report_id)
        .await
        .map_err(|e| match e {
            DeleteResultsError::Connection(e) => e,
            DeleteResultsError::Read(e) => {
                resource_not_found_err!(Report, (query_project, report_id))(e)
            },
            DeleteResultsError::Delete(e) => resource_conflict_err!(Report, report_id)(e),
        })
}
