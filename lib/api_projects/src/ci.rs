#![cfg(feature = "plus")]

use bencher_endpoint::{
    CorsResponse, Delete, Endpoint, Get, Post, Put, ResponseCreated, ResponseDeleted, ResponseOk,
    SecretBody, TypedBody,
};
use bencher_github_client::{GitHubActionsClaims, GitHubActionsError};
use bencher_json::{
    CiToken, DateTime, GitHubActionsIssuer, GitHubOwnerId, GitHubRepositoryId,
    GitHubRepositoryName, ProjectResourceId,
    project::ci::{
        CiAccessEnd, JsonCiAccess, JsonCiTokenCreated, JsonNewCiAccess, JsonNewCiToken,
        JsonProjectCi,
    },
};
use bencher_schema::{
    auth_conn,
    context::{ApiContext, DbConnection},
    error::{
        BencherResource, ErrorCode, api_error, is_not_found, issue_error, resource_conflict_err,
        resource_not_found_err, resource_write_err, with_token_hint,
    },
    model::{
        project::{
            ProjectId, QueryProject,
            ci_access::{
                CiGrant, CiGrantRead, GitHubRepositoryNow, HeldBy, NoCiGrant, NoCiToken,
                OtherRepository, OtherRepositoryHeld, QueryCiAccess, is_loopback,
            },
            project_setup::{Followed, ProjectRepository, QueryProjectSetup, Refused, SetupBefore},
        },
        stored_json::StoredJson,
        user::auth::{AuthUser, BearerToken},
    },
    public_conn, write_conn, write_transaction,
};
use diesel::QueryResult;
use dropshot::{HttpError, Path, RequestContext, endpoint};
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
    let body = body.read(&rqctx).await?;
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
        let claims = auth_conn!(context, |conn| claims(
            conn,
            context,
            &query_project,
            &issuer,
            &approved.repository,
            context.clock.now()
        ))
        .map_err(resource_not_found_err!(CiAccess, query_project))?;
        (approved.repository_id, approved.owner_id) = claims.unzip();
    }
    let read = CiGrant::read(context, Some(query_project.id), &auth_user.user, &approved).await?;
    if let Err(NoCiGrant::RepositoryMoved(repository)) = &read {
        // The person's next press is by this name
        let actions = &context.github_actions;
        let now = context.clock.now();
        write_transaction!(context, |conn| QueryProjectSetup::rename(
            conn,
            actions.host(),
            actions.issuer(),
            query_project.id,
            repository,
            Some(&approved.repository),
            now
        ))
        .map_err(resource_write_err!(CiAccess, query_project))?;
    }
    let CiGrantRead {
        grant,
        is_answered: _,
    } = read.map_err(|reason| no_grant(context, &approved, reason))?;

    let other = if approved.replace {
        OtherRepository::Replace
    } else {
        OtherRepository::Keep
    };
    let now = context.clock.now();
    write_transaction!(context, |conn| give(
        conn,
        context,
        query_project.id,
        &grant,
        &approved.repository,
        other,
        now
    ))
    .map_err(resource_write_err!(CiAccess, query_project))?
    .map_err(|held| other_repository(&query_project, &grant.full_name, &held))?
    .into_json(auth_conn!(context), context.github_actions.host())
}

/// Both IDs of the repository with this name, as the project's rows have them: as an approval said
/// of the repository that waits, or else as the newest access had them, for the new name that a job
/// has shown and for its own. They are claims, as in a request.
fn claims(
    conn: &mut DbConnection,
    context: &ApiContext,
    query_project: &QueryProject,
    issuer: &GitHubActionsIssuer,
    name: &GitHubRepositoryName,
    now: DateTime,
) -> QueryResult<Option<(GitHubRepositoryId, GitHubOwnerId)>> {
    if let Some(setup) = QueryProjectSetup::find(conn, query_project.id)? {
        let wanted = setup
            .wanted
            .as_ref()
            .and_then(|StoredJson(wanted)| wanted.ids(context.github_actions.host(), name));
        if wanted.is_some() {
            return Ok(wanted);
        }
        // Before any older access that had this name, which can be another repository's
        if let Some(access) = QueryCiAccess::newest(conn, query_project.id)?
            && setup
                .renamed(&access, now)
                .is_some_and(|renamed| renamed.names_same(name))
        {
            return Ok(Some((access.repository_id, access.owner_id)));
        }
    }
    QueryCiAccess::claims(conn, query_project.id, issuer, name)
}

/// Give the repository, which the person `approved` by this name, access, and let the project's setup
/// follow it, if it has one.
fn give(
    conn: &mut DbConnection,
    context: &ApiContext,
    project_id: ProjectId,
    grant: &CiGrant,
    approved: &GitHubRepositoryName,
    other: OtherRepository,
    now: DateTime,
) -> QueryResult<Result<QueryCiAccess, OtherRepositoryHeld>> {
    let actions = &context.github_actions;
    let host = actions.host();
    // The grant can end the access that knows the ID of the setup's repository
    let before = SetupBefore::read(conn, host, actions.issuer(), project_id, now)?;
    let granted = QueryCiAccess::grant(conn, project_id, grant, other, now)?;
    if granted.is_ok()
        && let Some((before, repository)) = before.zip(ProjectRepository::of_grant(host, grant))
    {
        before.follow(conn, host, &repository, Followed::Grant { approved }, now)?;
    }
    Ok(granted)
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

#[endpoint {
    method = OPTIONS,
    path =  "/v0/projects/{project}/ci/tokens",
    tags = ["ci"]
}]
pub async fn proj_ci_tokens_options(
    _rqctx: RequestContext<ApiContext>,
    _path_params: Path<ProjCiParams>,
) -> Result<CorsResponse, HttpError> {
    Ok(Endpoint::cors(&[Post.into()]))
}

/// Create a CI token for a project
///
/// Exchange the OIDC token of a GitHub Actions job for a CI token.
/// The job's repository must have CI access to the project.
/// The CI token works for 15 minutes, for this project alone, and stops at once when the CI access
/// ends.
/// The request needs no other credential.
#[endpoint {
    method = POST,
    path =  "/v0/projects/{project}/ci/tokens",
    tags = ["ci"]
}]
pub async fn proj_ci_token_post(
    rqctx: RequestContext<ApiContext>,
    path_params: Path<ProjCiParams>,
    body: SecretBody<JsonNewCiToken>,
) -> Result<ResponseCreated<JsonCiTokenCreated>, HttpError> {
    let body = body.read(&rqctx).await?;
    let context = rqctx.context();
    if let Some(remote_ip) = context.remote_ip(&rqctx.log, rqctx.request.headers()) {
        context.rate_limiting.public_request(remote_ip)?;
    }
    let ProjCiParams { project } = path_params.into_inner();
    let json = token_post_inner(context, &project, body.into_inner()).await?;
    Ok(Post::pub_response_created(json))
}

async fn token_post_inner(
    context: &ApiContext,
    project: &ProjectResourceId,
    json_token: JsonNewCiToken,
) -> Result<JsonCiTokenCreated, HttpError> {
    match exchange(context, project, json_token).await {
        Ok(json) => {
            #[cfg(feature = "otel")]
            bencher_otel::ApiMeter::increment(bencher_otel::ApiCounter::CiTokenCreate);
            Ok(json)
        },
        Err(ExchangeError::Refused { reason, job }) => {
            #[cfg(feature = "otel")]
            bencher_otel::ApiMeter::increment(bencher_otel::ApiCounter::CiTokenRefused(
                (&reason).into(),
            ));
            let error = no_token(context, project, reason);
            if let Some((project_id, job)) = job.as_deref() {
                let refused = Refused::Exchange { job };
                QueryProjectSetup::refuse(context, *project_id, refused, &error).await;
            }
            Err(error)
        },
        Err(ExchangeError::Failed(error)) => Err(error),
    }
}

/// Why an exchange gave no token.
enum ExchangeError {
    Refused {
        reason: NoCiToken,
        /// The job, once GitHub's signature has said whose it is, and the project that it named.
        job: Option<Box<(ProjectId, GitHubActionsClaims)>>,
    },
    Failed(HttpError),
}

impl From<NoCiToken> for ExchangeError {
    fn from(reason: NoCiToken) -> Self {
        Self::Refused { reason, job: None }
    }
}

impl From<HttpError> for ExchangeError {
    fn from(error: HttpError) -> Self {
        Self::Failed(error)
    }
}

async fn exchange(
    context: &ApiContext,
    project: &ProjectResourceId,
    JsonNewCiToken { token }: JsonNewCiToken,
) -> Result<JsonCiTokenCreated, ExchangeError> {
    // A project that does not exist is answered as one that gives no access.
    let query_project = QueryProject::from_resource_id(public_conn!(context), project)
        .map(Some)
        .or_else(|error| {
            if is_not_found(&error) {
                Ok(None)
            } else {
                Err(error)
            }
        })?;
    // Asked first, so a run that needs no credential never fails for want of one.
    if let Some(query_project) = &query_project
        && query_project.is_public()
        && !query_project
            .organization(public_conn!(context))?
            .is_claimed(public_conn!(context))?
    {
        return Err(NoCiToken::Unclaimed.into());
    }

    let now = context.clock.now();
    let token = token.ok_or(NoCiToken::TokenMissing)?;
    let job = context
        .github_actions
        .verify(now, &context.console_url, &token)
        .await
        .map_err(NoCiToken::TokenRefused)?;
    context.rate_limiting.ci_exchange(job.repository_id)?;

    let project_id = query_project.as_ref().map(|project| project.id);
    exchange_job(context, project, query_project, &job, now)
        .await
        .map_err(|error| match error {
            ExchangeError::Refused { reason, job: _ } => ExchangeError::Refused {
                reason,
                job: project_id.map(|project_id| Box::new((project_id, job))),
            },
            failed @ ExchangeError::Failed(_) => failed,
        })
}

/// Give the job, whose token GitHub signed, a CI token of the project.
async fn exchange_job(
    context: &ApiContext,
    project: &ProjectResourceId,
    query_project: Option<QueryProject>,
    job: &GitHubActionsClaims,
    now: DateTime,
) -> Result<JsonCiTokenCreated, ExchangeError> {
    let actions = &context.github_actions;
    let issuer = actions.issuer();
    if is_loopback(&context.console_url) {
        return Err(NoCiToken::ConsoleUrlLocal.into());
    }
    let query_project = query_project.ok_or_else(|| NoCiToken::not_found(job))?;
    // A read that fails is no refusal, which a job would take for a project with no CI access.
    let failed = |e| {
        issue_error(
            "Failed to query a CI access",
            &format!("Failed to query the CI access of project ({project})"),
            e,
        )
    };
    let access = QueryCiAccess::live_of(
        public_conn!(context),
        query_project.id,
        issuer,
        job.repository_id,
        now,
    )
    .map_err(failed)?
    .ok_or_else(|| NoCiToken::not_found(job))?;
    if !context.has_github_license(actions.host()).await? {
        return Err(NoCiToken::LicenseMissing.into());
    }
    // Only a new owner is a refusal that writes. The rest leave the writer alone.
    let refusal = access
        .refusal(public_conn!(context), job)
        .map_err(failed)?
        .filter(|refusal| !matches!(refusal, NoCiToken::OwnerChanged(_)));
    if let Some(refusal) = refusal {
        return Err(refusal.into());
    }

    let token = CiToken::generate();
    let expiration = write_transaction!(context, |conn| QueryCiAccess::exchange(
        conn,
        actions.host(),
        query_project.id,
        issuer,
        job,
        &token,
        now
    ))
    .map_err(resource_write_err!(CiAccess, query_project))??;
    Ok(JsonCiTokenCreated {
        token,
        creation: now,
        expiration,
    })
}

/// Why the server gives a job no token for `project`, and what to do. A project that does not exist
/// gets the words of one that gives no access.
fn no_token(context: &ApiContext, project: &ProjectResourceId, reason: NoCiToken) -> HttpError {
    let host = context.github_actions.host();
    match reason {
        NoCiToken::Unclaimed => api_error(
            ErrorCode::CiAccessUnclaimed,
            format!(
                "Project ({project}) is public and not claimed, so a run needs no credential. Send it without one."
            ),
        ),
        NoCiToken::TokenMissing => api_error(
            ErrorCode::OidcTokenInvalid,
            format!(
                "The job sent no token from GitHub, so project ({project}) cannot tell its repository. Give the job the `id-token: write` permission, or use an API key."
            ),
        ),
        NoCiToken::TokenRefused(error) => token_refused(context, &error),
        NoCiToken::ConsoleUrlLocal => api_error(
            ErrorCode::NotFound(BencherResource::CiAccess),
            format!(
                "This server's `console.url` is ({}), an address of its own machine that other servers have too, so no repository has CI access here. Set `console.url` in the server config to the address where people open the Bencher Console, and restart the API server. Until then, use an API key in CI.",
                context.console_url
            ),
        ),
        NoCiToken::NotFound {
            repository,
            repository_id,
        } => api_error(
            ErrorCode::NotFound(BencherResource::CiAccess),
            format!(
                "Project ({project}) gives the GitHub repository ({repository}) with ID ({repository_id}) no CI access, or there is no such project. Check the project's name, and give the repository CI access in the project's Connections in the Bencher Console, or use an API key in CI."
            ),
        ),
        NoCiToken::LicenseMissing => ApiContext::github_license_missing(host),
        NoCiToken::EventRefused(event) => api_error(
            ErrorCode::CiEventRefused,
            format!(
                "The event ({event}) that started this job can come from someone who cannot write to the repository, so the job gets no CI token. To track a pull request from a fork, run the benchmarks and send their results in 2 workflows: https://bencher.dev/docs/guides/github-actions/#pull-requests-from-forks"
            ),
        ),
        NoCiToken::OwnerChanged(repository) => api_error(
            ErrorCode::CiAccessOwnerChanged,
            format!(
                "The GitHub repository ({repository}) has another owner than when it got CI access to project ({project}), so the access has ended. Give the repository CI access again in the project's Connections in the Bencher Console."
            ),
        ),
        NoCiToken::NameMismatch {
            approved,
            repository,
        } => api_error(
            ErrorCode::CiAccessNameMismatch,
            format!(
                "Project ({project}) gives CI access to the GitHub repository ({approved}), and this job runs in ({repository}). If ({approved}) has a new name, press Grant CI access in the project's Connections in the Bencher Console, which shows the new name. If it has no such button, link the repository there."
            ),
        ),
        NoCiToken::Suspended => api_error(
            ErrorCode::CiAccessSuspended,
            format!(
                "The GitHub App of the repository that is linked to project ({project}) is suspended. Restore it in the settings of the app's installation on GitHub, and run the job again."
            ),
        ),
    }
}

/// The refusal of a token from GitHub, which names the check that failed and never the token.
fn token_refused(context: &ApiContext, error: &GitHubActionsError) -> HttpError {
    match error {
        GitHubActionsError::Issuer(issuer) => api_error(
            ErrorCode::OidcIssuerRefused,
            format!(
                "The job's token is not from the GitHub that this server trusts, whose tokens name ({issuer}) as their issuer."
            ),
        ),
        GitHubActionsError::KeySet(_) => api_error(
            ErrorCode::GitHubUnreachable,
            format!(
                "This server cannot read GitHub's signing keys from ({host}), so it cannot check the job's token. Try again in a moment. If this server can never reach GitHub, use an API key in CI.",
                host = context.github_actions.host()
            ),
        ),
        GitHubActionsError::Header(_)
        | GitHubActionsError::Algorithm
        | GitHubActionsError::KeyId
        | GitHubActionsError::UnknownKey
        | GitHubActionsError::Signature
        | GitHubActionsError::Claims(_)
        | GitHubActionsError::Audience(_)
        | GitHubActionsError::Expired
        | GitHubActionsError::NotYetValid => api_error(
            ErrorCode::OidcTokenInvalid,
            format!("The job's token from GitHub is not valid: {error}"),
        ),
    }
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
        NoCiGrant::LinkedByAnotherName | NoCiGrant::RepositoryUnreadable => {
            let fix = if context.github_app.is_some() {
                "link it to the project with the GitHub App, or use an API key in CI"
            } else {
                "use an API key in CI"
            };
            api_error(
                ErrorCode::CiRepositoryUnreadable,
                format!(
                    "GitHub at ({host}) shows this server no public repository ({repository}). If it is private, {fix}."
                ),
            )
        },
        NoCiGrant::RepositoryMoved(GitHubRepositoryNow { full_name, .. }) => api_error(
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
