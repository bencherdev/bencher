use bencher_endpoint::{
    CorsResponse, Endpoint, Get, Post, ResponseCreated, ResponseOk, TotalCount, TypedBody,
};
use bencher_json::{
    JsonDirection, JsonNewProject, JsonPagination, JsonProject, JsonProjects,
    OrganizationResourceId, ResourceName, Search,
};
use bencher_rbac::organization::Permission;
#[cfg(feature = "plus")]
use bencher_schema::model::{organization::plan::PlanKind, user::auth::ci_token_not_allowed};
use bencher_schema::{
    auth_conn,
    context::ApiContext,
    error::{
        BEARER_AUTH_FORMAT, BencherResource, ErrorCode, api_error, resource_not_found_err,
        resource_not_found_error,
    },
    macros::search::holds,
    model::{
        organization::QueryOrganization,
        project::{InsertProject, ProjectId, QueryProject},
        user::{
            actor::{ApiActor, ProjectKeyActor},
            auth::{AuthUser, BearerToken},
            public::PublicUser,
        },
    },
    schema,
};
use diesel::{
    BelongingToDsl as _, BoolExpressionMethods as _, ExpressionMethods as _, QueryDsl as _,
    RunQueryDsl as _,
};
use dropshot::{HttpError, Path, Query, RequestContext, endpoint};
use schemars::JsonSchema;
use serde::Deserialize;
use slog::Logger;

#[derive(Deserialize, JsonSchema)]
pub struct OrgProjectsParams {
    /// The slug or UUID for an organization.
    pub organization: OrganizationResourceId,
}

pub type OrgProjectsPagination = JsonPagination<OrgProjectsSort>;

#[derive(Debug, Clone, Copy, Default, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum OrgProjectsSort {
    /// Sort by project name.
    #[default]
    Name,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct OrgProjectsQuery {
    /// Filter by project name, exact match.
    pub name: Option<ResourceName>,
    /// Search by project name, slug, or UUID.
    pub search: Option<Search>,
}

#[endpoint {
    method = OPTIONS,
    path =  "/v0/organizations/{organization}/projects",
    tags = ["projects"]
}]
pub async fn org_projects_options(
    _rqctx: RequestContext<ApiContext>,
    _path_params: Path<OrgProjectsParams>,
    _pagination_params: Query<OrgProjectsPagination>,
    _query_params: Query<OrgProjectsQuery>,
) -> Result<CorsResponse, HttpError> {
    Ok(Endpoint::cors(&[Get.into(), Post.into()]))
}

/// List organization projects
///
/// List projects for an organization.
/// The user must have `view` permissions for the organization.
/// By default, the projects are sorted in alphabetical order by name.
/// The HTTP response header `X-Total-Count` contains the total number of organization projects.
#[endpoint {
    method = GET,
    path =  "/v0/organizations/{organization}/projects",
    tags = ["projects"]
}]
pub async fn org_projects_get(
    rqctx: RequestContext<ApiContext>,
    path_params: Path<OrgProjectsParams>,
    pagination_params: Query<OrgProjectsPagination>,
    query_params: Query<OrgProjectsQuery>,
) -> Result<ResponseOk<JsonProjects>, HttpError> {
    let auth_user = AuthUser::new(&rqctx).await?;
    let (json, total_count) = get_ls_inner(
        rqctx.context(),
        path_params.into_inner(),
        pagination_params.into_inner(),
        query_params.into_inner(),
        &ApiActor::from(auth_user),
    )
    .await?;
    Ok(Get::auth_response_ok_with_total_count(json, total_count))
}

pub async fn get_ls_inner(
    context: &ApiContext,
    path_params: OrgProjectsParams,
    pagination_params: OrgProjectsPagination,
    query_params: OrgProjectsQuery,
    api_actor: &ApiActor,
) -> Result<(JsonProjects, TotalCount), HttpError> {
    let (query_organization, key_project) = match api_actor {
        ApiActor::Public(PublicUser::Auth(auth_user)) => (
            QueryOrganization::is_allowed_resource_id(
                auth_conn!(context),
                &context.rbac,
                &path_params.organization,
                auth_user,
                Permission::View,
            )?,
            None,
        ),
        ApiActor::Public(PublicUser::Public(_)) => {
            return Err(api_error(
                ErrorCode::AuthenticationRequired,
                format!(
                    "Listing an organization's projects requires authentication. {BEARER_AUTH_FORMAT}"
                ),
            ));
        },
        ApiActor::ProjectKey(project_key) => (
            key_organization(context, &path_params.organization, project_key).await?,
            Some(project_key.project_id),
        ),
        #[cfg(feature = "plus")]
        ApiActor::Ci(_) => return Err(ci_token_not_allowed()),
    };

    let projects = get_ls_query(
        &query_organization,
        key_project,
        &pagination_params,
        &query_params,
    )
    .offset(pagination_params.offset())
    .limit(pagination_params.limit())
    .load::<QueryProject>(auth_conn!(context))
    .map_err(resource_not_found_err!(
        Project,
        (&query_organization, &pagination_params, &query_params)
    ))?;

    // Drop connection lock before iterating
    let json_projects = auth_conn!(context, |conn| {
        let github = context.github_linking(conn)?;
        projects
            .into_iter()
            .map(|project| project.into_json_for_organization(conn, &query_organization, github))
            .collect::<Result<_, HttpError>>()?
    });

    let total_count = get_ls_query(
        &query_organization,
        key_project,
        &pagination_params,
        &query_params,
    )
    .count()
    .get_result::<i64>(auth_conn!(context))
    .map_err(resource_not_found_err!(
        Project,
        (&query_organization, &pagination_params, &query_params)
    ))?
    .try_into()?;

    Ok((json_projects, total_count))
}

async fn key_organization(
    context: &ApiContext,
    organization: &OrganizationResourceId,
    project_key: &ProjectKeyActor,
) -> Result<QueryOrganization, HttpError> {
    let query_project = QueryProject::get(auth_conn!(context), project_key.project_id)?;
    // Another organization answers as a missing one, so a key learns nothing about it.
    QueryOrganization::from_resource_id(auth_conn!(context), organization)
        .ok()
        .filter(|query_organization| query_organization.id == query_project.organization_id)
        .ok_or_else(|| {
            resource_not_found_error(
                BencherResource::Organization,
                organization,
                Permission::View,
            )
        })
}

fn get_ls_query<'q>(
    query_organization: &'q QueryOrganization,
    key_project: Option<ProjectId>,
    pagination_params: &OrgProjectsPagination,
    query_params: &'q OrgProjectsQuery,
) -> schema::project::BoxedQuery<'q, diesel::sqlite::Sqlite> {
    let mut query = QueryProject::belonging_to(query_organization)
        .into_boxed()
        .filter(schema::project::deleted.is_null());

    if let Some(project_id) = key_project {
        query = query.filter(schema::project::id.eq(project_id));
    }

    if let Some(name) = query_params.name.as_ref() {
        query = query.filter(schema::project::name.eq(name));
    }
    if let Some(search) = query_params.search.as_ref() {
        query = query.filter(
            holds(schema::project::name, search)
                .or(holds(schema::project::slug, search))
                .or(holds(schema::project::uuid, search)),
        );
    }

    match pagination_params.order() {
        OrgProjectsSort::Name => match pagination_params.direction {
            Some(JsonDirection::Asc) | None => query.order(schema::project::name.asc()),
            Some(JsonDirection::Desc) => query.order(schema::project::name.desc()),
        },
    }
}

/// Create a project for an organization
///
/// Create a new project for an organization.
/// The user must have `create` permissions for the organization.
/// The new project starts at BMF version 1.
/// ➕ Bencher Plus: The project visibility must be `public` unless the organization has a valid Bencher Plus subscription.
#[endpoint {
    method = POST,
    path =  "/v0/organizations/{organization}/projects",
    tags = ["projects"]
}]
pub async fn org_project_post(
    rqctx: RequestContext<ApiContext>,
    bearer_token: BearerToken,
    path_params: Path<OrgProjectsParams>,
    body: TypedBody<JsonNewProject>,
) -> Result<ResponseCreated<JsonProject>, HttpError> {
    let body = body.read(&rqctx).await?;
    let auth_user = AuthUser::from_token(rqctx.context(), bearer_token).await?;
    let json = post_inner(
        &rqctx.log,
        rqctx.context(),
        path_params.into_inner(),
        body.into_inner(),
        &auth_user,
    )
    .await?;
    Ok(Post::auth_response_created(json))
}

async fn post_inner(
    log: &Logger,
    context: &ApiContext,
    path_params: OrgProjectsParams,
    json_project: JsonNewProject,
    auth_user: &AuthUser,
) -> Result<JsonProject, HttpError> {
    let query_organization =
        QueryOrganization::from_resource_id(auth_conn!(context), &path_params.organization)?;
    #[cfg(feature = "plus")]
    InsertProject::rate_limit(context, &query_organization).await?;

    QueryProject::is_web_url(json_project.url.as_ref())?;

    if let Some(visibility) = json_project.visibility {
        // Check project visibility
        #[cfg(not(feature = "plus"))]
        QueryProject::is_visibility_public(visibility)?;
        #[cfg(feature = "plus")]
        PlanKind::check_for_organization(
            context,
            context.biller.as_ref(),
            &context.licensor,
            auth_user,
            &query_organization,
            visibility,
        )
        .await?;
    }

    let insert_project =
        InsertProject::from_json(auth_conn!(context), &query_organization, json_project);

    let query_project =
        QueryProject::create(log, context, auth_user, &query_organization, insert_project).await?;
    auth_conn!(context, |conn| {
        let github = context.github_linking(conn)?;
        query_project.into_json(conn, github)
    })
}
