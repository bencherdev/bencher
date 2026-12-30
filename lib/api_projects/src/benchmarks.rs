use bencher_endpoint::{
    CorsResponse, Delete, Endpoint, Get, Patch, Post, ResponseCreated, ResponseDeleted, ResponseOk,
    TotalCount, TypedBody,
};
use bencher_json::{
    BenchmarkName, BenchmarkResourceId, JsonBenchmark, JsonBenchmarks, JsonDirection,
    JsonPagination, ProjectResourceId, Search,
    project::benchmark::{JsonNewBenchmark, JsonUpdateBenchmark},
};
use bencher_rbac::project::Permission;
use bencher_schema::{
    actor_conn, auth_conn,
    context::ApiContext,
    error::{
        ErrorCode, api_error, resource_not_found_err, resource_write_err, touched, with_auth_hint,
        with_token_hint,
    },
    macros::search::holds,
    model::{
        project::{
            QueryProject,
            benchmark::{QueryBenchmark, UpdateBenchmark},
        },
        user::{
            actor::{ApiActor, PubProjectBearerToken},
            auth::{AuthUser, BearerToken},
        },
    },
    schema, write_conn,
};
use diesel::{
    BelongingToDsl as _, BoolExpressionMethods as _, ExpressionMethods as _, QueryDsl as _,
    RunQueryDsl as _,
};
use dropshot::{HttpError, Path, Query, RequestContext, endpoint};
use schemars::JsonSchema;
use serde::Deserialize;

#[derive(Deserialize, JsonSchema)]
pub struct ProjBenchmarksParams {
    /// The slug or UUID for a project.
    pub project: ProjectResourceId,
}

pub type ProjBenchmarksPagination = JsonPagination<ProjBenchmarksSort>;

#[derive(Debug, Clone, Copy, Default, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ProjBenchmarksSort {
    /// Sort by benchmark name.
    #[default]
    Name,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ProjBenchmarksQuery {
    /// Filter by benchmark name, exact match.
    pub name: Option<BenchmarkName>,
    /// Search by benchmark name, slug, or UUID.
    pub search: Option<Search>,
    /// If set to `true`, only returns archived benchmarks.
    /// If not set or set to `false`, only returns non-archived benchmarks.
    pub archived: Option<bool>,
}

#[endpoint {
    method = OPTIONS,
    path =  "/v0/projects/{project}/benchmarks",
    tags = ["benchmarks"]
}]
pub async fn proj_benchmarks_options(
    _rqctx: RequestContext<ApiContext>,
    _path_params: Path<ProjBenchmarksParams>,
    _pagination_params: Query<ProjBenchmarksPagination>,
    _query_params: Query<ProjBenchmarksQuery>,
) -> Result<CorsResponse, HttpError> {
    Ok(Endpoint::cors(&[Get.into(), Post.into()]))
}

/// List benchmarks for a project
///
/// List all benchmarks for a project.
/// If the project is public, then the user does not need to be authenticated.
/// If the project is private, then the user must be authenticated and have `view` permissions for the project,
/// or provide a valid project key for the project.
/// By default, the benchmarks are sorted in alphabetical order by name.
/// The HTTP response header `X-Total-Count` contains the total number of benchmarks.
#[endpoint {
    method = GET,
    path =  "/v0/projects/{project}/benchmarks",
    tags = ["benchmarks"]
}]
pub async fn proj_benchmarks_get(
    rqctx: RequestContext<ApiContext>,
    path_params: Path<ProjBenchmarksParams>,
    pagination_params: Query<ProjBenchmarksPagination>,
    query_params: Query<ProjBenchmarksQuery>,
) -> Result<ResponseOk<JsonBenchmarks>, HttpError> {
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
    path_params: ProjBenchmarksParams,
    pagination_params: ProjBenchmarksPagination,
    query_params: ProjBenchmarksQuery,
) -> Result<(JsonBenchmarks, TotalCount), HttpError> {
    let query_project = QueryProject::is_allowed_actor_pub(
        actor_conn!(context, api_actor),
        &context.rbac,
        #[cfg(feature = "plus")]
        &context.rate_limiting,
        &path_params.project,
        api_actor,
    )?;

    let benchmarks = get_ls_query(&query_project, &pagination_params, &query_params)
        .offset(pagination_params.offset())
        .limit(pagination_params.limit())
        .load::<QueryBenchmark>(actor_conn!(context, api_actor))
        .map_err(resource_not_found_err!(
            Benchmark,
            (&query_project, &pagination_params, &query_params)
        ))?;

    // Drop connection lock before iterating
    let json_benchmarks = benchmarks
        .into_iter()
        .map(|benchmark| benchmark.into_json_for_project(&query_project))
        .collect();

    let total_count = get_ls_query(&query_project, &pagination_params, &query_params)
        .count()
        .get_result::<i64>(actor_conn!(context, api_actor))
        .map_err(resource_not_found_err!(
            Plot,
            (&query_project, &pagination_params, &query_params)
        ))?
        .try_into()?;

    Ok((json_benchmarks, total_count))
}

fn get_ls_query<'q>(
    query_project: &'q QueryProject,
    pagination_params: &ProjBenchmarksPagination,
    query_params: &'q ProjBenchmarksQuery,
) -> schema::benchmark::BoxedQuery<'q, diesel::sqlite::Sqlite> {
    let mut query = QueryBenchmark::belonging_to(&query_project).into_boxed();

    if let Some(name) = query_params.name.as_ref() {
        query = query.filter(schema::benchmark::name.eq(name));
    }
    if let Some(search) = query_params.search.as_ref() {
        query = query.filter(
            holds(schema::benchmark::name, search)
                .or(holds(schema::benchmark::slug, search))
                .or(holds(schema::benchmark::uuid, search)),
        );
    }

    if let Some(true) = query_params.archived {
        query = query.filter(schema::benchmark::archived.is_not_null());
    } else {
        query = query.filter(schema::benchmark::archived.is_null());
    }

    match pagination_params.order() {
        ProjBenchmarksSort::Name => match pagination_params.direction {
            Some(JsonDirection::Asc) | None => query.order(schema::benchmark::name.asc()),
            Some(JsonDirection::Desc) => query.order(schema::benchmark::name.desc()),
        },
    }
}

/// Create a benchmark
///
/// Create a benchmark for a project.
/// The user must have `create` permissions for the project,
/// or provide a valid project key for the project.
#[endpoint {
    method = POST,
    path =  "/v0/projects/{project}/benchmarks",
    tags = ["benchmarks"]
}]
pub async fn proj_benchmark_post(
    rqctx: RequestContext<ApiContext>,
    bearer_token: PubProjectBearerToken,
    path_params: Path<ProjBenchmarksParams>,
    body: TypedBody<JsonNewBenchmark>,
) -> Result<ResponseCreated<JsonBenchmark>, HttpError> {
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
        rqctx.context(),
        path_params.into_inner(),
        body.into_inner(),
        &api_actor,
    )
    .await
    .map_err(with_auth_hint)?;
    Ok(Post::auth_response_created(json))
}

pub async fn post_inner(
    context: &ApiContext,
    path_params: ProjBenchmarksParams,
    json_benchmark: JsonNewBenchmark,
    api_actor: &ApiActor,
) -> Result<JsonBenchmark, HttpError> {
    // Verify that the user is allowed
    let query_project = QueryProject::is_allowed_actor_auth(
        auth_conn!(context),
        &context.rbac,
        #[cfg(feature = "plus")]
        &context.rate_limiting,
        &path_params.project,
        api_actor,
        Permission::Create,
    )?;

    QueryBenchmark::create(context, query_project.id, json_benchmark)
        .await
        .map(|benchmark| benchmark.into_json_for_project(&query_project))
}

#[derive(Deserialize, JsonSchema)]
pub struct ProjBenchmarkParams {
    /// The slug or UUID for a project.
    pub project: ProjectResourceId,
    /// The slug or UUID for a benchmark.
    pub benchmark: BenchmarkResourceId,
}

#[endpoint {
    method = OPTIONS,
    path =  "/v0/projects/{project}/benchmarks/{benchmark}",
    tags = ["benchmarks"]
}]
pub async fn proj_benchmark_options(
    _rqctx: RequestContext<ApiContext>,
    _path_params: Path<ProjBenchmarkParams>,
) -> Result<CorsResponse, HttpError> {
    Ok(Endpoint::cors(&[Get.into(), Patch.into(), Delete.into()]))
}

/// View a benchmark
///
/// View a benchmark for a project.
/// If the project is public, then the user does not need to be authenticated.
/// If the project is private, then the user must be authenticated and have `view` permissions for the project,
/// or provide a valid project key for the project.
#[endpoint {
    method = GET,
    path =  "/v0/projects/{project}/benchmarks/{benchmark}",
    tags = ["benchmarks"]
}]
pub async fn proj_benchmark_get(
    rqctx: RequestContext<ApiContext>,
    bearer_token: PubProjectBearerToken,
    path_params: Path<ProjBenchmarkParams>,
) -> Result<ResponseOk<JsonBenchmark>, HttpError> {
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
    path_params: ProjBenchmarkParams,
    api_actor: &ApiActor,
) -> Result<JsonBenchmark, HttpError> {
    actor_conn!(context, api_actor, |conn| {
        let query_project = QueryProject::is_allowed_actor_pub(
            conn,
            &context.rbac,
            #[cfg(feature = "plus")]
            &context.rate_limiting,
            &path_params.project,
            api_actor,
        )?;

        QueryBenchmark::belonging_to(&query_project)
            .filter(QueryBenchmark::eq_resource_id(&path_params.benchmark))
            .first::<QueryBenchmark>(conn)
            .map(|benchmark| benchmark.into_json_for_project(&query_project))
            .map_err(resource_not_found_err!(
                Benchmark,
                (&query_project, path_params.benchmark)
            ))
    })
}

/// Update a benchmark
///
/// Update a benchmark for a project.
/// The user must have `edit` permissions for the project,
/// or provide a valid project key for the project (no rename).
#[endpoint {
    method = PATCH,
    path =  "/v0/projects/{project}/benchmarks/{benchmark}",
    tags = ["benchmarks"]
}]
pub async fn proj_benchmark_patch(
    rqctx: RequestContext<ApiContext>,
    bearer_token: PubProjectBearerToken,
    path_params: Path<ProjBenchmarkParams>,
    body: TypedBody<JsonUpdateBenchmark>,
) -> Result<ResponseOk<JsonBenchmark>, HttpError> {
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
    path_params: ProjBenchmarkParams,
    json_benchmark: JsonUpdateBenchmark,
) -> Result<JsonBenchmark, HttpError> {
    if matches!(api_actor, ApiActor::ProjectKey(_)) && json_benchmark.is_rename() {
        return Err(api_error(
            ErrorCode::ProjectKeyNotAllowed,
            "Project keys cannot rename benchmarks",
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
    let query_benchmark = QueryBenchmark::from_resource_id(
        auth_conn!(context),
        query_project.id,
        &path_params.benchmark,
    )?;
    let update_benchmark = UpdateBenchmark::from(json_benchmark.clone());
    diesel::update(schema::benchmark::table.filter(schema::benchmark::id.eq(query_benchmark.id)))
        .set(&update_benchmark)
        .execute(write_conn!(context))
        .and_then(touched)
        .map_err(resource_write_err!(
            Benchmark,
            (&query_benchmark, &json_benchmark)
        ))?;

    QueryBenchmark::get(auth_conn!(context), query_benchmark.id)
        .map(|benchmark| benchmark.into_json_for_project(&query_project))
        .map_err(resource_not_found_err!(Benchmark, query_benchmark))
}

/// Delete a benchmark
///
/// Delete a benchmark for a project.
/// The user must have `delete` permissions for the project.
/// All reports that use this benchmark must be deleted first!
#[endpoint {
    method = DELETE,
    path =  "/v0/projects/{project}/benchmarks/{benchmark}",
    tags = ["benchmarks"]
}]
pub async fn proj_benchmark_delete(
    rqctx: RequestContext<ApiContext>,
    bearer_token: BearerToken,
    path_params: Path<ProjBenchmarkParams>,
) -> Result<ResponseDeleted, HttpError> {
    let auth_user = AuthUser::from_token(rqctx.context(), bearer_token).await?;
    delete_inner(rqctx.context(), path_params.into_inner(), &auth_user)
        .await
        .map_err(with_token_hint)?;
    Ok(Delete::auth_response_deleted())
}

async fn delete_inner(
    context: &ApiContext,
    path_params: ProjBenchmarkParams,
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

    let query_benchmark = QueryBenchmark::from_resource_id(
        auth_conn!(context),
        query_project.id,
        &path_params.benchmark,
    )?;
    diesel::delete(schema::benchmark::table.filter(schema::benchmark::id.eq(query_benchmark.id)))
        .execute(write_conn!(context))
        .and_then(touched)
        .map_err(resource_write_err!(Benchmark, query_benchmark))?;

    Ok(())
}
