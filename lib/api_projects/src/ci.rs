#![cfg(feature = "plus")]

use bencher_endpoint::{CorsResponse, Delete, Endpoint, Get, Put, ResponseDeleted, ResponseOk};
use bencher_json::{
    GitHubRepositoryName, ProjectResourceId,
    project::ci::{CiAccessEnd, JsonCiAccess, JsonNewCiAccess, JsonProjectCi},
};
use bencher_schema::{
    auth_conn,
    context::ApiContext,
    error::{
        ErrorCode, api_error, resource_conflict_err, resource_not_found_err, resource_write_err,
        with_token_hint,
    },
    model::{
        project::{
            QueryProject,
            ci_access::{
                CiGrant, HeldBy, NoCiGrant, OtherRepository, OtherRepositoryHeld, QueryCiAccess,
            },
        },
        user::auth::{AuthUser, BearerToken},
    },
    write_conn, write_transaction,
};
use dropshot::{HttpError, Path, RequestContext, TypedBody, endpoint};
use schemars::JsonSchema;
use serde::Deserialize;

use crate::github::is_allowed;

#[derive(Deserialize, JsonSchema)]
pub struct ProjCiParams {
    /// The slug or UUID for a project.
    pub project: ProjectResourceId,
}

#[endpoint {
    method = OPTIONS,
    path =  "/v0/projects/{project}/ci",
    tags = ["ci"]
}]
pub async fn proj_ci_options(
    _rqctx: RequestContext<ApiContext>,
    _path_params: Path<ProjCiParams>,
) -> Result<CorsResponse, HttpError> {
    Ok(Endpoint::cors(&[Get.into(), Put.into(), Delete.into()]))
}

/// View a project's CI access
///
/// View the GitHub repository whose GitHub Actions jobs can send runs to the project with no key,
/// if the project has one.
/// An access that ended is shown with its reason, unless a person removed it.
/// The user must have `manage` permissions for the project.
#[endpoint {
    method = GET,
    path =  "/v0/projects/{project}/ci",
    tags = ["ci"]
}]
pub async fn proj_ci_get(
    rqctx: RequestContext<ApiContext>,
    bearer_token: BearerToken,
    path_params: Path<ProjCiParams>,
) -> Result<ResponseOk<JsonProjectCi>, HttpError> {
    let auth_user = AuthUser::from_token(rqctx.context(), bearer_token).await?;
    let json = get_inner(rqctx.context(), path_params.into_inner(), &auth_user)
        .await
        .map_err(with_token_hint)?;
    Ok(Get::auth_response_ok(json))
}

async fn get_inner(
    context: &ApiContext,
    path_params: ProjCiParams,
    auth_user: &AuthUser,
) -> Result<JsonProjectCi, HttpError> {
    let query_project = is_allowed(context, &path_params.project, auth_user).await?;
    let access = auth_conn!(context, |conn| {
        QueryCiAccess::newest(conn, query_project.id)
            .map_err(resource_not_found_err!(CiAccess, query_project))?
            .filter(|access| {
                !matches!(
                    access.end_reason,
                    Some(CiAccessEnd::Removed | CiAccessEnd::Replaced)
                )
            })
            .map(|access| access.into_json(conn, context.github_actions.host()))
            .transpose()?
    });
    Ok(JsonProjectCi { access })
}

/// Give a repository CI access to a project
///
/// Let the GitHub Actions jobs of a repository send runs to the project with no key.
/// The repository is on the server's one GitHub, and the project has at most one.
/// If the project is linked to another repository, or gives another one CI access, the request must
/// ask to replace it.
/// An access that no job uses stops working after 7 days.
/// Requires `manage` permission on the project and a user session:
/// neither a user API key nor a deprecated user API token can give CI access.
/// A user session needs a sign-in within the last 10 minutes.
#[endpoint {
    method = PUT,
    path =  "/v0/projects/{project}/ci",
    tags = ["ci"]
}]
pub async fn proj_ci_put(
    rqctx: RequestContext<ApiContext>,
    bearer_token: BearerToken,
    path_params: Path<ProjCiParams>,
    body: TypedBody<JsonNewCiAccess>,
) -> Result<ResponseOk<JsonCiAccess>, HttpError> {
    let auth_user = AuthUser::from_token(rqctx.context(), bearer_token).await?;
    if !auth_user.is_session() {
        return Err(api_error(
            ErrorCode::SessionRequired,
            "Only a user session can give a repository CI access.",
        ));
    }
    auth_user.check_fresh_sign_in(rqctx.context())?;
    let json = put_inner(
        rqctx.context(),
        path_params.into_inner(),
        body.into_inner(),
        &auth_user,
    )
    .await
    .map_err(with_token_hint)?;
    Ok(Put::auth_response_ok(json))
}

async fn put_inner(
    context: &ApiContext,
    path_params: ProjCiParams,
    json_access: JsonNewCiAccess,
    auth_user: &AuthUser,
) -> Result<JsonCiAccess, HttpError> {
    let query_project = is_allowed(context, &path_params.project, auth_user).await?;
    context
        .rate_limiting
        .create_credential(auth_user.user.uuid)?;

    let issuer = match CiGrant::issuer(context).await? {
        Ok(issuer) => issuer,
        Err(reason) => return Err(no_grant(context, &json_access, reason)),
    };
    let mut approved = json_access;
    if approved.repository_id.is_none() || approved.owner_id.is_none() {
        let claims = QueryCiAccess::claims(
            auth_conn!(context),
            query_project.id,
            &issuer,
            &approved.repository,
        )
        .map_err(resource_not_found_err!(CiAccess, query_project))?;
        (approved.repository_id, approved.owner_id) = claims.unzip();
    }
    let grant = CiGrant::read(
        context,
        Some(query_project.id),
        auth_user.user.id,
        &approved,
    )
    .await?
    .map_err(|reason| no_grant(context, &approved, reason))?;

    let other = if approved.replace {
        OtherRepository::Replace
    } else {
        OtherRepository::Keep
    };
    let now = context.clock.now();
    write_transaction!(context, |conn| QueryCiAccess::grant(
        conn,
        query_project.id,
        &grant,
        other,
        now
    ))
    .map_err(resource_write_err!(CiAccess, query_project))?
    .map_err(|held| other_repository(&query_project, &grant.full_name, &held))?
    .into_json(auth_conn!(context), context.github_actions.host())
}

/// Remove a project's CI access
///
/// Stop the GitHub Actions jobs of the project's repository at once, if it has CI access.
/// Requires `manage` permission on the project and a user session:
/// neither a user API key nor a deprecated user API token can remove CI access.
#[endpoint {
    method = DELETE,
    path =  "/v0/projects/{project}/ci",
    tags = ["ci"]
}]
pub async fn proj_ci_delete(
    rqctx: RequestContext<ApiContext>,
    bearer_token: BearerToken,
    path_params: Path<ProjCiParams>,
) -> Result<ResponseDeleted, HttpError> {
    let auth_user = AuthUser::from_token(rqctx.context(), bearer_token).await?;
    if !auth_user.is_session() {
        return Err(api_error(
            ErrorCode::SessionRequired,
            "Only a user session can remove CI access.",
        ));
    }
    delete_inner(rqctx.context(), path_params.into_inner(), &auth_user)
        .await
        .map_err(with_token_hint)?;
    Ok(Delete::auth_response_deleted())
}

async fn delete_inner(
    context: &ApiContext,
    path_params: ProjCiParams,
    auth_user: &AuthUser,
) -> Result<(), HttpError> {
    let query_project = is_allowed(context, &path_params.project, auth_user).await?;
    let now = context.clock.now();
    QueryCiAccess::remove(write_conn!(context), query_project.id, now)
        .map_err(resource_conflict_err!(CiAccess, query_project))?;
    Ok(())
}

/// Why the server gives the approved repository no access, and what to do.
fn no_grant(context: &ApiContext, approved: &JsonNewCiAccess, reason: NoCiGrant) -> HttpError {
    let JsonNewCiAccess {
        repository,
        repository_id: _,
        owner_id: _,
        replace,
    } = approved;
    let host = context.github_actions.host();
    match reason {
        NoCiGrant::ConsoleUrlLocal => api_error(
            ErrorCode::CiConsoleUrlLocal,
            format!(
                "This server's `console.url` is ({}), an address of its own machine that other servers have too, so it cannot give a repository CI access. Set `console.url` in the server config to the address where people open the Bencher Console, and restart the API server. Until then, use an API key in CI.",
                context.console_url
            ),
        ),
        NoCiGrant::LicenseMissing => ApiContext::github_license_missing(host),
        NoCiGrant::GitHubUnreachable => api_error(
            ErrorCode::GitHubUnreachable,
            format!(
                "This server cannot read GitHub's signing keys or the repository ({repository}) from ({host}). Try again in a moment. If this server can never reach GitHub, use an API key in CI."
            ),
        ),
        // Whoever replaces the linked repository means another one.
        NoCiGrant::LinkedByAnotherName if !replace => api_error(
            ErrorCode::CiRepositoryUnreadable,
            format!(
                "GitHub at ({host}) shows this server no public repository ({repository}). The project is already linked to a GitHub repository, whose name may have changed since this page loaded. Reload Connections, and give CI access to the repository that it shows."
            ),
        ),
        NoCiGrant::LinkedByAnotherName | NoCiGrant::RepositoryUnreadable => api_error(
            ErrorCode::CiRepositoryUnreadable,
            format!(
                "GitHub at ({host}) shows this server no public repository ({repository}). If it is private, link it to the project with the GitHub App, or use an API key in CI."
            ),
        ),
        NoCiGrant::RepositoryMoved(full_name) => api_error(
            ErrorCode::CiRepositoryMoved,
            format!(
                "The GitHub repository ({repository}) is now ({full_name}), which has another owner. To give it CI access, give it to ({full_name}) by that name."
            ),
        ),
    }
}

/// The refusal of a grant for `repository` while another one holds the project.
fn other_repository(
    query_project: &QueryProject,
    repository: &GitHubRepositoryName,
    OtherRepositoryHeld { by, full_name }: &OtherRepositoryHeld,
) -> HttpError {
    let slug = &query_project.slug;
    let held = match by {
        HeldBy::Link => "is linked to",
        HeldBy::Access => "gives CI access to",
    };
    // A repository that was deleted and made again has its old name and another ID.
    let message = if full_name.names_same(repository) {
        format!(
            "Project ({slug}) {held} an earlier GitHub repository with the same name ({full_name}), so this one gets no CI access. To move the project to this one, press Change repository in the project's Connections."
        )
    } else {
        format!(
            "Project ({slug}) {held} the GitHub repository ({full_name}), so ({repository}) gets no CI access. To replace ({full_name}), press Change repository in the project's Connections."
        )
    };
    api_error(ErrorCode::CiRepositoryMismatch, message)
}
