use bencher_endpoint::{CorsResponse, Endpoint, Get, Patch, ResponseOk, TotalCount, TypedBody};
use bencher_json::{
    AlertUuid, JsonAlert, JsonAlerts, JsonDirection, JsonPagination, ProjectResourceId,
    project::alert::{AlertStatus, JsonUpdateAlert},
};
use bencher_rbac::project::Permission;
use bencher_schema::{
    actor_conn, auth_conn,
    context::{ApiContext, DbConnection},
    error::{
        ErrorCode, api_error, resource_not_found_err, resource_write_err, touched, with_auth_hint,
    },
    model::{
        project::{
            QueryProject,
            branch::BranchId,
            testbed::TestbedId,
            threshold::alert::{QueryAlert, UpdateAlert, archived_filter},
        },
        user::actor::{ApiActor, PubProjectBearerToken},
    },
    schema, write_conn,
};
use diesel::{ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _, SelectableHelper as _};
use dropshot::{HttpError, Path, Query, RequestContext, endpoint};
use futures::stream::{FuturesOrdered, StreamExt as _};
use schemars::JsonSchema;
use serde::Deserialize;

#[derive(Deserialize, JsonSchema)]
pub struct ProjAlertsParams {
    /// The slug or UUID for a project.
    pub project: ProjectResourceId,
}

pub type ProjAlertsPagination = JsonPagination<ProjAlertsSort>;

#[derive(Debug, Clone, Copy, Default, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ProjAlertsSort {
    /// Sort by alert creation date time.
    Created,
    /// Sort by alert modified date time.
    #[default]
    Modified,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ProjAlertsQuery {
    /// Filter alerts by their status.
    /// If not set, returns all alerts.
    pub status: Option<AlertStatus>,
    /// If set to `true`, only returns archived alerts.
    /// If not set or set to `false`, only returns alerts with non-archived branches, testbeds, or measures.
    pub archived: Option<bool>,
}

#[endpoint {
    method = OPTIONS,
    path =  "/v0/projects/{project}/alerts",
    tags = ["alerts"]
}]
pub async fn proj_alerts_options(
    _rqctx: RequestContext<ApiContext>,
    _path_params: Path<ProjAlertsParams>,
    _pagination_params: Query<ProjAlertsPagination>,
    _query_params: Query<ProjAlertsQuery>,
) -> Result<CorsResponse, HttpError> {
    Ok(Endpoint::cors(&[Get.into()]))
}

/// List alerts for a project
///
/// List all alerts for a project.
/// If the project is public, then the user does not need to be authenticated.
/// If the project is private, then the user must be authenticated and have `view` permissions for the project,
/// or provide a valid project key for the project.
/// By default, the alerts are sorted by status (active then dismissed) and modification date time in reverse chronological order.
/// The HTTP response header `X-Total-Count` contains the total number of alerts.
#[endpoint {
    method = GET,
    path =  "/v0/projects/{project}/alerts",
    tags = ["alerts"]
}]
pub async fn proj_alerts_get(
    rqctx: RequestContext<ApiContext>,
    path_params: Path<ProjAlertsParams>,
    pagination_params: Query<ProjAlertsPagination>,
    query_params: Query<ProjAlertsQuery>,
) -> Result<ResponseOk<JsonAlerts>, HttpError> {
    let api_actor = ApiActor::new(&rqctx).await?;
    let (json, total_count) = get_ls_inner(
        rqctx.context(),
        &api_actor,
        path_params.into_inner(),
        pagination_params.into_inner(),
        query_params.into_inner(),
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
    context: &ApiContext,
    api_actor: &ApiActor,
    path_params: ProjAlertsParams,
    pagination_params: ProjAlertsPagination,
    query_params: ProjAlertsQuery,
) -> Result<(JsonAlerts, TotalCount), HttpError> {
    let query_project = QueryProject::is_allowed_actor_pub(
        actor_conn!(context, api_actor),
        &context.rbac,
        #[cfg(feature = "plus")]
        &context.rate_limiting,
        &path_params.project,
        api_actor,
    )?;

    let alerts = get_ls_query(&query_project, &pagination_params, &query_params)
        .offset(pagination_params.offset())
        .limit(pagination_params.limit())
        .load(actor_conn!(context, api_actor))
        .map_err(resource_not_found_err!(
            Alert,
            (&query_project, &pagination_params, &query_params)
        ))?;

    // Drop connection lock before iterating
    let json_alerts = alerts
        .into_iter()
        .map(|alert| async {
            alert.into_json_for_project(actor_conn!(context, api_actor), &query_project)
        })
        .collect::<FuturesOrdered<_>>()
        .collect::<Vec<_>>()
        .await
        .into_iter()
        .filter_map(|alert| match alert {
            Ok(alert) => Some(alert),
            Err(err) => {
                debug_assert!(false, "{err}");
                #[cfg(feature = "sentry")]
                sentry::capture_error(&err);
                None
            },
        })
        .collect::<Vec<_>>();

    let total_count = get_ls_count(
        actor_conn!(context, api_actor),
        &query_project,
        &query_params,
    )
    .map_err(resource_not_found_err!(
        Alert,
        (&query_project, &pagination_params, &query_params)
    ))?
    .try_into()?;

    Ok((json_alerts.into(), total_count))
}

/// The active alerts the Alerts list shows by default, counted.
pub(crate) fn active_count(
    conn: &mut DbConnection,
    query_project: &QueryProject,
) -> diesel::QueryResult<i64> {
    get_ls_filter(query_project, &ACTIVE_ALERTS, None, None)
        .count()
        .get_result(conn)
}

/// Whether any of the active alerts the Alerts list shows by default is on the branch and the
/// testbed, when given, stopping at the first.
pub(crate) fn has_active(
    conn: &mut DbConnection,
    query_project: &QueryProject,
    branch_id: Option<BranchId>,
    testbed_id: Option<TestbedId>,
) -> diesel::QueryResult<bool> {
    diesel::select(diesel::dsl::exists(
        get_ls_filter(query_project, &ACTIVE_ALERTS, branch_id, testbed_id)
            .select(schema::alert::id),
    ))
    .get_result(conn)
}

const ACTIVE_ALERTS: ProjAlertsQuery = ProjAlertsQuery {
    status: Some(AlertStatus::Active),
    archived: None,
};

/// Counts what `get_ls_query` lists.
fn get_ls_count(
    conn: &mut DbConnection,
    query_project: &QueryProject,
    query_params: &ProjAlertsQuery,
) -> diesel::QueryResult<i64> {
    get_ls_filter(query_project, query_params, None, None)
        .count()
        .get_result(conn)
}

/// The alerts `get_ls_query` lists, joining only what its filters read,
/// narrowed to the alerts on the branch and the testbed, when given.
fn get_ls_filter<'q>(
    query_project: &QueryProject,
    query_params: &ProjAlertsQuery,
    branch_id: Option<BranchId>,
    testbed_id: Option<TestbedId>,
) -> FilterQuery<'q> {
    let mut query = schema::alert::table
        .inner_join(
            schema::threshold::table
                .inner_join(schema::branch::table)
                .inner_join(schema::testbed::table)
                .inner_join(schema::measure::table),
        )
        .filter(schema::alert::project_id.eq(query_project.id))
        .into_boxed();

    if let Some(status) = query_params.status {
        query = query.filter(schema::alert::status.eq(status));
    } else {
        // Holds SQLite to the status index, as the created order of `get_ls_query` does.
        query = query.filter(schema::alert::status.ge(AlertStatus::Active));
    }
    if let Some(branch_id) = branch_id {
        query = query.filter(schema::threshold::branch_id.eq(branch_id));
    }
    if let Some(testbed_id) = testbed_id {
        query = query.filter(schema::threshold::testbed_id.eq(testbed_id));
    }

    query.filter(archived_filter(query_params.archived))
}

type FilterQuery<'q> = diesel::dsl::IntoBoxed<
    'q,
    diesel::dsl::InnerJoin<
        schema::alert::table,
        diesel::dsl::InnerJoin<
            diesel::dsl::InnerJoin<
                diesel::dsl::InnerJoin<schema::threshold::table, schema::branch::table>,
                schema::testbed::table,
            >,
            schema::measure::table,
        >,
    >,
    diesel::sqlite::Sqlite,
>;

fn get_ls_query<'q>(
    query_project: &'q QueryProject,
    pagination_params: &ProjAlertsPagination,
    query_params: &'q ProjAlertsQuery,
) -> BoxedQuery<'q> {
    let mut query = schema::alert::table
        .inner_join(
            schema::boundary::table
                .inner_join(
                    schema::threshold::table
                        .inner_join(schema::branch::table)
                        .inner_join(schema::testbed::table)
                        .inner_join(schema::measure::table),
                )
                .inner_join(
                    schema::metric::table.inner_join(
                        schema::report_benchmark::table
                            .inner_join(schema::report::table)
                            .inner_join(schema::benchmark::table),
                    ),
                ),
        )
        .filter(schema::alert::project_id.eq(query_project.id))
        .into_boxed();

    if let Some(status) = query_params.status {
        query = query.filter(schema::alert::status.eq(status));
    }
    query = query.filter(archived_filter(query_params.archived));

    // Two variants of one benchmark tie on every other key, so the alert identifier
    // is what makes each order total.
    match pagination_params.order() {
        ProjAlertsSort::Created => {
            // Every status is at least active, so this range keeps every alert and holds SQLite to
            // the status index, which supplies the order's first key: it would otherwise read the
            // alerts by creation and sort them all.
            query = query.filter(schema::alert::status.ge(AlertStatus::Active));
            match pagination_params.direction {
                Some(JsonDirection::Asc) | None => query.order((
                    schema::alert::status.asc(),
                    schema::report::start_time.asc(),
                    schema::benchmark::name.asc(),
                    schema::report_benchmark::iteration.asc(),
                    schema::alert::id.asc(),
                )),
                Some(JsonDirection::Desc) => query.order((
                    schema::alert::status.asc(),
                    schema::report::start_time.desc(),
                    schema::benchmark::name.asc(),
                    schema::report_benchmark::iteration.asc(),
                    schema::alert::id.asc(),
                )),
            }
        },
        ProjAlertsSort::Modified => match pagination_params.direction {
            Some(JsonDirection::Asc) => query.order((
                schema::alert::status.asc(),
                schema::alert::modified.asc(),
                schema::benchmark::name.asc(),
                schema::report_benchmark::iteration.asc(),
                schema::alert::id.asc(),
            )),
            Some(JsonDirection::Desc) | None => query.order((
                schema::alert::status.asc(),
                schema::alert::modified.desc(),
                schema::benchmark::name.asc(),
                schema::report_benchmark::iteration.asc(),
                schema::alert::id.asc(),
            )),
        },
    }
    .select(QueryAlert::as_select())
}

// TODO refactor out internal types
type BoxedQuery<'q> = diesel::internal::table_macro::BoxedSelectStatement<
    'q,
    diesel::helper_types::AsSelect<QueryAlert, diesel::sqlite::Sqlite>,
    diesel::internal::table_macro::FromClause<
        diesel::helper_types::InnerJoinQuerySource<
            schema::alert::table,
            diesel::internal::table_macro::SelectStatement<
                diesel::internal::table_macro::FromClause<
                    diesel::helper_types::InnerJoinQuerySource<
                        diesel::helper_types::InnerJoinQuerySource<
                            schema::boundary::table,
                            diesel::internal::table_macro::SelectStatement<
                                diesel::internal::table_macro::FromClause<
                                    diesel::helper_types::InnerJoinQuerySource<
                                        diesel::helper_types::InnerJoinQuerySource<
                                            diesel::helper_types::InnerJoinQuerySource<
                                                schema::threshold::table,
                                                schema::branch::table,
                                            >,
                                            schema::testbed::table,
                                        >,
                                        schema::measure::table,
                                    >,
                                >,
                            >,
                        >,
                        diesel::internal::table_macro::SelectStatement<
                            diesel::internal::table_macro::FromClause<
                                diesel::helper_types::InnerJoinQuerySource<
                                    schema::metric::table,
                                    diesel::internal::table_macro::SelectStatement<
                                        diesel::internal::table_macro::FromClause<
                                            diesel::helper_types::InnerJoinQuerySource<
                                                diesel::helper_types::InnerJoinQuerySource<
                                                    schema::report_benchmark::table,
                                                    schema::report::table,
                                                >,
                                                schema::benchmark::table,
                                            >,
                                        >,
                                    >,
                                >,
                            >,
                        >,
                    >,
                >,
            >,
        >,
    >,
    diesel::sqlite::Sqlite,
>;

#[derive(Deserialize, JsonSchema)]
pub struct ProjAlertParams {
    /// The slug or UUID for a project.
    pub project: ProjectResourceId,
    /// The UUID for an alert.
    pub alert: AlertUuid,
}

#[endpoint {
    method = OPTIONS,
    path =  "/v0/projects/{project}/alerts/{alert}",
    tags = ["alerts"]
}]
pub async fn proj_alert_options(
    _rqctx: RequestContext<ApiContext>,
    _path_params: Path<ProjAlertParams>,
) -> Result<CorsResponse, HttpError> {
    Ok(Endpoint::cors(&[Get.into(), Patch.into()]))
}

/// View an alert
///
/// View an alert for a project.
/// If the project is public, then the user does not need to be authenticated.
/// If the project is private, then the user must be authenticated and have `view` permissions for the project,
/// or provide a valid project key for the project.
#[endpoint {
    method = GET,
    path =  "/v0/projects/{project}/alerts/{alert}",
    tags = ["alerts"]
}]
pub async fn proj_alert_get(
    rqctx: RequestContext<ApiContext>,
    bearer_token: PubProjectBearerToken,
    path_params: Path<ProjAlertParams>,
) -> Result<ResponseOk<JsonAlert>, HttpError> {
    let api_actor = ApiActor::from_token(
        &rqctx.log,
        rqctx.context(),
        #[cfg(feature = "plus")]
        rqctx.request.headers(),
        bearer_token,
    )
    .await?;
    let json = get_one_inner(rqctx.context(), path_params.into_inner(), &api_actor)
        .await
        .map_err(with_auth_hint)?;
    Ok(Get::response_ok(json, api_actor.is_auth()))
}

pub async fn get_one_inner(
    context: &ApiContext,
    path_params: ProjAlertParams,
    api_actor: &ApiActor,
) -> Result<JsonAlert, HttpError> {
    let query_project = QueryProject::is_allowed_actor_pub(
        actor_conn!(context, api_actor),
        &context.rbac,
        #[cfg(feature = "plus")]
        &context.rate_limiting,
        &path_params.project,
        api_actor,
    )?;

    actor_conn!(context, api_actor, |conn| {
        QueryAlert::from_uuid(conn, query_project.id, path_params.alert)?.into_json(conn)
    })
}

/// Update an alert
///
/// Update an alert for a project.
/// The user must have `edit` permissions for the project,
/// or provide a valid project key for the project (status only).
/// Use this endpoint to dismiss or reactivate an alert.
#[endpoint {
    method = PATCH,
    path =  "/v0/projects/{project}/alerts/{alert}",
    tags = ["alerts"]
}]
pub async fn proj_alert_patch(
    rqctx: RequestContext<ApiContext>,
    bearer_token: PubProjectBearerToken,
    path_params: Path<ProjAlertParams>,
    body: TypedBody<JsonUpdateAlert>,
) -> Result<ResponseOk<JsonAlert>, HttpError> {
    let body = body.read(&rqctx).await?;
    let api_actor = ApiActor::from_token(
        &rqctx.log,
        rqctx.context(),
        #[cfg(feature = "plus")]
        rqctx.request.headers(),
        bearer_token,
    )
    .await?;
    let json = patch_inner(
        rqctx.context(),
        &api_actor,
        path_params.into_inner(),
        body.into_inner(),
    )
    .await
    .map_err(with_auth_hint)?;
    Ok(Patch::auth_response_ok(json))
}

pub async fn patch_inner(
    context: &ApiContext,
    api_actor: &ApiActor,
    path_params: ProjAlertParams,
    json_alert: JsonUpdateAlert,
) -> Result<JsonAlert, HttpError> {
    if matches!(api_actor, ApiActor::ProjectKey(_)) && !json_alert.is_status_only() {
        return Err(api_error(
            ErrorCode::ProjectKeyNotAllowed,
            "Project keys can only update alert status",
        ));
    }
    let query_project = QueryProject::is_allowed_actor_auth(
        auth_conn!(context),
        &context.rbac,
        #[cfg(feature = "plus")]
        &context.rate_limiting,
        &path_params.project,
        api_actor,
        Permission::Edit,
    )?;
    let query_alert =
        QueryAlert::from_uuid(auth_conn!(context), query_project.id, path_params.alert)?;

    let now = context.clock.now();
    let update_alert = UpdateAlert::status_change(json_alert.status, now);
    diesel::update(schema::alert::table.filter(schema::alert::id.eq(query_alert.id)))
        .set(&update_alert)
        .execute(write_conn!(context))
        .and_then(touched)
        .map_err(resource_write_err!(Alert, (&query_alert, &json_alert)))?;

    auth_conn!(context, |conn| {
        QueryAlert::get(conn, query_alert.id)?.into_json(conn)
    })
}
