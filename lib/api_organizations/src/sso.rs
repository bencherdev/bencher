#![cfg(feature = "plus")]

use bencher_endpoint::{
    CorsResponse, Delete, Endpoint, Get, Post, ResponseAccepted, ResponseDeleted, ResponseOk,
    TotalCount, TypedBody,
};
use bencher_json::{
    JsonDirection, JsonNewSso, JsonPagination, JsonSso, JsonSsos, OrganizationResourceId, SsoUuid,
};
use bencher_rbac::organization::Permission;
use bencher_schema::{
    auth_conn,
    context::ApiContext,
    error::{ErrorCode, api_error, resource_conflict_err},
    model::{
        organization::{
            QueryOrganization,
            sso::{InsertSso, QuerySso},
        },
        user::{
            admin::AdminUser,
            auth::{AuthUser, BearerToken},
        },
    },
    resource_not_found_err, schema, write_conn,
};
use diesel::{BelongingToDsl as _, ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _};
use dropshot::{HttpError, Path, Query, RequestContext, endpoint};
use schemars::JsonSchema;
use serde::Deserialize;

#[derive(Deserialize, JsonSchema)]
pub struct OrgSsosParams {
    /// The slug or UUID for an organization.
    pub organization: OrganizationResourceId,
}

pub type OrgSsoPagination = JsonPagination<OrgSsoSort>;

#[derive(Debug, Clone, Copy, Default, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum OrgSsoSort {
    /// Sort by SSO domain.
    #[default]
    Domain,
}

#[endpoint {
    method = OPTIONS,
    path =  "/v0/organizations/{organization}/sso",
    tags = ["sso"]
}]
pub async fn org_ssos_options(
    _rqctx: RequestContext<ApiContext>,
    _path_params: Path<OrgSsosParams>,
    _pagination_params: Query<OrgSsoPagination>,
) -> Result<CorsResponse, HttpError> {
    Ok(Endpoint::cors(&[Get.into(), Post.into()]))
}

/// List SSO domains for an organization
///
/// ➕ Bencher Plus: List all single sign-on (SSO) domains for an organization.
/// The user must be a member of the organization to use this route.
#[endpoint {
    method = GET,
    path =  "/v0/organizations/{organization}/sso",
    tags = ["sso"]
}]
pub async fn org_ssos_get(
    rqctx: RequestContext<ApiContext>,
    path_params: Path<OrgSsosParams>,
    pagination_params: Query<OrgSsoPagination>,
) -> Result<ResponseOk<JsonSsos>, HttpError> {
    let auth_user = AuthUser::new(&rqctx).await?;
    let (json, total_count) = get_ls_inner(
        rqctx.context(),
        &auth_user,
        path_params.into_inner(),
        pagination_params.into_inner(),
    )
    .await?;
    Ok(Get::auth_response_ok_with_total_count(json, total_count))
}

async fn get_ls_inner(
    context: &ApiContext,
    auth_user: &AuthUser,
    path_params: OrgSsosParams,
    pagination_params: OrgSsoPagination,
) -> Result<(JsonSsos, TotalCount), HttpError> {
    let query_organization = QueryOrganization::is_allowed_resource_id(
        auth_conn!(context),
        &context.rbac,
        &path_params.organization,
        auth_user,
        Permission::View,
    )?;

    let ssos = get_ls_query(&query_organization, &pagination_params)
        .offset(pagination_params.offset())
        .limit(pagination_params.limit())
        .load::<QuerySso>(auth_conn!(context))
        .map_err(resource_not_found_err!(
            Sso,
            (&query_organization, &pagination_params)
        ))?;

    // Drop connection lock before iterating
    let json_ssos = ssos.into_iter().map(QuerySso::into_json).collect();

    let total_count = get_ls_query(&query_organization, &pagination_params)
        .count()
        .get_result::<i64>(auth_conn!(context))
        .map_err(resource_not_found_err!(
            Sso,
            (&query_organization, &pagination_params)
        ))?
        .try_into()?;

    Ok((json_ssos, total_count))
}

fn get_ls_query<'q>(
    query_organization: &'q QueryOrganization,
    pagination_params: &OrgSsoPagination,
) -> schema::sso::BoxedQuery<'q, diesel::sqlite::Sqlite> {
    let query = QuerySso::belonging_to(query_organization).into_boxed();

    match pagination_params.order() {
        OrgSsoSort::Domain => match pagination_params.direction {
            Some(JsonDirection::Asc) | None => query.order(schema::sso::domain.asc()),
            Some(JsonDirection::Desc) => query.order(schema::sso::domain.desc()),
        },
    }
}

/// Add an SSO domain to an organization
///
/// ➕ Bencher Plus: Add a single sign-on (SSO) domain to an organization.
/// The user must be an admin on the server to use this route.
/// SSO is Enterprise: on Bencher Cloud, the organization must have an active Enterprise plan,
/// and on Bencher Self-Hosted, a valid Bencher Plus Enterprise license.
/// When a user proves an email address by an email code or link,
/// the domain portion of that email will be compared against all SSO domains.
/// When a user signs in with a Google Workspace account,
/// the account's hosted domain will be compared instead; GitHub sign-ins are never compared.
/// If an SSO domain matches and its Organization is still Enterprise,
/// they will be added as a Member to that Organization.
/// Membership by SSO follows the email domain, so a removed member whose email is at the domain
/// joins again at their next email sign-in: to remove such a user for good, end their mailbox at
/// the domain.
/// SSO domains must be globally unique on the server.
/// That is, two Organizations cannot have the same SSO domain.
/// A user session needs a sign-in within the last 10 minutes.
#[endpoint {
    method = POST,
    path =  "/v0/organizations/{organization}/sso",
    tags = ["sso"]
}]
pub async fn org_sso_post(
    rqctx: RequestContext<ApiContext>,
    bearer_token: BearerToken,
    path_params: Path<OrgSsosParams>,
    body: TypedBody<JsonNewSso>,
) -> Result<ResponseAccepted<JsonSso>, HttpError> {
    let body = body.read(&rqctx).await?;
    let admin_user = AdminUser::from_token(rqctx.context(), bearer_token).await?;
    admin_user.user().check_fresh_sign_in(rqctx.context())?;
    let json = post_inner(rqctx.context(), path_params.into_inner(), body.into_inner()).await?;
    Ok(Post::auth_response_accepted(json))
}

async fn post_inner(
    context: &ApiContext,
    path_params: OrgSsosParams,
    json_new_sso: JsonNewSso,
) -> Result<JsonSso, HttpError> {
    // Get the organization
    let query_organization =
        QueryOrganization::from_resource_id(auth_conn!(context), &path_params.organization)?;

    if !query_organization.is_enterprise(context).await? {
        return Err(api_error(
            ErrorCode::EnterprisePlanRequired,
            if context.is_bencher_cloud {
                "You must have an active Bencher Cloud Enterprise plan for the organization to add SSO"
            } else {
                "You must have a valid Bencher Plus Enterprise license for the organization to add SSO"
            },
        ));
    }

    let insert_sso = InsertSso::from_json(query_organization.id, json_new_sso);
    diesel::insert_into(schema::sso::table)
        .values(&insert_sso)
        .execute(write_conn!(context))
        .map_err(resource_conflict_err!(
            Sso,
            (&query_organization, &insert_sso)
        ))?;

    let query_sso = QuerySso::from_uuid(auth_conn!(context), insert_sso.uuid).map_err(
        resource_not_found_err!(Sso, (&query_organization, &insert_sso)),
    )?;

    Ok(query_sso.into_json())
}

#[derive(Deserialize, JsonSchema)]
pub struct OrgSsoParams {
    /// The slug or UUID for an organization.
    pub organization: OrganizationResourceId,
    /// The UUID for an SSO domain.
    pub sso: SsoUuid,
}

#[endpoint {
    method = OPTIONS,
    path =  "/v0/organizations/{organization}/sso/{sso}",
    tags = ["sso"]
}]
pub async fn org_sso_options(
    _rqctx: RequestContext<ApiContext>,
    _path_params: Path<OrgSsoParams>,
) -> Result<CorsResponse, HttpError> {
    Ok(Endpoint::cors(&[Get.into(), Delete.into()]))
}

/// View an SSO domain for an organization
///
/// ➕ Bencher Plus: View a single sign-on (SSO) domain from an organization.
/// The user must be a member of the organization to use this route.
#[endpoint {
    method = GET,
    path =  "/v0/organizations/{organization}/sso/{sso}",
    tags = ["sso"]
}]
pub async fn org_sso_get(
    rqctx: RequestContext<ApiContext>,
    bearer_token: BearerToken,
    path_params: Path<OrgSsoParams>,
) -> Result<ResponseOk<JsonSso>, HttpError> {
    let auth_user = AuthUser::from_token(rqctx.context(), bearer_token).await?;
    let json = get_one_inner(rqctx.context(), path_params.into_inner(), &auth_user).await?;
    Ok(Get::auth_response_ok(json))
}

async fn get_one_inner(
    context: &ApiContext,
    path_params: OrgSsoParams,
    auth_user: &AuthUser,
) -> Result<JsonSso, HttpError> {
    let query_organization = QueryOrganization::is_allowed_resource_id(
        auth_conn!(context),
        &context.rbac,
        &path_params.organization,
        auth_user,
        Permission::View,
    )?;

    QuerySso::belonging_to(&query_organization)
        .filter(schema::sso::uuid.eq(path_params.sso))
        .first::<QuerySso>(auth_conn!(context))
        .map(QuerySso::into_json)
        .map_err(resource_not_found_err!(
            Sso,
            (&query_organization, path_params.sso)
        ))
}

/// Remove an SSO domain from an organization
///
/// ➕ Bencher Plus: Remove a single sign-on (SSO) domain from an organization.
/// The user must be an admin on the server to use this route.
#[endpoint {
    method = DELETE,
    path =  "/v0/organizations/{organization}/sso/{sso}",
    tags = ["sso"]
}]
pub async fn org_sso_delete(
    rqctx: RequestContext<ApiContext>,
    bearer_token: BearerToken,
    path_params: Path<OrgSsoParams>,
) -> Result<ResponseDeleted, HttpError> {
    let _admin_user = AdminUser::from_token(rqctx.context(), bearer_token).await?;
    delete_inner(rqctx.context(), path_params.into_inner()).await?;
    Ok(Delete::auth_response_deleted())
}

async fn delete_inner(context: &ApiContext, path_params: OrgSsoParams) -> Result<(), HttpError> {
    // Get the organization
    let query_organization =
        QueryOrganization::from_resource_id(auth_conn!(context), &path_params.organization)?;

    diesel::delete(
        schema::sso::table
            .filter(schema::sso::organization_id.eq(query_organization.id))
            .filter(schema::sso::uuid.eq(path_params.sso)),
    )
    .execute(write_conn!(context))
    .map_err(resource_conflict_err!(
        Sso,
        (&query_organization, path_params.sso)
    ))?;

    Ok(())
}
