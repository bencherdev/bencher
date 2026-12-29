use bencher_endpoint::{
    CorsResponse, Delete, Endpoint, Get, Patch, Post, ResponseCreated, ResponseDeleted, ResponseOk,
    TotalCount, TypedBody,
};
use bencher_json::{
    BranchName, BranchResourceId, HeadUuid, JsonBranch, JsonBranches, JsonDirection, JsonNewBranch,
    JsonPagination, ProjectResourceId, Search, project::branch::JsonUpdateBranch,
};
use bencher_rbac::project::Permission;
use bencher_schema::{
    actor_conn, auth_conn,
    context::ApiContext,
    error::{
        BencherResource, ErrorCode, api_error, resource_not_found_err, resource_not_found_error,
        resource_write_err, touched, with_auth_hint, with_token_hint,
    },
    macros::search::holds,
    model::{
        project::{
            QueryProject,
            branch::{QueryBranch, UpdateBranch, head::QueryHead},
            report::warning::ReportWarnings,
        },
        user::{
            actor::{ApiActor, PubCiBearerToken, PubProjectBearerToken},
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
use futures::{StreamExt as _, stream::FuturesOrdered};
use schemars::JsonSchema;
use serde::Deserialize;
use slog::Logger;

#[derive(Deserialize, JsonSchema)]
pub struct ProjBranchesParams {
    /// The slug or UUID for a project.
    pub project: ProjectResourceId,
}

pub type ProjBranchesPagination = JsonPagination<ProjBranchesSort>;

#[derive(Debug, Clone, Copy, Default, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ProjBranchesSort {
    /// Sort by branch name.
    #[default]
    Name,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ProjBranchesQuery {
    /// Filter by branch name, exact match.
    pub name: Option<BranchName>,
    /// Search by branch name, slug, or UUID.
    pub search: Option<Search>,
    /// If set to `true`, only returns archived branches, if set to `true`.
    /// If not set or set to `false`, only returns non-archived branches.
    pub archived: Option<bool>,
}

#[endpoint {
    method = OPTIONS,
    path =  "/v0/projects/{project}/branches",
    tags = ["branches"]
}]
pub async fn proj_branches_options(
    _rqctx: RequestContext<ApiContext>,
    _path_params: Path<ProjBranchesParams>,
    _pagination_params: Query<ProjBranchesPagination>,
    _query_params: Query<ProjBranchesQuery>,
) -> Result<CorsResponse, HttpError> {
    Ok(Endpoint::cors(&[Get.into(), Post.into()]))
}

/// List branches for a project
///
/// List all branches for a project.
/// If the project is public, then the user does not need to be authenticated.
/// If the project is private, then the user must be authenticated and have `view` permissions for the project,
/// or provide a valid project key for the project.
/// By default, the branches are sorted in alphabetical order by name.
/// The HTTP response header `X-Total-Count` contains the total number of branches.
#[endpoint {
    method = GET,
    path =  "/v0/projects/{project}/branches",
    tags = ["branches"]
}]
pub async fn proj_branches_get(
    rqctx: RequestContext<ApiContext>,
    path_params: Path<ProjBranchesParams>,
    pagination_params: Query<ProjBranchesPagination>,
    query_params: Query<ProjBranchesQuery>,
) -> Result<ResponseOk<JsonBranches>, HttpError> {
    let api_actor = ApiActor::new_with_ci(&rqctx).await?;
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
    path_params: ProjBranchesParams,
    pagination_params: ProjBranchesPagination,
    query_params: ProjBranchesQuery,
) -> Result<(JsonBranches, TotalCount), HttpError> {
    let query_project = QueryProject::is_allowed_actor_pub(
        actor_conn!(context, api_actor),
        &context.rbac,
        #[cfg(feature = "plus")]
        &context.rate_limiting,
        &path_params.project,
        api_actor,
    )?;

    let branches = get_ls_query(&query_project, &pagination_params, &query_params)
        .offset(pagination_params.offset())
        .limit(pagination_params.limit())
        .load::<QueryBranch>(actor_conn!(context, api_actor))
        .map_err(resource_not_found_err!(
            Branch,
            (&query_project, &pagination_params, &query_params)
        ))?;

    // Drop connection lock before iterating
    let json_branches = branches
        .into_iter()
        .map(|branch| async {
            branch.into_json_for_project(actor_conn!(context, api_actor), &query_project)
        })
        .collect::<FuturesOrdered<_>>()
        .collect::<Vec<_>>()
        .await
        .into_iter()
        .filter_map(|branch| match branch {
            Ok(branch) => Some(branch),
            Err(err) => {
                debug_assert!(false, "{err}");
                #[cfg(feature = "sentry")]
                sentry::capture_error(&err);
                None
            },
        })
        .collect::<Vec<_>>();

    let total_count = get_ls_query(&query_project, &pagination_params, &query_params)
        .count()
        .get_result::<i64>(actor_conn!(context, api_actor))
        .map_err(resource_not_found_err!(
            Branch,
            (&query_project, &pagination_params, &query_params)
        ))?
        .try_into()?;

    Ok((json_branches.into(), total_count))
}

fn get_ls_query<'q>(
    query_project: &'q QueryProject,
    pagination_params: &ProjBranchesPagination,
    query_params: &'q ProjBranchesQuery,
) -> schema::branch::BoxedQuery<'q, diesel::sqlite::Sqlite> {
    let mut query = QueryBranch::belonging_to(query_project).into_boxed();

    if let Some(name) = query_params.name.as_ref() {
        query = query.filter(schema::branch::name.eq(name));
    }
    if let Some(search) = query_params.search.as_ref() {
        query = query.filter(
            holds(schema::branch::name, search)
                .or(holds(schema::branch::slug, search))
                .or(holds(schema::branch::uuid, search)),
        );
    }

    if let Some(true) = query_params.archived {
        query = query.filter(schema::branch::archived.is_not_null());
    } else {
        query = query.filter(schema::branch::archived.is_null());
    }

    match pagination_params.order() {
        ProjBranchesSort::Name => match pagination_params.direction {
            Some(JsonDirection::Asc) | None => query.order(schema::branch::name.asc()),
            Some(JsonDirection::Desc) => query.order(schema::branch::name.desc()),
        },
    }
}

/// Create a branch
///
/// Create a branch for a project.
/// The user must have `create` permissions for the project,
/// or provide a valid project key for the project.
#[endpoint {
    method = POST,
    path =  "/v0/projects/{project}/branches",
    tags = ["branches"]
}]
pub async fn proj_branch_post(
    rqctx: RequestContext<ApiContext>,
    bearer_token: PubProjectBearerToken,
    path_params: Path<ProjBranchesParams>,
    body: TypedBody<JsonNewBranch>,
) -> Result<ResponseCreated<JsonBranch>, HttpError> {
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
        &api_actor,
    )
    .await
    .map_err(with_auth_hint)?;
    Ok(Post::auth_response_created(json))
}

pub async fn post_inner(
    log: &Logger,
    context: &ApiContext,
    path_params: ProjBranchesParams,
    json_branch: JsonNewBranch,
    api_actor: &ApiActor,
) -> Result<JsonBranch, HttpError> {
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

    QueryBranch::create(log, context, query_project.id, json_branch)
        .await?
        .into_json_for_project(auth_conn!(context), &query_project)
}

#[derive(Deserialize, JsonSchema)]
pub struct ProjBranchParams {
    /// The slug or UUID for a project.
    pub project: ProjectResourceId,
    /// The slug or UUID for a branch.
    pub branch: BranchResourceId,
}

#[derive(Deserialize, JsonSchema)]
pub struct ProjBranchQuery {
    /// View the branch with the specified head UUID.
    /// This can be used to view a branch with a historical head
    /// that has since been replaced by a new head.
    /// If not specified, then the current head is used.
    pub head: Option<HeadUuid>,
}

#[endpoint {
    method = OPTIONS,
    path =  "/v0/projects/{project}/branches/{branch}",
    tags = ["branches"]
}]
pub async fn proj_branch_options(
    _rqctx: RequestContext<ApiContext>,
    _path_params: Path<ProjBranchParams>,
    _query_params: Query<ProjBranchQuery>,
) -> Result<CorsResponse, HttpError> {
    Ok(Endpoint::cors(&[Get.into(), Patch.into(), Delete.into()]))
}

/// View a branch
///
/// View a branch for a project.
/// If the project is public, then the user does not need to be authenticated.
/// If the project is private, then the user must be authenticated and have `view` permissions for the project,
/// or provide a valid project key for the project.
#[endpoint {
    method = GET,
    path =  "/v0/projects/{project}/branches/{branch}",
    tags = ["branches"]
}]
pub async fn proj_branch_get(
    rqctx: RequestContext<ApiContext>,
    bearer_token: PubProjectBearerToken,
    path_params: Path<ProjBranchParams>,
    query_params: Query<ProjBranchQuery>,
) -> Result<ResponseOk<JsonBranch>, HttpError> {
    let api_actor = ApiActor::from_token(
        &rqctx.log,
        rqctx.context(),
        #[cfg(feature = "plus")]
        rqctx.request.headers(),
        bearer_token,
    )
    .await?;
    let json = get_one_inner(
        rqctx.context(),
        path_params.into_inner(),
        query_params.into_inner(),
        &api_actor,
    )
    .await
    .map_err(with_auth_hint)?;
    Ok(Get::response_ok(json, api_actor.is_auth()))
}

pub async fn get_one_inner(
    context: &ApiContext,
    path_params: ProjBranchParams,
    query_params: ProjBranchQuery,
    api_actor: &ApiActor,
) -> Result<JsonBranch, HttpError> {
    actor_conn!(context, api_actor, |conn| {
        let query_project = QueryProject::is_allowed_actor_pub(
            conn,
            &context.rbac,
            #[cfg(feature = "plus")]
            &context.rate_limiting,
            &path_params.project,
            api_actor,
        )?;

        let query_branch = QueryBranch::belonging_to(&query_project)
            .filter(QueryBranch::eq_resource_id(&path_params.branch))
            .first::<QueryBranch>(conn)
            .map_err(resource_not_found_err!(
                Branch,
                (&query_project, &path_params.branch)
            ))?;

        if let Some(head_uuid) = query_params.head {
            let query_head = QueryHead::from_uuid(conn, query_project.id, head_uuid)?;
            if query_head.branch_id != query_branch.id {
                return Err(resource_not_found_error(
                    BencherResource::Head,
                    head_uuid,
                    format!(
                        "Specified head {head_uuid} does not belong to branch {branch_uuid}",
                        branch_uuid = query_branch.uuid
                    ),
                ));
            }
            query_branch.into_json_for_head(conn, &query_project, &query_head, None)
        } else {
            query_branch.into_json_for_project(conn, &query_project)
        }
    })
}

/// Update a branch
///
/// Update a branch for a project.
/// The user must have `edit` permissions for the project,
/// or provide a valid project key for the project (no rename).
#[endpoint {
    method = PATCH,
    path =  "/v0/projects/{project}/branches/{branch}",
    tags = ["branches"]
}]
pub async fn proj_branch_patch(
    rqctx: RequestContext<ApiContext>,
    bearer_token: PubCiBearerToken,
    path_params: Path<ProjBranchParams>,
    body: TypedBody<JsonUpdateBranch>,
) -> Result<ResponseOk<JsonBranch>, HttpError> {
    let body = body.read(&rqctx).await?;
    let api_actor = ApiActor::from_ci_token(
        &rqctx.log,
        rqctx.context(),
        #[cfg(feature = "plus")]
        rqctx.request.headers(),
        bearer_token,
    )
    .await?;
    let json = patch_inner(
        &rqctx.log,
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
    log: &Logger,
    context: &ApiContext,
    api_actor: &ApiActor,
    path_params: ProjBranchParams,
    json_branch: JsonUpdateBranch,
) -> Result<JsonBranch, HttpError> {
    if matches!(api_actor, ApiActor::ProjectKey(_)) && json_branch.is_rename() {
        return Err(api_error(
            ErrorCode::ProjectKeyNotAllowed,
            "Project keys cannot rename branches",
        ));
    }
    let query_project = match api_actor {
        // A job may edit nothing, so its one change is judged here.
        #[cfg(feature = "plus")]
        ApiActor::Ci(_) => {
            if !json_branch.is_archive_only() {
                return Err(api_error(
                    ErrorCode::CiTokenNotAllowed,
                    "The token that a job gets through a project's CI access can archive a branch, and change nothing else of it. Use an API key.",
                ));
            }
            QueryProject::is_allowed_actor_pub(
                auth_conn!(context),
                &context.rbac,
                &context.rate_limiting,
                &path_params.project,
                api_actor,
            )?
        },
        ApiActor::Public(_) | ApiActor::ProjectKey(_) => QueryProject::is_allowed_actor_auth(
            auth_conn!(context),
            &context.rbac,
            #[cfg(feature = "plus")]
            &context.rate_limiting,
            &path_params.project,
            api_actor,
            Permission::Edit,
        )?,
    };
    let query_branch =
        QueryBranch::from_resource_id(auth_conn!(context), query_project.id, &path_params.branch)?;

    // A branch updated through the API has no report, so what its clone skips is only logged and
    // counted.
    let (query_branch, _query_head) = query_branch
        .update_start_point_if_changed(
            log,
            context,
            query_project.id,
            json_branch.start_point.as_ref(),
            &mut ReportWarnings::default(),
        )
        .await?;

    let update_branch = UpdateBranch::from(json_branch.clone());
    diesel::update(schema::branch::table.filter(schema::branch::id.eq(query_branch.id)))
        .set(&update_branch)
        .execute(write_conn!(context))
        .and_then(touched)
        .map_err(resource_write_err!(Branch, (&query_branch, &json_branch)))?;

    auth_conn!(context, |conn| {
        QueryBranch::get(conn, query_branch.id)
            .map_err(resource_not_found_err!(Branch, query_branch))
            .and_then(|branch| branch.into_json_for_project(conn, &query_project))
    })
}

/// Delete a branch
///
/// Delete a branch for a project.
/// The user must have `delete` permissions for the project.
/// All reports and thresholds that use this branch must be deleted first!
#[endpoint {
    method = DELETE,
    path =  "/v0/projects/{project}/branches/{branch}",
    tags = ["branches"]
}]
pub async fn proj_branch_delete(
    rqctx: RequestContext<ApiContext>,
    bearer_token: BearerToken,
    path_params: Path<ProjBranchParams>,
) -> Result<ResponseDeleted, HttpError> {
    let auth_user = AuthUser::from_token(rqctx.context(), bearer_token).await?;
    delete_inner(rqctx.context(), path_params.into_inner(), &auth_user)
        .await
        .map_err(with_token_hint)?;
    Ok(Delete::auth_response_deleted())
}

async fn delete_inner(
    context: &ApiContext,
    path_params: ProjBranchParams,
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

    let query_branch =
        QueryBranch::from_resource_id(auth_conn!(context), query_project.id, &path_params.branch)?;

    diesel::delete(schema::branch::table.filter(schema::branch::id.eq(query_branch.id)))
        .execute(write_conn!(context))
        .and_then(touched)
        .map_err(resource_write_err!(Branch, query_branch))?;

    Ok(())
}
