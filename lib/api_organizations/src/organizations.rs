use bencher_endpoint::{
    CorsResponse, Delete, Endpoint, Get, Patch, Post, ResponseCreated, ResponseDeleted, ResponseOk,
    SecretBody, TotalCount, TypedBody,
};
use bencher_json::{
    JsonDirection, JsonNewOrganization, JsonOrganization, JsonOrganizations, JsonPagination,
    OrganizationResourceId, ResourceName, Search, organization::JsonUpdateOrganization,
};
use bencher_rbac::organization::Permission;
#[cfg(feature = "plus")]
use bencher_schema::model::project::artifact::release_projects;
use bencher_schema::{
    auth_conn,
    context::ApiContext,
    error::{ErrorCode, api_error, resource_not_found_err, resource_write_err, touched},
    macros::search::holds,
    model::{
        organization::{InsertOrganization, QueryOrganization, UpdateOrganization},
        user::auth::{AuthUser, BearerToken},
    },
    schema, write_conn,
};
use diesel::{BoolExpressionMethods as _, ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _};
use dropshot::{HttpError, Path, Query, RequestContext, endpoint};
use schemars::JsonSchema;
use serde::Deserialize;

#[cfg(feature = "plus")]
use bencher_schema::{model::organization::license::held_term_end, write_transaction};

#[cfg(feature = "plus")]
use crate::plan::{cancel_and_remove_plan, refuse_enterprise_delete};

pub type OrganizationsPagination = JsonPagination<OrganizationsSort>;

#[derive(Debug, Clone, Copy, Default, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum OrganizationsSort {
    /// Sort by organization name.
    #[default]
    Name,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct OrganizationsQuery {
    /// Filter by organization name, exact match.
    pub name: Option<ResourceName>,
    /// Search by organization name, slug, or UUID.
    pub search: Option<Search>,
}

#[endpoint {
    method = OPTIONS,
    path =  "/v0/organizations",
    tags = ["organizations"]
}]
pub async fn organizations_options(
    _rqctx: RequestContext<ApiContext>,
    _pagination_params: Query<OrganizationsPagination>,
    _query_params: Query<OrganizationsQuery>,
) -> Result<CorsResponse, HttpError> {
    Ok(Endpoint::cors(&[Get.into(), Post.into()]))
}

/// List organizations
///
/// List all organizations where the user is a member.
/// The user must have `view` permissions for each organization.
/// By default, the organizations are sorted in alphabetical order by name.
/// The HTTP response header `X-Total-Count` contains the total number of organizations.
#[endpoint {
    method = GET,
    path = "/v0/organizations",
    tags = ["organizations"]
}]
pub async fn organizations_get(
    rqctx: RequestContext<ApiContext>,
    bearer_token: BearerToken,
    pagination_params: Query<OrganizationsPagination>,
    query_params: Query<OrganizationsQuery>,
) -> Result<ResponseOk<JsonOrganizations>, HttpError> {
    let auth_user = AuthUser::from_token(rqctx.context(), bearer_token).await?;
    let (json, total_count) = get_ls_inner(
        rqctx.context(),
        &auth_user,
        pagination_params.into_inner(),
        query_params.into_inner(),
    )
    .await?;
    Ok(Get::auth_response_ok_with_total_count(json, total_count))
}

async fn get_ls_inner(
    context: &ApiContext,
    auth_user: &AuthUser,
    pagination_params: OrganizationsPagination,
    query_params: OrganizationsQuery,
) -> Result<(JsonOrganizations, TotalCount), HttpError> {
    let organizations = get_ls_query(context, auth_user, &pagination_params, &query_params)
        .offset(pagination_params.offset())
        .limit(pagination_params.limit())
        .load::<QueryOrganization>(auth_conn!(context))
        .map_err(resource_not_found_err!(
            Organization,
            (auth_user, &pagination_params, &query_params)
        ))?;

    // Drop connection lock before iterating
    let json_organizations = auth_conn!(context, |conn| {
        organizations
            .into_iter()
            .map(|org| org.into_json(conn))
            .collect()
    });

    let total_count = get_ls_query(context, auth_user, &pagination_params, &query_params)
        .count()
        .get_result::<i64>(auth_conn!(context))
        .map_err(resource_not_found_err!(
            Organization,
            (auth_user, &pagination_params, &query_params)
        ))?
        .try_into()?;

    Ok((json_organizations, total_count))
}

fn get_ls_query<'q>(
    context: &ApiContext,
    auth_user: &AuthUser,
    pagination_params: &OrganizationsPagination,
    query_params: &'q OrganizationsQuery,
) -> schema::organization::BoxedQuery<'q, diesel::sqlite::Sqlite> {
    let mut query = schema::organization::table
        .into_boxed()
        .filter(schema::organization::deleted.is_null());

    if !auth_user.is_admin(&context.rbac) {
        let organizations = auth_user.organizations(&context.rbac, Permission::View);
        query = query.filter(schema::organization::id.eq_any(organizations));
    }

    if let Some(name) = query_params.name.as_ref() {
        query = query.filter(schema::organization::name.eq(name));
    }
    if let Some(search) = query_params.search.as_ref() {
        query = query.filter(
            holds(schema::organization::name, search)
                .or(holds(schema::organization::slug, search))
                .or(holds(schema::organization::uuid, search)),
        );
    }

    match pagination_params.order() {
        OrganizationsSort::Name => match pagination_params.direction {
            Some(JsonDirection::Asc) | None => query.order((
                schema::organization::name.asc(),
                schema::organization::slug.asc(),
            )),
            Some(JsonDirection::Desc) => query.order((
                schema::organization::name.desc(),
                schema::organization::slug.desc(),
            )),
        },
    }
}

/// Create an organization
///
/// Create a new organization.
/// The user must be authenticated to use this route.
#[endpoint {
    method = POST,
    path = "/v0/organizations",
    tags = ["organizations"]
}]
pub async fn organization_post(
    rqctx: RequestContext<ApiContext>,
    bearer_token: BearerToken,
    body: TypedBody<JsonNewOrganization>,
) -> Result<ResponseCreated<JsonOrganization>, HttpError> {
    let body = body.read(&rqctx).await?;
    let auth_user = AuthUser::from_token(rqctx.context(), bearer_token).await?;
    let json = post_inner(rqctx.context(), body.into_inner(), &auth_user).await?;
    Ok(Post::auth_response_created(json))
}

async fn post_inner(
    context: &ApiContext,
    json_organization: JsonNewOrganization,
    auth_user: &AuthUser,
) -> Result<JsonOrganization, HttpError> {
    let insert_organization = InsertOrganization::from_json(auth_conn!(context), json_organization);
    let query_organization =
        QueryOrganization::create(context, auth_user, insert_organization).await?;
    Ok(query_organization.into_json(auth_conn!(context)))
}

#[derive(Deserialize, JsonSchema)]
pub struct OrganizationParams {
    /// The slug or UUID for an organization.
    pub organization: OrganizationResourceId,
}

#[endpoint {
    method = OPTIONS,
    path =  "/v0/organizations/{organization}",
    tags = ["organizations"]
}]
pub async fn organization_options(
    _rqctx: RequestContext<ApiContext>,
    _path_params: Path<OrganizationParams>,
) -> Result<CorsResponse, HttpError> {
    Ok(Endpoint::cors(&[Get.into(), Patch.into(), Delete.into()]))
}

/// View an organization
///
/// View an organization where the user is a member.
/// The user must have `view` permissions for the organization.
#[endpoint {
    method = GET,
    path = "/v0/organizations/{organization}",
    tags = ["organizations"]
}]
pub async fn organization_get(
    rqctx: RequestContext<ApiContext>,
    bearer_token: BearerToken,
    path_params: Path<OrganizationParams>,
) -> Result<ResponseOk<JsonOrganization>, HttpError> {
    let auth_user = AuthUser::from_token(rqctx.context(), bearer_token).await?;
    let json = get_one_inner(rqctx.context(), path_params.into_inner(), &auth_user).await?;
    Ok(Get::auth_response_ok(json))
}

async fn get_one_inner(
    context: &ApiContext,
    path_params: OrganizationParams,
    auth_user: &AuthUser,
) -> Result<JsonOrganization, HttpError> {
    auth_conn!(context, |conn| {
        QueryOrganization::is_allowed_resource_id(
            conn,
            &context.rbac,
            &path_params.organization,
            auth_user,
            Permission::View,
        )?
        .into_json_full(conn)
    })
}

/// Update an organization
///
/// Update an organization where the user is a member.
/// The user must have `edit` permissions for the organization.
/// If updating the license, the user must have `manage` permissions for the organization.
/// ➕ Bencher Plus: On Bencher Self-Hosted, a license whose term ends before the term of
/// a valid license that the organization holds is refused.
#[endpoint {
    method = PATCH,
    path =  "/v0/organizations/{organization}",
    tags = ["organizations"]
}]
pub async fn organization_patch(
    rqctx: RequestContext<ApiContext>,
    bearer_token: BearerToken,
    path_params: Path<OrganizationParams>,
    body: SecretBody<JsonUpdateOrganization>,
) -> Result<ResponseOk<JsonOrganization>, HttpError> {
    let body = body.read(&rqctx).await?;
    let auth_user = AuthUser::from_token(rqctx.context(), bearer_token).await?;
    let json = patch_inner(
        rqctx.context(),
        path_params.into_inner(),
        body.into_inner(),
        &auth_user,
    )
    .await?;
    Ok(Patch::auth_response_ok(json))
}

async fn patch_inner(
    context: &ApiContext,
    path_params: OrganizationParams,
    json_organization: JsonUpdateOrganization,
    auth_user: &AuthUser,
) -> Result<JsonOrganization, HttpError> {
    #[cfg(not(feature = "plus"))]
    let permission = Permission::Edit;
    #[cfg(feature = "plus")]
    let license = json_organization.license();
    #[cfg(feature = "plus")]
    let permission = if license.is_some() {
        // Manage permission is required to update the license
        Permission::Manage
    } else {
        Permission::Edit
    };
    let query_organization = QueryOrganization::is_allowed_resource_id(
        auth_conn!(context),
        &context.rbac,
        &path_params.organization,
        auth_user,
        permission,
    )?;
    #[cfg(feature = "plus")]
    let now = context.clock.now();
    #[cfg(feature = "plus")]
    let term_end = if let Some(license) = license {
        // If updating the license make sure that the server is not Bencher Cloud
        // All Bencher Cloud license updates should be handled via plans directly
        // Only Self-Hosted should be able to update the license
        if context.is_bencher_cloud {
            return Err(api_error(
                ErrorCode::CloudLicenseLocked,
                "Direct license updates are not allowed on Bencher Cloud. Please update your plan instead.",
            ));
        }
        // If updating a Self-Hosted license make sure that it is actually valid for this particular organization
        let claims = context
            .licensor
            .validate_organization(license, query_organization.uuid, now)
            .map_err(resource_not_found_err!(
                Organization,
                (license, &query_organization)
            ))?;
        Some(claims.term_end())
    } else {
        None
    };

    let organization_query =
        schema::organization::table.filter(schema::organization::id.eq(query_organization.id));
    let update_organization = UpdateOrganization::from(json_organization);
    #[cfg(not(feature = "plus"))]
    diesel::update(organization_query)
        .set(&update_organization)
        .execute(write_conn!(context))
        .and_then(touched)
        .map_err(resource_write_err!(Organization, update_organization))?;
    // A license whose term ends before the term of the valid license held would hide the newer
    // term and its peak. The held license is read under the write lock, so of two licenses pasted
    // at once, the older cannot land last. Clearing the license is not held to its term.
    #[cfg(feature = "plus")]
    let newer_held = write_transaction!(context, |conn| {
        if let Some(term_end) = term_end
            && let Some(held) = held_term_end(conn, &context.licensor, &query_organization, now)?
            && term_end.timestamp() < held.timestamp()
        {
            return Ok(Some((held, term_end)));
        }
        diesel::update(organization_query)
            .set(&update_organization)
            .execute(conn)
            .and_then(touched)?;
        diesel::QueryResult::Ok(None)
    })
    .map_err(resource_write_err!(Organization, update_organization))?;
    #[cfg(feature = "plus")]
    if let Some((held, term_end)) = newer_held {
        return Err(api_error(
            ErrorCode::NewerLicenseHeld,
            format!(
                "The organization holds a newer license, whose term ends ({held}) after the term of this license ends ({term_end})",
            ),
        ));
    }

    auth_conn!(context, |conn| {
        QueryOrganization::get(conn, query_organization.id)?.into_json_full(conn)
    })
}

/// Delete an organization
///
/// Delete an organization where the user is a member.
/// The user must have `delete` permissions for the organization.
/// By default, organizations are soft-deleted (along with their child projects).
/// Set the `hard` query parameter to `true` to permanently delete the organization (requires server admin).
/// On Bencher Cloud, deleting an organization also immediately cancels any active subscription,
/// and an organization with a live Enterprise plan cannot be deleted: the plan ends with its
/// contract.
/// A user session needs a sign-in within the last 10 minutes.
#[endpoint {
    method = DELETE,
    path =  "/v0/organizations/{organization}",
    tags = ["organizations"]
}]
pub async fn organization_delete(
    rqctx: RequestContext<ApiContext>,
    bearer_token: BearerToken,
    path_params: Path<OrganizationParams>,
    query_params: Query<OrganizationDeleteQuery>,
) -> Result<ResponseDeleted, HttpError> {
    let auth_user = AuthUser::from_token(rqctx.context(), bearer_token).await?;
    auth_user.check_fresh_sign_in(rqctx.context())?;
    delete_inner(
        &rqctx.log,
        rqctx.context(),
        path_params.into_inner(),
        query_params.into_inner(),
        &auth_user,
    )
    .await?;
    Ok(Delete::auth_response_deleted())
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct OrganizationDeleteQuery {
    /// Hard delete the organization (requires server admin).
    pub hard: Option<bool>,
}

async fn delete_inner(
    log: &slog::Logger,
    context: &ApiContext,
    path_params: OrganizationParams,
    query_params: OrganizationDeleteQuery,
    auth_user: &AuthUser,
) -> Result<(), HttpError> {
    if query_params.hard.unwrap_or_default() {
        // Hard delete requires server admin
        if !auth_user.is_admin(&context.rbac) {
            return Err(api_error(
                ErrorCode::NotAServerAdmin,
                "Hard delete requires server admin",
            ));
        }
        // Server admin check above is stricter than per-resource RBAC.
        // Unfiltered lookup is needed to find soft-deleted entities.
        let query_organization = schema::organization::table
            .filter(QueryOrganization::eq_resource_id(&path_params.organization))
            .first::<QueryOrganization>(auth_conn!(context))
            .map_err(resource_not_found_err!(
                Organization,
                &path_params.organization
            ))?;

        // Cancel any active Stripe subscription and remove the plan row before deleting the
        // organization so no dangling subscription is left in Stripe.
        #[cfg(feature = "plus")]
        cancel_and_remove_plan(context, &query_organization).await?;

        // The bytes of its projects' artifacts go once the delete takes their rows with it.
        #[cfg(feature = "plus")]
        let projects: Vec<bencher_json::ProjectUuid> = schema::project::table
            .filter(schema::project::organization_id.eq(query_organization.id))
            .select(schema::project::uuid)
            .load(auth_conn!(context))
            .map_err(resource_not_found_err!(Organization, &query_organization))?;
        diesel::delete(
            schema::organization::table.filter(schema::organization::id.eq(query_organization.id)),
        )
        .execute(write_conn!(context))
        .and_then(touched)
        .map_err(resource_write_err!(Organization, query_organization))?;
        #[cfg(feature = "plus")]
        release_projects(log, context, &projects).await;
    } else {
        // Verify that the user is allowed (filtered — excludes soft-deleted)
        let query_organization = QueryOrganization::is_allowed_resource_id(
            auth_conn!(context),
            &context.rbac,
            &path_params.organization,
            auth_user,
            Permission::Delete,
        )?;

        // A live Enterprise plan ends with its contract, never with a delete.
        #[cfg(feature = "plus")]
        refuse_enterprise_delete(context, &query_organization).await?;

        // Cancel any active Stripe subscription and remove the plan row before deleting the
        // organization so no dangling subscription is left in Stripe.
        #[cfg(feature = "plus")]
        cancel_and_remove_plan(context, &query_organization).await?;

        // Soft delete the organization and all its child projects
        let now = context.clock.now();
        query_organization.soft_delete(context, log, now).await?;
    }

    #[cfg(feature = "otel")]
    bencher_otel::ApiMeter::increment(bencher_otel::ApiCounter::OrganizationDelete);

    Ok(())
}
