#![cfg(feature = "plus")]

use bencher_endpoint::{
    CorsResponse, Endpoint, Get, Patch, Post, ResponseAccepted, ResponseCreated, ResponseOk,
    SecretBody, TypedBody,
};
use bencher_json::{
    Architecture, DateTime, GitHubRepositoryId, JsonNewProjectKey, JsonProjectKeyCreated,
    OperatingSystem, PlanLevel, ProjectResourceId, ProjectSlug, RepositoryUrl, Timeout, UserUuid,
    project::{
        github::JsonNewInstallRequest,
        setup::{
            JsonProjectSetup, JsonProjectSteps, JsonSetupBareMetal, JsonSetupPlan,
            JsonSetupSummary, JsonSetups, JsonUpdateProjectSetup,
        },
    },
};
use bencher_rbac::project::Permission;
use bencher_schema::{
    auth_conn,
    context::{ApiContext, DbConnection},
    error::{
        BencherResource, ErrorCode, api_error, issue_error, resource_not_found_error,
        with_token_hint,
    },
    model::{
        organization::plan::{QueryPlan, billing_unavailable, in_time},
        project::{
            QueryProject,
            ci_access::{CiGrant, QueryCiAccess},
            key::InsertProjectKey,
            project_setup::{
                ManagedProjects, ProjectRepository, QueryProjectSetup, SetupSender, github_name,
                read_repository,
            },
            setup_steps::SetupStepsReader,
        },
        spec::QuerySpec,
        stored_json::StoredJson,
        user::auth::{AuthUser, BearerToken},
    },
    write_transaction,
};
use dropshot::{
    ApiDescription, ApiDescriptionRegisterError, HttpError, Path, Query, RequestContext, endpoint,
};
use schemars::JsonSchema;
use serde::Deserialize;
use url::Url;

use crate::{
    github::{is_allowed, link_state},
    keys::{key_creator, key_project},
};

/// The most setups in a list.
const MAX_SETUPS: usize = 64;
/// How many jobs of an organization on Free run at once.
const FREE_JOBS: u32 = 1;
/// The platform of an `x86_64` Linux image, as Docker names it.
const LINUX_AMD64: &str = "linux/amd64";
const SETUP: &str = "Failed to view the setup of a project";
const CLOSE: &str = "Failed to close or reopen the setup steps of a project";
const KEY: &str = "Failed to create the key of a setup";
/// The name of the setup's key, which is that of the secret and the variable that CI has it in.
const KEY_NAME: &str = "BENCHER_API_KEY";
const INSTALL_REQUEST: &str = "Failed to record a request for the GitHub App";

pub(super) fn register(
    api_description: &mut ApiDescription<ApiContext>,
    http_options: bool,
) -> Result<(), ApiDescriptionRegisterError> {
    if http_options {
        api_description.register(proj_setup_options)?;
        api_description.register(proj_setup_steps_options)?;
        api_description.register(proj_setup_key_options)?;
        api_description.register(proj_setup_install_request_options)?;
        api_description.register(setups_options)?;
    }
    api_description.register(proj_setup_get)?;
    api_description.register(proj_setup_patch)?;
    api_description.register(proj_setup_steps_get)?;
    api_description.register(proj_setup_key_post)?;
    api_description.register(proj_setup_install_request_post)?;
    api_description.register(setups_get)?;
    Ok(())
}

#[derive(Deserialize, JsonSchema)]
pub struct ProjSetupParams {
    /// The slug or UUID for a project.
    pub project: ProjectResourceId,
}

#[derive(Deserialize, JsonSchema)]
pub struct ProjSetupQuery {
    /// The caller's own repository, such as `https://github.com/acme/widgets`.
    pub repository: Option<RepositoryUrl>,
    /// The ID of the caller's repository on GitHub, if it is on the server's GitHub. Without it, the
    /// server asks GitHub for the ID.
    pub repository_id: Option<GitHubRepositoryId>,
}

#[derive(Deserialize, JsonSchema)]
pub struct SetupsQuery {
    /// The caller's own repository, such as `https://github.com/acme/widgets`.
    pub repository: RepositoryUrl,
    /// The ID of the caller's repository on GitHub, if it is on the server's GitHub. Without it, the
    /// server asks GitHub for the ID.
    pub repository_id: Option<GitHubRepositoryId>,
}

#[endpoint {
    method = OPTIONS,
    path =  "/v0/projects/{project}/setup",
    tags = ["setup"]
}]
pub async fn proj_setup_options(
    _rqctx: RequestContext<ApiContext>,
    _path_params: Path<ProjSetupParams>,
    _query_params: Query<ProjSetupQuery>,
) -> Result<CorsResponse, HttpError> {
    Ok(Endpoint::cors(&[Get.into(), Patch.into()]))
}

/// View a project's setup
///
/// View what a person approved when they set the project up from a repository, with the plan, the
/// CI access, and what a bare metal run needs.
/// With the caller's own repository, the answer says how it stands to the project.
/// The user must have `manage` permissions for the project.
#[endpoint {
    method = GET,
    path =  "/v0/projects/{project}/setup",
    tags = ["setup"]
}]
pub async fn proj_setup_get(
    rqctx: RequestContext<ApiContext>,
    bearer_token: BearerToken,
    path_params: Path<ProjSetupParams>,
    query_params: Query<ProjSetupQuery>,
) -> Result<ResponseOk<JsonProjectSetup>, HttpError> {
    let auth_user = AuthUser::from_token(rqctx.context(), bearer_token).await?;
    let json = get_one_inner(
        rqctx.context(),
        path_params.into_inner(),
        query_params.into_inner(),
        &auth_user,
    )
    .await
    .map_err(with_token_hint)?;
    Ok(Get::auth_response_ok(json))
}

async fn get_one_inner(
    context: &ApiContext,
    ProjSetupParams { project }: ProjSetupParams,
    ProjSetupQuery {
        repository,
        repository_id,
    }: ProjSetupQuery,
    auth_user: &AuthUser,
) -> Result<JsonProjectSetup, HttpError> {
    let query_project = is_allowed(context, &project, auth_user).await?;
    let query_setup = QueryProjectSetup::get(auth_conn!(context), query_project.id)
        .map_err(failed)?
        .ok_or_else(|| no_setup(&project))?;
    QueryProjectSetup::note(context, query_project.id, SetupSender::of_user(auth_user)).await;

    let now = context.clock.now();
    let caller = if let Some(repository) = repository {
        let reader = auth_user.user.uuid;
        Some(caller_repository(context, reader, repository, repository_id, now).await)
    } else {
        None
    };
    let issuer = CiGrant::issuer(context).await?.ok();
    let slug = query_project.slug.clone();
    let url = setup_url(context, &slug)?;
    let github = &context.github_actions;
    let host = github.host();
    let (json, query_plan) = auth_conn!(context, |conn| {
        let named = ProjectRepository::of(conn, host, github.issuer(), query_project.id, now)
            .map_err(failed)?;
        let (lookup, own) = if let Some(caller) = caller {
            let managed = managed(conn, context, auth_user)?;
            let lookup = query_setup
                .lookup(conn, host, github.issuer(), &managed, &caller, now)
                .map_err(failed)?;
            let own = caller
                .known_to(conn, host, github.issuer(), query_project.id, now)
                .map_err(failed)?;
            (Some(lookup), Some(own))
        } else {
            (None, named.clone())
        };
        let linking = context.github_linking(conn)?;
        let ci = QueryCiAccess::setup(
            conn,
            query_project.id,
            own.and_then(|repository| repository.to_setup_repository(host))
                .as_ref(),
            issuer.as_ref(),
            linking,
            now,
        )?;
        let QueryProjectSetup {
            default_branch,
            directory,
            push,
            wanted,
            approved,
            ..
        } = query_setup.for_named(host, named.as_ref());
        let query_organization = query_project.organization(conn)?;
        let query_plan = QueryPlan::of_organization(conn, query_organization.id).map_err(failed)?;
        let json = JsonProjectSetup {
            project: query_project.into_json_for_organization(
                conn,
                &query_organization,
                linking,
            )?,
            organization: query_organization.slug,
            repository: named.map(|named| named.url),
            default_branch,
            directory,
            push,
            wanted: wanted.map(|StoredJson(wanted)| wanted.repository),
            lookup,
            approved,
            plan: None,
            bare_metal: bare_metal(conn, context, &slug)?,
            ci,
            url,
        };
        (json, query_plan)
    });
    Ok(JsonProjectSetup {
        plan: plan(context, query_plan.as_ref()).await?,
        ..json
    })
}

/// Close or reopen the steps of a project's setup
///
/// Close the steps for everyone who follows them, or reopen them.
/// Steps that are closed keep the person who closed them first, and a new approval reopens them.
/// Requires `manage` permission on the project and a user session:
/// neither a user API key nor a deprecated user API token can close or reopen them.
#[endpoint {
    method = PATCH,
    path =  "/v0/projects/{project}/setup",
    tags = ["setup"]
}]
pub async fn proj_setup_patch(
    rqctx: RequestContext<ApiContext>,
    bearer_token: BearerToken,
    path_params: Path<ProjSetupParams>,
    body: TypedBody<JsonUpdateProjectSetup>,
) -> Result<ResponseOk<JsonProjectSteps>, HttpError> {
    let body = body.read(&rqctx).await?;
    let auth_user = AuthUser::from_token(rqctx.context(), bearer_token).await?;
    if !auth_user.is_session() {
        return Err(api_error(
            ErrorCode::SessionRequired,
            "Only a user session can close or reopen the steps of a setup.",
        ));
    }
    let json = patch_inner(
        rqctx.context(),
        path_params.into_inner(),
        body.into_inner(),
        &auth_user,
    )
    .await
    .map_err(with_token_hint)?;
    Ok(Patch::auth_response_ok(json))
}

async fn patch_inner(
    context: &ApiContext,
    ProjSetupParams { project }: ProjSetupParams,
    JsonUpdateProjectSetup { closed }: JsonUpdateProjectSetup,
    auth_user: &AuthUser,
) -> Result<JsonProjectSteps, HttpError> {
    let query_project = is_allowed(context, &project, auth_user).await?;
    let closed_by = closed.then_some(auth_user.user.id);
    let now = context.clock.now();
    write_transaction!(context, |conn| QueryProjectSetup::close(
        conn,
        query_project.id,
        closed_by,
        now
    ))
    .map_err(|error| {
        if error == diesel::result::Error::NotFound {
            no_setup(&project)
        } else {
            issue_error(CLOSE, CLOSE, error)
        }
    })?;
    read_steps(context, &query_project, auth_user).await
}

#[endpoint {
    method = OPTIONS,
    path =  "/v0/projects/{project}/setup/steps",
    tags = ["setup"]
}]
pub async fn proj_setup_steps_options(
    _rqctx: RequestContext<ApiContext>,
    _path_params: Path<ProjSetupParams>,
) -> Result<CorsResponse, HttpError> {
    Ok(Endpoint::cors(&[Get.into()]))
}

/// View the steps of a project's setup
///
/// View how far the project's setup has come: its steps in order,
/// each with its state, its time, and its run.
/// A project that nobody set up from a repository has none.
/// The user must have `view` permissions for the project by a role, also when it is public.
/// Only a user with `manage` permissions sees the code of a refused request, the setup's key,
/// and a repository that waits for the project.
#[endpoint {
    method = GET,
    path =  "/v0/projects/{project}/setup/steps",
    tags = ["setup"]
}]
pub async fn proj_setup_steps_get(
    rqctx: RequestContext<ApiContext>,
    bearer_token: BearerToken,
    path_params: Path<ProjSetupParams>,
) -> Result<ResponseOk<JsonProjectSteps>, HttpError> {
    let auth_user = AuthUser::from_token(rqctx.context(), bearer_token).await?;
    let json = get_steps_inner(rqctx.context(), path_params.into_inner(), &auth_user)
        .await
        .map_err(with_token_hint)?;
    Ok(Get::auth_response_ok(json))
}

async fn get_steps_inner(
    context: &ApiContext,
    ProjSetupParams { project }: ProjSetupParams,
    auth_user: &AuthUser,
) -> Result<JsonProjectSteps, HttpError> {
    let query_project = QueryProject::is_allowed(
        auth_conn!(context),
        &context.rbac,
        &project,
        auth_user,
        Permission::View,
    )?;
    QueryProjectSetup::note(context, query_project.id, SetupSender::of_user(auth_user)).await;
    read_steps(context, &query_project, auth_user).await
}

/// The steps as the user may see them. The page polls them, so nothing here asks Stripe or GitHub.
async fn read_steps(
    context: &ApiContext,
    query_project: &QueryProject,
    auth_user: &AuthUser,
) -> Result<JsonProjectSteps, HttpError> {
    let issuer = CiGrant::issuer(context).await?.ok();
    let manages = query_project
        .try_allowed(&context.rbac, auth_user, Permission::Manage)
        .is_ok();
    auth_conn!(context, |conn| {
        let reader = SetupStepsReader {
            github: &context.github_actions,
            issuer: issuer.as_ref(),
            linking: context.github_linking(conn)?,
            manages,
            now: context.clock.now(),
        };
        reader.read(conn, query_project)
    })
}

#[endpoint {
    method = OPTIONS,
    path =  "/v0/projects/{project}/setup/key",
    tags = ["setup"]
}]
pub async fn proj_setup_key_options(
    _rqctx: RequestContext<ApiContext>,
    _path_params: Path<ProjSetupParams>,
) -> Result<CorsResponse, HttpError> {
    Ok(Endpoint::cors(&[Post.into()]))
}

/// Create a key for CI in a project's setup
///
/// Create an API key for the project that does not end, and make it the setup's own.
/// It takes the place of the key that the setup had, which is revoked if no report has come with it.
/// The plaintext key is only returned once in the response.
/// Requires `manage` permission on the project and a user session:
/// neither a user API key nor a deprecated user API token can create a project key.
/// A user session needs a sign-in within the last 10 minutes.
#[endpoint {
    method = POST,
    path =  "/v0/projects/{project}/setup/key",
    tags = ["setup"]
}]
pub async fn proj_setup_key_post(
    rqctx: RequestContext<ApiContext>,
    bearer_token: BearerToken,
    path_params: Path<ProjSetupParams>,
) -> Result<ResponseCreated<JsonProjectKeyCreated>, HttpError> {
    let auth_user = key_creator(rqctx.context(), bearer_token).await?;
    let json = key_inner(rqctx.context(), path_params.into_inner(), &auth_user)
        .await
        .map_err(with_token_hint)?;
    Ok(Post::auth_response_created(json))
}

async fn key_inner(
    context: &ApiContext,
    ProjSetupParams { project }: ProjSetupParams,
    auth_user: &AuthUser,
) -> Result<JsonProjectKeyCreated, HttpError> {
    let query_project = key_project(context, &project, auth_user).await?;
    let now = context.clock.now();
    let json_key = JsonNewProjectKey {
        name: KEY_NAME.parse().map_err(|e| issue_error(KEY, KEY, e))?,
        ttl: None,
    };
    let (insert_key, plaintext_key) =
        InsertProjectKey::from_json(query_project.id, auth_user.user.id, json_key, now)?;
    write_transaction!(context, |conn| QueryProjectSetup::replace_key(
        conn,
        &insert_key,
        now
    ))
    .map_err(|error| {
        if error == diesel::result::Error::NotFound {
            no_setup(&project)
        } else {
            issue_error(KEY, KEY, error)
        }
    })?;
    Ok(insert_key.into_json(query_project.uuid, plaintext_key))
}

#[endpoint {
    method = OPTIONS,
    path =  "/v0/projects/{project}/setup/install-request",
    tags = ["setup"]
}]
pub async fn proj_setup_install_request_options(
    _rqctx: RequestContext<ApiContext>,
    _path_params: Path<ProjSetupParams>,
) -> Result<CorsResponse, HttpError> {
    Ok(Endpoint::cors(&[Post.into()]))
}

/// Record that an administrator must approve the GitHub App
///
/// Record on the project's setup that GitHub sent the user back with a request to an administrator
/// in place of an installation.
/// The state must be from this user and for this project, and it lasts ten minutes.
/// Requires `manage` permission on the project and a user session:
/// neither a user API key nor a deprecated user API token can record it.
#[endpoint {
    method = POST,
    path =  "/v0/projects/{project}/setup/install-request",
    tags = ["setup"]
}]
pub async fn proj_setup_install_request_post(
    rqctx: RequestContext<ApiContext>,
    bearer_token: BearerToken,
    path_params: Path<ProjSetupParams>,
    body: SecretBody<JsonNewInstallRequest>,
) -> Result<ResponseAccepted<()>, HttpError> {
    let body = body.read(&rqctx).await?;
    let auth_user = AuthUser::from_token(rqctx.context(), bearer_token).await?;
    if !auth_user.is_session() {
        return Err(api_error(
            ErrorCode::SessionRequired,
            "Only a user session can record a request for the GitHub App.",
        ));
    }
    install_request_inner(
        rqctx.context(),
        path_params.into_inner(),
        body.into_inner(),
        &auth_user,
    )
    .await
    .map_err(with_token_hint)?;
    Ok(Post::auth_response_accepted(()))
}

async fn install_request_inner(
    context: &ApiContext,
    ProjSetupParams { project }: ProjSetupParams,
    JsonNewInstallRequest { state }: JsonNewInstallRequest,
    auth_user: &AuthUser,
) -> Result<(), HttpError> {
    let query_project = is_allowed(context, &project, auth_user).await?;
    let now = context.clock.now();
    let state = link_state(context, &state, auth_user, now)?;
    if state.project != query_project.uuid {
        return Err(api_error(
            ErrorCode::GitHubGrantMismatch,
            "This GitHub link was started for another project.",
        ));
    }
    let started = state
        .iat
        .try_into()
        .map_err(|error| issue_error(INSTALL_REQUEST, INSTALL_REQUEST, error))?;
    write_transaction!(context, |conn| QueryProjectSetup::request_install(
        conn,
        query_project.id,
        started,
        now
    ))
    .map_err(|error| {
        if error == diesel::result::Error::NotFound {
            no_setup(&project)
        } else {
            issue_error(INSTALL_REQUEST, INSTALL_REQUEST, error)
        }
    })
}

#[endpoint {
    method = OPTIONS,
    path =  "/v0/setups",
    tags = ["setup"]
}]
pub async fn setups_options(
    _rqctx: RequestContext<ApiContext>,
    _query_params: Query<SetupsQuery>,
) -> Result<CorsResponse, HttpError> {
    Ok(Endpoint::cors(&[Get.into()]))
}

/// List the setups of a repository
///
/// List the projects that were set up from the repository and that the user can manage by a role of
/// their own, the newest approval first and at most 64.
/// A repository with a new name on GitHub is found by its ID, or by the name of the newest approval.
#[endpoint {
    method = GET,
    path =  "/v0/setups",
    tags = ["setup"]
}]
pub async fn setups_get(
    rqctx: RequestContext<ApiContext>,
    bearer_token: BearerToken,
    query_params: Query<SetupsQuery>,
) -> Result<ResponseOk<JsonSetups>, HttpError> {
    let auth_user = AuthUser::from_token(rqctx.context(), bearer_token).await?;
    let json = get_ls_inner(rqctx.context(), query_params.into_inner(), &auth_user)
        .await
        .map_err(with_token_hint)?;
    Ok(Get::auth_response_ok(json))
}

async fn get_ls_inner(
    context: &ApiContext,
    SetupsQuery {
        repository,
        repository_id,
    }: SetupsQuery,
    auth_user: &AuthUser,
) -> Result<JsonSetups, HttpError> {
    let now = context.clock.now();
    let reader = auth_user.user.uuid;
    let caller = caller_repository(context, reader, repository, repository_id, now).await;
    let github = &context.github_actions;
    let (host, issuer) = (github.host(), github.issuer());
    auth_conn!(context, |conn| {
        let managed = managed(conn, context, auth_user)?;
        QueryProjectSetup::of_repository(conn, host, issuer, &managed, &caller, now)
            .map_err(failed)?
            .into_iter()
            .take(MAX_SETUPS)
            .map(|(query_project, named, query_setup)| {
                let organization = query_project.organization(conn)?.slug;
                let QueryProjectSetup {
                    directory,
                    approved,
                    ..
                } = query_setup.for_named(host, Some(&named));
                Ok(JsonSetupSummary {
                    project: query_project.uuid,
                    slug: query_project.slug,
                    name: query_project.name,
                    organization,
                    directory,
                    approved,
                })
            })
            .collect()
    })
}

/// The caller's repository. Its ID counts only on the server's one GitHub, which is asked for it when
/// the caller does not know it. Without an answer, or past the reader's limit, the name decides.
async fn caller_repository(
    context: &ApiContext,
    reader: UserUuid,
    url: RepositoryUrl,
    repository_id: Option<GitHubRepositoryId>,
    now: DateTime,
) -> ProjectRepository {
    let id = if let Some(name) = github_name(context.github_actions.host(), &url) {
        if repository_id.is_some() {
            repository_id
        } else {
            let read = read_repository(context, reader, &name, now).await;
            read.ok().flatten().map(|read| read.id)
        }
    } else {
        None
    };
    ProjectRepository { url, id }
}

/// The projects that the user can manage by a role of their own, as the sign-in of the Bencher CLI
/// that a setup makes can.
fn managed(
    conn: &mut DbConnection,
    context: &ApiContext,
    auth_user: &AuthUser,
) -> Result<ManagedProjects, HttpError> {
    let reader = auth_user.without_admin(conn)?;
    Ok(ManagedProjects::new(&context.rbac, &reader))
}

/// The plan as Stripe has it now, on a server that sells plans.
async fn plan(
    context: &ApiContext,
    query_plan: Option<&QueryPlan>,
) -> Result<Option<JsonSetupPlan>, HttpError> {
    let Some(biller) = &context.biller else {
        return Ok(None);
    };
    let live = if let Some(query_plan) = query_plan {
        in_time(async {
            query_plan
                .live(biller)
                .await
                .map_err(|e| billing_unavailable(&e))
        })
        .await?
    } else {
        None
    };
    // The plan of a Self-Hosted deal is for the organization of another server.
    let is_metered = query_plan.is_some_and(|plan| plan.metered_plan.is_some());
    let is_paid = is_metered && live.is_some_and(|(_, status)| status.is_active());
    let (job_timeout_seconds, concurrent_jobs) = if is_paid {
        (Timeout::PLUS_DEFAULT, None)
    } else {
        (Timeout::FREE_MAX, Some(FREE_JOBS))
    };
    Ok(Some(JsonSetupPlan {
        level: live.map_or(PlanLevel::Free, |(level, _)| level),
        job_timeout_seconds,
        concurrent_jobs,
    }))
}

/// What a bare metal run needs that names no spec, if a runner takes one.
fn bare_metal(
    conn: &mut DbConnection,
    context: &ApiContext,
    project: &ProjectSlug,
) -> Result<Option<JsonSetupBareMetal>, HttpError> {
    let Some(query_spec) = QuerySpec::get_fallback(conn)? else {
        return Ok(None);
    };
    let is_amd64 =
        query_spec.os == OperatingSystem::Linux && query_spec.architecture == Architecture::X86_64;
    if !is_amd64 || !query_spec.has_runner(conn).map_err(failed)? {
        return Ok(None);
    }
    let registry = context.registry_host()?;
    Ok(Some(JsonSetupBareMetal {
        image: format!("{registry}/{project}"),
        registry,
        platform: LINUX_AMD64.to_owned(),
        spec: query_spec.slug,
        testbed: query_spec.name,
    }))
}

/// The setup page of the project in the console.
fn setup_url(context: &ApiContext, project: &ProjectSlug) -> Result<Url, HttpError> {
    let path = format!("/console/projects/{project}/setup");
    context.console_url.join(&path).map_err(|e| {
        issue_error(
            "Failed to create the URL of a setup page",
            &format!("Failed to join {} and {path}", context.console_url),
            e,
        )
    })
}

fn no_setup(project: &ProjectResourceId) -> HttpError {
    resource_not_found_error(
        BencherResource::ProjectSetup,
        project,
        "nobody has set the project up from a repository",
    )
}

fn failed(error: diesel::result::Error) -> HttpError {
    issue_error(SETUP, SETUP, error)
}
