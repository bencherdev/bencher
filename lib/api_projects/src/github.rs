#![cfg(feature = "plus")]

use bencher_endpoint::{
    CorsResponse, Delete, Endpoint, Get, Post, Put, ResponseAccepted, ResponseDeleted, ResponseOk,
    SecretBody, UntypedBody,
};
use bencher_github_client::{
    GitHubApp, GitHubClient, GitHubInstallationChange, GitHubInstallationPermission,
    GitHubRepository, GitHubWebhookError,
};
use bencher_json::{
    DateTime, GitHubRepositoryName, Jwt, ProjectResourceId, ResourceId,
    project::github::{
        JsonGitHubLinkUrls, JsonGitHubRepositories, JsonGitHubRepository, JsonLinkedRepository,
        JsonNewLinkedRepository, JsonProjectGitHub,
    },
    system::auth::JsonOAuth,
};
use bencher_rbac::project::Permission;
use bencher_schema::{
    HeaderMap, auth_conn,
    context::ApiContext,
    error::{
        ErrorCode, api_error, issue_error, resource_conflict_err, resource_not_found_err,
        with_token_hint,
    },
    model::{
        project::{
            QueryProject,
            ci_access::{OtherRepositoryHeld, QueryCiAccess},
            linked_repository::QueryLinkedRepository,
            project_setup::{
                Followed, ProjectRepository, QueryProjectSetup, SetupBefore, SetupLinks,
            },
        },
        user::auth::{AuthUser, BearerToken},
    },
    schema, write_transaction,
};
use bencher_token::GitHubStateClaims;
use diesel::{ExpressionMethods as _, QueryDsl as _, QueryResult, RunQueryDsl as _};
use dropshot::{HttpError, Path, Query, RequestContext, endpoint};
use schemars::JsonSchema;
use serde::Deserialize;
use slog::Logger;
use url::Url;

/// How long a trip to GitHub, and each grant it returns, lasts.
const GITHUB_TTL: u32 = 10 * 60;
/// The console's GitHub return page, which is also the app's first callback URL.
const GITHUB_RETURN_PATH: &str = "/console/github";
const NO_APP: &str = "This server has no GitHub App, so a project cannot link a GitHub repository.";
const SIGNATURE_HEADER: &str = "x-hub-signature-256";
const EVENT_HEADER: &str = "x-github-event";

#[derive(Deserialize, JsonSchema)]
pub struct ProjGitHubParams {
    /// The slug or UUID for a project.
    pub project: ProjectResourceId,
}

#[derive(Deserialize, JsonSchema)]
pub struct ProjGitHubUrlsQuery {
    /// If set to `true`, the link starts from the project's setup page, and the code exchange says so.
    pub setup: Option<bool>,
}

#[endpoint {
    method = OPTIONS,
    path =  "/v0/projects/{project}/github",
    tags = ["github"]
}]
pub async fn proj_github_options(
    _rqctx: RequestContext<ApiContext>,
    _path_params: Path<ProjGitHubParams>,
) -> Result<CorsResponse, HttpError> {
    Ok(Endpoint::cors(&[Get.into(), Put.into(), Delete.into()]))
}

/// View a project's linked repository
///
/// View the GitHub repository that Bencher posts a detached run's check and comment to,
/// if the project has one.
/// The user must have `manage` permissions for the project.
#[endpoint {
    method = GET,
    path =  "/v0/projects/{project}/github",
    tags = ["github"]
}]
pub async fn proj_github_get(
    rqctx: RequestContext<ApiContext>,
    bearer_token: BearerToken,
    path_params: Path<ProjGitHubParams>,
) -> Result<ResponseOk<JsonProjectGitHub>, HttpError> {
    let github_app = github_app(rqctx.context())?;
    let auth_user = AuthUser::from_token(rqctx.context(), bearer_token).await?;
    rqctx
        .context()
        .check_github_license(github_app.host())
        .await?;
    let json = get_inner(rqctx.context(), path_params.into_inner(), &auth_user)
        .await
        .map_err(with_token_hint)?;
    Ok(Get::auth_response_ok(json))
}

async fn get_inner(
    context: &ApiContext,
    path_params: ProjGitHubParams,
    auth_user: &AuthUser,
) -> Result<JsonProjectGitHub, HttpError> {
    let query_project = is_allowed(context, &path_params.project, auth_user).await?;
    let linked_repository = auth_conn!(context, |conn| {
        QueryLinkedRepository::get(conn, query_project.id)
            .map_err(resource_not_found_err!(LinkedRepository, query_project))?
            .map(|link| link.into_json(conn))
            .transpose()?
    });
    Ok(JsonProjectGitHub { linked_repository })
}

/// Link a repository to a project
///
/// Link the GitHub repository that a grant from the GitHub code exchange names.
/// The grant must be for this project and from this user, and it lasts ten minutes.
/// A project links at most one repository, so this replaces any link it had.
/// While the project gives another repository CI access, the link is refused.
/// A project with no URL takes the repository's URL on GitHub.
/// The user must have `manage` permissions for the project.
/// A user session needs a sign-in within the last 10 minutes.
#[endpoint {
    method = PUT,
    path =  "/v0/projects/{project}/github",
    tags = ["github"]
}]
pub async fn proj_github_put(
    rqctx: RequestContext<ApiContext>,
    bearer_token: BearerToken,
    path_params: Path<ProjGitHubParams>,
    body: SecretBody<JsonNewLinkedRepository>,
) -> Result<ResponseOk<JsonLinkedRepository>, HttpError> {
    let body = body.read(&rqctx).await?;
    let github_app = github_app(rqctx.context())?;
    let auth_user = AuthUser::from_token(rqctx.context(), bearer_token).await?;
    auth_user.check_fresh_sign_in(rqctx.context())?;
    rqctx
        .context()
        .check_github_license(github_app.host())
        .await?;
    let json = put_inner(
        rqctx.context(),
        github_app,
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
    github_app: &GitHubApp,
    path_params: ProjGitHubParams,
    json_link: JsonNewLinkedRepository,
    auth_user: &AuthUser,
) -> Result<JsonLinkedRepository, HttpError> {
    let query_project = is_allowed(context, &path_params.project, auth_user).await?;
    let now = context.clock.now();
    let grant = context
        .token_key
        .validate_github_grant(&json_link.grant, now)
        .map_err(|e| {
            api_error(
                ErrorCode::GitHubGrantInvalid,
                format!("The GitHub grant is not valid: {e}"),
            )
        })?;
    if grant.project != query_project.uuid {
        return Err(api_error(
            ErrorCode::GitHubGrantMismatch,
            "This GitHub grant is for another project.",
        ));
    }
    // The grant stands for its user's push access, which no other user may borrow.
    if grant.sub != auth_user.user.uuid {
        return Err(api_error(
            ErrorCode::GitHubGrantMismatch,
            "This GitHub grant is for another user.",
        ));
    }

    let repository_url = repository_url(github_app, &grant.full_name);
    let link = QueryLinkedRepository::connected(
        query_project.id,
        grant.installation,
        grant.repository,
        grant.full_name,
        auth_user.user.id,
        now,
    );
    let host = context.github_actions.host();
    let issuer = context.github_actions.issuer();
    let held: QueryResult<_> = write_transaction!(context, |conn| {
        let held =
            QueryCiAccess::held_by_other(conn, query_project.id, issuer, link.repository_id, now)?;
        if held.is_some() {
            return Ok(held);
        }
        // The link takes the place of what says which repository the setup is of
        let before = SetupBefore::read(conn, host, issuer, query_project.id, now)?;
        link.replace(conn)?;
        QueryCiAccess::prove_by(conn, &link, now)?;
        if let Some((before, linked)) = before.zip(ProjectRepository::of_link(host, &link)) {
            before.follow(conn, host, &linked, Followed::Link, now)?;
        }
        diesel::update(
            schema::project::table
                .filter(schema::project::id.eq(query_project.id))
                .filter(schema::project::url.is_null()),
        )
        .set((
            schema::project::url.eq(&repository_url),
            schema::project::modified.eq(now),
        ))
        .execute(conn)?;
        Ok(None)
    });
    let held = held.map_err(resource_conflict_err!(LinkedRepository, query_project))?;
    if let Some(held) = held {
        return Err(other_repository(&query_project, &link.full_name, &held));
    }
    context.commit_titles.fill(query_project.id);
    link.into_json(auth_conn!(context))
}

/// Unlink a project's repository
///
/// Remove the project's linked repository, if it has one.
/// The user must have `manage` permissions for the project.
#[endpoint {
    method = DELETE,
    path =  "/v0/projects/{project}/github",
    tags = ["github"]
}]
pub async fn proj_github_delete(
    rqctx: RequestContext<ApiContext>,
    bearer_token: BearerToken,
    path_params: Path<ProjGitHubParams>,
) -> Result<ResponseDeleted, HttpError> {
    // Unlinking only removes Bencher's own row, so a lapsed license never traps a link.
    github_app(rqctx.context())?;
    let auth_user = AuthUser::from_token(rqctx.context(), bearer_token).await?;
    delete_inner(rqctx.context(), path_params.into_inner(), &auth_user)
        .await
        .map_err(with_token_hint)?;
    Ok(Delete::auth_response_deleted())
}

async fn delete_inner(
    context: &ApiContext,
    path_params: ProjGitHubParams,
    auth_user: &AuthUser,
) -> Result<(), HttpError> {
    let query_project = is_allowed(context, &path_params.project, auth_user).await?;
    let now = context.clock.now();
    let host = context.github_actions.host();
    let deleted: QueryResult<_> = write_transaction!(context, |conn| {
        if let Some(link) = QueryLinkedRepository::get(conn, query_project.id)? {
            QueryProjectSetup::unlink(conn, host, &link, now)?;
        }
        QueryLinkedRepository::delete(conn, query_project.id)
    });
    deleted.map_err(resource_conflict_err!(LinkedRepository, query_project))?;
    Ok(())
}

#[endpoint {
    method = OPTIONS,
    path =  "/v0/projects/{project}/github/urls",
    tags = ["github"]
}]
pub async fn proj_github_urls_options(
    _rqctx: RequestContext<ApiContext>,
    _path_params: Path<ProjGitHubParams>,
    _query_params: Query<ProjGitHubUrlsQuery>,
) -> Result<CorsResponse, HttpError> {
    Ok(Endpoint::cors(&[Get.into()]))
}

/// Start linking a repository to a project
///
/// The GitHub pages that start a link: the authorize page, and the install page for a
/// repository whose owner has not installed the app yet.
/// Both carry a state for this project and this user, which lasts ten minutes.
/// The user must have `manage` permissions for the project.
#[endpoint {
    method = GET,
    path =  "/v0/projects/{project}/github/urls",
    tags = ["github"]
}]
pub async fn proj_github_urls_get(
    rqctx: RequestContext<ApiContext>,
    bearer_token: BearerToken,
    path_params: Path<ProjGitHubParams>,
    query_params: Query<ProjGitHubUrlsQuery>,
) -> Result<ResponseOk<JsonGitHubLinkUrls>, HttpError> {
    let (github_client, github_app) = github(rqctx.context())?;
    let auth_user = AuthUser::from_token(rqctx.context(), bearer_token).await?;
    rqctx
        .context()
        .check_github_license(github_app.host())
        .await?;
    let json = urls_inner(
        rqctx.context(),
        github_client,
        github_app,
        path_params.into_inner(),
        query_params.into_inner(),
        &auth_user,
    )
    .await
    .map_err(with_token_hint)?;
    Ok(Get::auth_response_ok(json))
}

async fn urls_inner(
    context: &ApiContext,
    github_client: &GitHubClient,
    github_app: &GitHubApp,
    path_params: ProjGitHubParams,
    query_params: ProjGitHubUrlsQuery,
    auth_user: &AuthUser,
) -> Result<JsonGitHubLinkUrls, HttpError> {
    let query_project = is_allowed(context, &path_params.project, auth_user).await?;
    let state = context
        .token_key
        .new_github_state(
            context.clock.now(),
            GITHUB_TTL,
            auth_user.user.uuid,
            query_project.uuid,
            query_params.setup.unwrap_or_default(),
        )
        .map_err(|e| {
            issue_error(
                "Failed to create a GitHub link state",
                &format!(
                    "Failed to create a GitHub link state for project ({}).",
                    query_project.uuid
                ),
                e,
            )
        })?;
    Ok(JsonGitHubLinkUrls {
        install: github_app.install_url(&state),
        authorize: github_client.auth_url_with_redirect(state, return_url(context)?),
    })
}

#[endpoint {
    method = OPTIONS,
    path =  "/v0/github/exchange",
    tags = ["github"]
}]
pub async fn github_exchange_options(
    _rqctx: RequestContext<ApiContext>,
) -> Result<CorsResponse, HttpError> {
    Ok(Endpoint::cors(&[Post.into()]))
}

/// Exchange a GitHub code for repositories to link
///
/// Exchange the code that GitHub sent back with a link state for every repository the user can
/// push to, in every installation of the app the user can see.
/// Each repository whose installation has granted the app checks write, pull requests write, and
/// contents read comes with a grant to link it, which lasts ten minutes.
/// Each repository also says what a link to it would do to the project's setup.
/// The state must be from this user, and the user must have `manage` permissions for its project.
#[endpoint {
    method = POST,
    path =  "/v0/github/exchange",
    tags = ["github"]
}]
pub async fn github_exchange_post(
    rqctx: RequestContext<ApiContext>,
    bearer_token: BearerToken,
    body: SecretBody<JsonOAuth>,
) -> Result<ResponseOk<JsonGitHubRepositories>, HttpError> {
    let body = body.read(&rqctx).await?;
    let (github_client, github_app) = github(rqctx.context())?;
    let auth_user = AuthUser::from_token(rqctx.context(), bearer_token).await?;
    rqctx
        .context()
        .check_github_license(github_app.host())
        .await?;
    let json = exchange_inner(
        rqctx.context(),
        github_client,
        body.into_inner(),
        &auth_user,
    )
    .await
    .map_err(with_token_hint)?;
    Ok(Post::auth_response_ok(json))
}

async fn exchange_inner(
    context: &ApiContext,
    github_client: &GitHubClient,
    json_oauth: JsonOAuth,
    auth_user: &AuthUser,
) -> Result<JsonGitHubRepositories, HttpError> {
    let now = context.clock.now();
    let state = link_state(context, &json_oauth.state, auth_user, now)?;
    let query_project = is_allowed(context, &ResourceId::Uuid(state.project), auth_user).await?;

    // A code is good for one exchange, so a failure is the client's to start over, not to retry.
    let read = github_client
        .oauth_repositories(json_oauth.code, return_url(context)?)
        .await
        .map_err(|e| {
            api_error(
                ErrorCode::GitHubRepositoriesUnreadable,
                format!("Failed to read your GitHub repositories: {e}"),
            )
        })?;
    let actions = &context.github_actions;
    let (host, issuer) = (actions.host(), actions.issuer());
    let links = SetupLinks::read(auth_conn!(context), host, issuer, query_project.id, now)
        .map_err(|e| {
            issue_error(
                "Failed to read the setup of a project",
                &format!(
                    "Failed to read the setup of project ({}).",
                    query_project.uuid
                ),
                e,
            )
        })?;
    let repositories = read
        .into_iter()
        .map(
            |GitHubRepository {
                 installation,
                 installation_url,
                 permission,
                 id,
                 full_name,
             }| {
                let link = links.link(host, issuer, id, &full_name);
                let grant = if permission == GitHubInstallationPermission::Granted {
                    let grant = context
                        .token_key
                        .new_github_grant(
                            now,
                            GITHUB_TTL,
                            &state,
                            installation,
                            id,
                            full_name.clone(),
                        )
                        .map_err(|e| {
                            issue_error(
                                "Failed to create a GitHub grant",
                                &format!(
                                    "Failed to create a GitHub grant for project ({}).",
                                    query_project.uuid
                                ),
                                e,
                            )
                        })?;
                    Some(grant)
                } else {
                    None
                };
                Ok(JsonGitHubRepository {
                    full_name,
                    installation,
                    installation_url,
                    permission,
                    grant,
                    link,
                })
            },
        )
        .collect::<Result<_, HttpError>>()?;

    Ok(JsonGitHubRepositories {
        project: query_project.slug,
        setup: state.setup,
        repositories,
    })
}

/// Receive a GitHub App webhook delivery
///
/// GitHub sends the app's installation events here, signed with the app's webhook secret.
/// A server without the app accepts and ignores every delivery.
#[endpoint {
    method = POST,
    path =  "/v0/github/webhook",
    unpublished = true,
}]
pub async fn github_webhook_post(
    rqctx: RequestContext<ApiContext>,
    body: UntypedBody,
) -> Result<ResponseAccepted<()>, HttpError> {
    let body = body.read(&rqctx).await?;
    webhook_inner(
        &rqctx.log,
        rqctx.context(),
        rqctx.request.headers(),
        body.as_bytes(),
    )
    .await?;
    Ok(Post::pub_response_accepted(()))
}

async fn webhook_inner(
    log: &Logger,
    context: &ApiContext,
    headers: &HeaderMap,
    body: &[u8],
) -> Result<(), HttpError> {
    let Some(github_app) = &context.github_app else {
        return Ok(());
    };
    let header = |name| headers.get(name).and_then(|value| value.to_str().ok());
    let change = github_app
        .webhook(header(SIGNATURE_HEADER), header(EVENT_HEADER), body)
        .map_err(|e| match e {
            GitHubWebhookError::Signature => {
                #[cfg(feature = "otel")]
                bencher_otel::ApiMeter::increment(bencher_otel::ApiCounter::GitHubWebhookRefused);
                api_error(ErrorCode::WebhookSignatureInvalid, e)
            },
            GitHubWebhookError::Json(_) => api_error(ErrorCode::WebhookPayloadInvalid, e),
        })?;
    if let Some(change) = change {
        let now = context.clock.now();
        write_transaction!(context, |conn| QueryLinkedRepository::apply(
            conn, &change, now
        ))
        .map_err(|e| {
            issue_error(
                "Failed to apply a GitHub webhook delivery",
                &format!("Failed to apply a GitHub webhook delivery ({change:?})."),
                e,
            )
        })?;
        fill_reconnected(log, context, &change).await;
    }
    Ok(())
}

/// Fill the commit titles of every link that a delivery may have connected. The delivery has
/// already applied, so a failure here only logs.
async fn fill_reconnected(log: &Logger, context: &ApiContext, change: &GitHubInstallationChange) {
    let (GitHubInstallationChange::Added { installation, .. }
    | GitHubInstallationChange::Unsuspended { installation, .. }) = change
    else {
        return;
    };
    let mut conn = match context.database.get_auth_conn().await {
        Ok(conn) => conn,
        Err(e) => {
            slog::error!(log, "Failed to get a connection to fill commit titles"; "installation" => %installation, "error" => %e);
            return;
        },
    };
    match QueryLinkedRepository::connected_in(&mut conn, *installation) {
        Ok(projects) => {
            for project_id in projects {
                context.commit_titles.fill(project_id);
            }
        },
        Err(e) => {
            slog::error!(log, "Failed to read the links to fill with commit titles"; "installation" => %installation, "error" => %e);
        },
    }
}

/// The app, or a refusal from a server that serves no link endpoints without one. The refusal
/// goes out without `with_token_hint`, since no token would change it.
fn github_app(context: &ApiContext) -> Result<&GitHubApp, HttpError> {
    context
        .github_app
        .as_deref()
        .ok_or_else(|| api_error(ErrorCode::GitHubNotConfigured, NO_APP))
}

fn github(context: &ApiContext) -> Result<(&GitHubClient, &GitHubApp), HttpError> {
    let github_app = github_app(context)?;
    let github_client = context
        .github_client
        .as_ref()
        .ok_or_else(|| api_error(ErrorCode::GitHubNotConfigured, NO_APP))?;
    Ok((github_client, github_app))
}

/// The claims of a trip to GitHub that the user started within the last ten minutes.
pub(crate) fn link_state(
    context: &ApiContext,
    state: &Jwt,
    auth_user: &AuthUser,
    now: DateTime,
) -> Result<GitHubStateClaims, HttpError> {
    let claims = context
        .token_key
        .validate_github_state(state, now)
        .map_err(|e| {
            api_error(
                ErrorCode::GitHubGrantInvalid,
                format!("The GitHub link state is not valid: {e}"),
            )
        })?;
    if claims.sub == auth_user.user.uuid {
        Ok(claims)
    } else {
        Err(api_error(
            ErrorCode::GitHubGrantMismatch,
            "This GitHub link was started by another user.",
        ))
    }
}

/// The project, if the user may change its settings.
pub(crate) async fn is_allowed(
    context: &ApiContext,
    project: &ProjectResourceId,
    auth_user: &AuthUser,
) -> Result<QueryProject, HttpError> {
    QueryProject::is_allowed(
        auth_conn!(context),
        &context.rbac,
        project,
        auth_user,
        Permission::Manage,
    )
}

/// The refusal of a link to `repository` while the project gives another one CI access.
fn other_repository(
    query_project: &QueryProject,
    repository: &GitHubRepositoryName,
    OtherRepositoryHeld { by: _, full_name }: &OtherRepositoryHeld,
) -> HttpError {
    let slug = &query_project.slug;
    // A repository that was deleted and made again has its old name and another ID.
    let message = if full_name.names_same(repository) {
        format!(
            "Project ({slug}) gives CI access to an earlier GitHub repository with the same name ({full_name}), so it cannot link this one. Remove the CI access in the project's Connections, and then link this one."
        )
    } else {
        format!(
            "Project ({slug}) gives CI access to the GitHub repository ({full_name}), so it cannot link ({repository}). Remove the CI access in the project's Connections, or link ({full_name})."
        )
    };
    api_error(ErrorCode::CiRepositoryMismatch, message)
}

fn repository_url(github_app: &GitHubApp, full_name: &GitHubRepositoryName) -> bencher_json::Url {
    github_app.host().repository(full_name).into()
}

fn return_url(context: &ApiContext) -> Result<Url, HttpError> {
    context.console_url.join(GITHUB_RETURN_PATH).map_err(|e| {
        issue_error(
            "Failed to build the GitHub return URL",
            &format!(
                "Failed to build the GitHub return URL from ({}).",
                context.console_url
            ),
            e,
        )
    })
}
