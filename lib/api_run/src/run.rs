use bencher_endpoint::{CorsResponse, Endpoint, Post, ResponseCreated, SecretBody};
#[cfg(feature = "plus")]
use bencher_json::Url;
use bencher_json::{
    JsonNewRun, JsonReport, ProjectResourceId, ProjectSlug, ResourceName, RunContext,
};
use bencher_rbac::project::Permission;
#[cfg(feature = "plus")]
use bencher_schema::model::{
    project::{
        project_setup::{QueryProjectSetup, Refused, SetupSender},
        report::{CreateError, NewRunJob},
        testbed::RunTestbed,
    },
    runner::SourceIp,
    user::actor::CiActor,
};
use bencher_schema::{
    auth_conn,
    context::ApiContext,
    error::{ErrorCode, api_error, invalid_credential, with_auth_hint},
    model::{
        project::{
            QueryProject,
            report::{NewRunReport, QueryReport, ReportOrigin},
        },
        user::{
            actor::{ApiActor, ProjectKeyActor, PubCiBearerToken},
            public::PublicUser,
        },
    },
    public_conn,
};
use dropshot::{HttpError, RequestContext, endpoint};
use slog::Logger;

#[endpoint {
    method = OPTIONS,
    path =  "/v0/run",
    tags = ["run"]
}]
pub async fn run_options(_rqctx: RequestContext<ApiContext>) -> Result<CorsResponse, HttpError> {
    Ok(Endpoint::cors(&[Post.into()]))
}

/// Create a run
///
/// Create a run.
/// The user does not need to have an account yet or be authenticated.
/// The project may or may not exist yet.
/// If it does not exist, it will be created at BMF version 1.
#[endpoint {
    method = POST,
    path =  "/v0/run",
    tags = ["run"]
}]
pub async fn run_post(
    rqctx: RequestContext<ApiContext>,
    pub_ci_bearer_token: PubCiBearerToken,
    body: SecretBody<JsonNewRun>,
) -> Result<ResponseCreated<JsonReport>, HttpError> {
    let body = body.read(&rqctx).await?;
    let api_actor = ApiActor::from_ci_token(
        &rqctx.log,
        rqctx.context(),
        #[cfg(feature = "plus")]
        rqctx.request.headers(),
        pub_ci_bearer_token,
    )
    .await?;

    let json = post_run(
        &rqctx.log,
        rqctx.context(),
        api_actor,
        #[cfg(feature = "plus")]
        rqctx.request.headers(),
        body.into_inner(),
    )
    .await
    .map_err(with_auth_hint)?;

    Ok(Post::auth_response_created(json))
}

/// Dispatch a run submission for an [`ApiActor`].
pub async fn post_run(
    log: &Logger,
    context: &ApiContext,
    api_actor: ApiActor,
    #[cfg(feature = "plus")] headers: &http::HeaderMap,
    json_run: JsonNewRun,
) -> Result<JsonReport, HttpError> {
    match &api_actor {
        ApiActor::Public(public_user) => {
            post_inner(
                log,
                context,
                public_user,
                #[cfg(feature = "plus")]
                headers,
                json_run,
            )
            .await
        },
        ApiActor::ProjectKey(ProjectKeyActor { project_id, .. }) => {
            let query_project = QueryProject::get(auth_conn!(context), *project_id)?;
            post_inner_project(
                log,
                context,
                &query_project,
                &api_actor,
                #[cfg(feature = "plus")]
                headers,
                json_run,
            )
            .await
        },
        #[cfg(feature = "plus")]
        ApiActor::Ci(CiActor { project_id, .. }) => {
            let query_project = QueryProject::get(auth_conn!(context), *project_id)?;
            post_inner_project(log, context, &query_project, &api_actor, headers, json_run).await
        },
    }
}

async fn post_inner(
    log: &Logger,
    context: &ApiContext,
    public_user: &PublicUser,
    #[cfg(feature = "plus")] headers: &http::HeaderMap,
    json_run: JsonNewRun,
) -> Result<JsonReport, HttpError> {
    match public_user {
        PublicUser::Public(remote_ip) => {
            if let Some(remote_ip) = remote_ip {
                slog::info!(log, "Unclaimed run request from remote IP address"; "remote_ip" => ?remote_ip);
                #[cfg(feature = "plus")]
                context.rate_limiting.unclaimed_run(*remote_ip)?;
            }
        },
        PublicUser::Auth(auth_user) => {
            #[cfg(feature = "plus")]
            context.rate_limiting.claimed_run(auth_user.user.uuid)?;

            slog::info!(log, "Authenticated run request"; "user_uuid" => %auth_user.user.uuid);
        },
    }

    let target_project = TargetProject::find(&json_run);
    let project_name_fn = || project_name(&json_run);
    let project_slug_fn = || project_slug(&json_run);
    let query_project = if let Some(project) = &target_project {
        QueryProject::get_or_create(
            log,
            context,
            public_user,
            project.resource_id(),
            project_name_fn,
        )
        .await?
    } else {
        QueryProject::get_or_create_from_context(
            log,
            context,
            public_user,
            project_name_fn,
            project_slug_fn,
        )
        .await?
    };

    let query_organization = query_project.organization(public_conn!(context, public_user))?;
    let mut is_claimed = query_organization.is_claimed(public_conn!(context, public_user))?;
    // If the organization is claimed, check permissions.
    // A private project is its members' alone, even once its organization has none left.
    if is_claimed || !query_project.is_public() {
        match public_user {
            PublicUser::Public(remote_ip) => {
                slog::info!(log, "Public user attempted to create a run for a claimed project"; "project" => ?query_project.uuid, "remote_ip" => ?remote_ip);

                return Err(api_error(
                    ErrorCode::AuthenticationRequired,
                    format!(
                        "This project ({slug}) has already been claimed. Provide an API key with `--key` or `BENCHER_API_KEY`, or sign in with `bencher auth login`.",
                        slug = query_project.slug
                    ),
                ));
            },
            PublicUser::Auth(auth_user) => {
                let auth_user = auth_user.reload(public_conn!(context, public_user))?;
                query_project
                    .try_allowed(&context.rbac, &auth_user, Permission::Create)
                    .map_err(|e| {
                        if query_project.is_public() {
                            return e;
                        }
                        api_error(
                            ErrorCode::PermissionDenied,
                            format!(
                                "This project ({slug}) has already been claimed. You do not have permission to create a run for it.",
                                slug = query_project.slug
                            ),
                        )
                    })?;
            },
        }
    }
    // If the organization is not claimed and the user is authenticated, claim it
    if !is_claimed && let PublicUser::Auth(auth_user) = public_user {
        query_organization
            .claim_or_lead(log, context, &auth_user.user)
            .await?;
        is_claimed = true;
    }

    let api_actor = ApiActor::Public(public_user.clone());
    create_run_report(
        log,
        context,
        &query_project,
        is_claimed,
        &api_actor,
        #[cfg(feature = "plus")]
        headers,
        json_run,
    )
    .await
}

/// Submit a run by a credential of the project alone, where every run by it goes.
async fn post_inner_project(
    log: &Logger,
    context: &ApiContext,
    query_project: &QueryProject,
    api_actor: &ApiActor,
    #[cfg(feature = "plus")] headers: &http::HeaderMap,
    json_run: JsonNewRun,
) -> Result<JsonReport, HttpError> {
    let verify_project = |target: &QueryProject| {
        if target.id == query_project.id {
            Ok(())
        } else {
            Err(invalid_credential())
        }
    };

    // Verify the run targets this project (if explicitly specified or derived from image)
    match TargetProject::find(&json_run) {
        Some(TargetProject::Explicit(project_rid)) => {
            let target = QueryProject::from_resource_id(auth_conn!(context), &project_rid)?;
            verify_project(&target).map_err(|e| {
                if target.is_public() {
                    e
                } else {
                    QueryProject::not_found(&project_rid)
                }
            })?;
        },
        #[cfg(feature = "plus")]
        Some(TargetProject::Derived(project_rid)) => {
            // A derived repository may not name a project at all, so only
            // verify when it resolves to a project that anyone can see.
            // A bogus image instead fails digest resolution during report creation.
            if let Ok(target) = QueryProject::from_resource_id(auth_conn!(context), &project_rid)
                && target.is_public()
            {
                verify_project(&target)?;
            }
        },
        None => {},
    }

    slog::info!(log, "New run via a credential of the project"; "project" => ?query_project.uuid);

    // A server admin can make a key for an unclaimed project, and give a repository CI access to it.
    let is_claimed = query_project
        .organization(auth_conn!(context))?
        .is_claimed(auth_conn!(context))?;

    create_run_report(
        log,
        context,
        query_project,
        is_claimed,
        api_actor,
        #[cfg(feature = "plus")]
        headers,
        json_run,
    )
    .await
}

async fn create_run_report(
    log: &Logger,
    context: &ApiContext,
    query_project: &QueryProject,
    is_claimed: bool,
    api_actor: &ApiActor,
    #[cfg(feature = "plus")] headers: &http::HeaderMap,
    mut json_run: JsonNewRun,
) -> Result<JsonReport, HttpError> {
    #[cfg(not(feature = "plus"))]
    let _unused = is_claimed;
    #[cfg(feature = "plus")]
    let testbed = if json_run.testbed.is_some() {
        RunTestbed::Explicit
    } else {
        RunTestbed::Derived
    };

    #[cfg(feature = "plus")]
    let spec_reset = json_run.spec_reset.unwrap_or_default();

    #[cfg(feature = "plus")]
    let job = json_run.job.take().map(|run_job| {
        let source_ip = if let Some(ip) = context.remote_ip(log, headers) {
            SourceIp::new(ip)
        } else {
            slog::warn!(
                log,
                "Failed to extract remote IP for job; falling back to LOCALHOST"
            );
            SourceIp::new(std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST))
        };
        NewRunJob {
            is_claimed,
            run_job,
            source_ip,
        }
    });

    // Before the log, as the repository's URL can hold a password.
    let origin = json_run.context.as_mut().map_or_default(ReportOrigin::take);
    #[cfg(feature = "plus")]
    let origin = if let ApiActor::Ci(ci_actor) = api_actor {
        job_origin(context, ci_actor, &origin)
    } else {
        origin
    };
    #[cfg(feature = "plus")]
    let repository = origin.repository.clone();
    #[cfg(feature = "plus")]
    if let Err(error) = context.rate_limiting.project_run(query_project.uuid) {
        if !QueryReport::is_there(context, query_project.id, json_run.idempotency_key).await {
            refuse_run(
                context,
                query_project,
                api_actor,
                repository.as_ref(),
                &error,
            )
            .await;
        }
        return Err(error);
    }
    slog::info!(log, "New run requested"; "project" => ?query_project, "run" => ?json_run, "origin" => ?origin);

    let idempotency_key = json_run.idempotency_key.take();

    let new_run_report = NewRunReport {
        report: json_run.into(),
        idempotency_key,
        origin,
        #[cfg(feature = "plus")]
        is_claimed,
        #[cfg(feature = "plus")]
        testbed,
        #[cfg(feature = "plus")]
        spec_reset,
        #[cfg(feature = "plus")]
        job,
    };

    let created = Box::pin(QueryReport::create(
        log,
        context,
        query_project,
        new_run_report,
        api_actor,
    ))
    .await;
    #[cfg(feature = "plus")]
    if let Err(CreateError::Refused(error)) = &created {
        refuse_run(
            context,
            query_project,
            api_actor,
            repository.as_ref(),
            error,
        )
        .await;
    }
    created.map_err(Into::into)
}

/// Keep the code of a run that made no report for the project's setup, if the run is one of its own.
#[cfg(feature = "plus")]
async fn refuse_run(
    context: &ApiContext,
    query_project: &QueryProject,
    api_actor: &ApiActor,
    repository: Option<&Url>,
    error: &HttpError,
) {
    if let Some(sender) = SetupSender::of(api_actor) {
        let refused = Refused::Run { sender, repository };
        QueryProjectSetup::refuse(context, query_project.id, refused, error).await;
    }
}

/// Where a job's run comes from: the repository of its CI access, and the pull request that GitHub
/// named for the job. For a job that GitHub names none for, as in the second workflow of a pull
/// request from a fork, it is the one that the job itself `sent`.
#[cfg(feature = "plus")]
fn job_origin(context: &ApiContext, ci_actor: &CiActor, sent: &ReportOrigin) -> ReportOrigin {
    let CiActor {
        access_id: _,
        project_id: _,
        repository,
        pull_request,
    } = ci_actor;
    ReportOrigin {
        repository: Some(context.github_actions.host().repository(repository).into()),
        pull_request: pull_request.or(sent.pull_request),
    }
}

/// The project that a run targets.
enum TargetProject {
    /// The `project` field was specified.
    Explicit(ProjectResourceId),
    /// The project was derived from the job image repository.
    #[cfg(feature = "plus")]
    Derived(ProjectResourceId),
}

impl TargetProject {
    /// Find the target project for a run, if any.
    ///
    /// Bencher registry images are named `[{registry}/]{project}[/{name}]:{tag}`,
    /// so a job image project repository that parses as a project
    /// resource ID derives the target project.
    /// Deeper repositories are not in the Bencher registry,
    /// so no project is derived for them.
    fn find(json_run: &JsonNewRun) -> Option<Self> {
        if let Some(project) = json_run.project.clone() {
            return Some(Self::Explicit(project));
        }
        #[cfg(feature = "plus")]
        if let Some(job) = &json_run.job
            && let Some(project) = job
                .image
                .project_repository()
                .and_then(|repository| repository.parse().ok())
        {
            return Some(Self::Derived(project));
        }
        None
    }

    fn resource_id(&self) -> &ProjectResourceId {
        match self {
            Self::Explicit(project) => project,
            #[cfg(feature = "plus")]
            Self::Derived(project) => project,
        }
    }
}

fn project_name(json_run: &JsonNewRun) -> Result<ResourceName, HttpError> {
    json_run
        .context
        .as_ref()
        .and_then(RunContext::name)
        .ok_or_else(|| {
            api_error(ErrorCode::RunProjectMissing,
            "The `project` field was not specified nor was a run `context` provided for the name",
        )
        })
}

fn project_slug(json_run: &JsonNewRun) -> Result<ProjectSlug, HttpError> {
    json_run
        .context
        .as_ref()
        .and_then(RunContext::slug)
        .map(Into::into)
        .ok_or_else(|| {
            api_error(ErrorCode::RunProjectMissing,
            "The `project` field was not specified nor was a run `context` provided for the slug",
        )
        })
}
