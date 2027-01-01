//! OCI Authentication Helpers
//!
//! Provides helper functions for OCI Distribution Spec authentication:
//! - WWW-Authenticate header generation for 401 responses
//! - Bearer token extraction from Authorization headers
//! - OCI token validation
//! - Push access validation with claimed/unclaimed project support and auto-creation
//! - Rate limiting for OCI requests

use bencher_json::oci::{
    OCI_ERROR_DENIED, OCI_ERROR_NAME_INVALID, OCI_ERROR_NAME_UNKNOWN, OCI_ERROR_UNAUTHORIZED,
    OCI_ERROR_UNSUPPORTED,
};
use bencher_json::{Jwt, OrganizationUuid, Priority, ProjectResourceId, ResourceName};
use bencher_oci_storage::UploadOwner;
use bencher_rbac::project::Permission;
use bencher_schema::{
    context::{ApiContext, DbConnection},
    error::{is_conflict, is_not_found},
    model::{
        organization::QueryOrganization,
        project::{
            QueryProject,
            project_setup::{QueryProjectSetup, Refused, SetupRefusal, SetupSender},
        },
        user::{QueryUser, auth::AuthUser, public::PublicUser},
    },
    public_conn,
};
use bencher_token::{
    AuthOciClaims, OciAction, OciScopeClaims, ProjectOciClaims, RunnerOciClaims, TokenError,
};
use dropshot::{ClientErrorStatusCode, HttpError, RequestContext};
use slog::Logger;

/// Identity that can pull from the OCI registry.
///
/// Pull endpoints accept public OCI tokens (anonymous),
/// user OCI tokens (sub: `Email`), runner OCI tokens (sub: `RunnerUuid`),
/// and project OCI tokens (sub: `ProjectUuid`), which a project key or a registry credential gets.
pub enum OciPullIdentity {
    Public,
    Auth(AuthOciClaims),
    Runner(RunnerOciClaims),
    Project(ProjectOciClaims),
}

// Re-export from api_auth
pub use api_auth::oci::{
    log_unauthorized_with_www_authenticate, repository_project, unauthorized_with_www_authenticate,
};

use crate::route::RepositoryPath;

/// Extract OCI bearer token from Authorization header
///
/// Expects format: `Authorization: Bearer <token>`
pub fn extract_oci_bearer_token(rqctx: &RequestContext<ApiContext>) -> Result<Jwt, HttpError> {
    let headers = rqctx.request.headers();

    let auth_header = headers.get(bencher_json::AUTHORIZATION).ok_or_else(|| {
        HttpError::for_client_error(
            Some(OCI_ERROR_UNAUTHORIZED.to_owned()),
            ClientErrorStatusCode::UNAUTHORIZED,
            "Missing Authorization header".to_owned(),
        )
    })?;

    let auth_str = auth_header.to_str().map_err(|_err| {
        HttpError::for_client_error(
            Some(OCI_ERROR_UNSUPPORTED.to_owned()),
            ClientErrorStatusCode::BAD_REQUEST,
            "Invalid Authorization header encoding".to_owned(),
        )
    })?;

    let Some(token) = bencher_json::strip_bearer_token(auth_str) else {
        return Err(HttpError::for_client_error(
            Some(OCI_ERROR_UNAUTHORIZED.to_owned()),
            ClientErrorStatusCode::UNAUTHORIZED,
            "Expected Bearer authentication".to_owned(),
        ));
    };

    token.parse().map_err(|_err| {
        HttpError::for_client_error(
            Some(OCI_ERROR_UNSUPPORTED.to_owned()),
            ClientErrorStatusCode::BAD_REQUEST,
            "Invalid token format".to_owned(),
        )
    })
}

/// Validate that OCI scope claims grant access to the specified repository and action.
///
/// Shared scope-checking logic for all OCI token types (auth, runner, public).
/// A token is valid for every repository of its repository's project.
fn validate_oci_scope(
    oci: &OciScopeClaims,
    repository: &str,
    required_action: &OciAction,
) -> Result<(), HttpError> {
    // Check the repository's project matches (if token has a specific repository)
    if let Some(token_repo) = &oci.repository
        && repository_project(token_repo) != repository_project(repository)
    {
        return Err(HttpError::for_client_error(
            Some(OCI_ERROR_DENIED.to_owned()),
            ClientErrorStatusCode::FORBIDDEN,
            format!("Token not valid for repository: {repository}"),
        ));
    }

    // Check action is allowed
    if !oci.actions.contains(required_action) {
        return Err(HttpError::for_client_error(
            Some(OCI_ERROR_DENIED.to_owned()),
            ClientErrorStatusCode::FORBIDDEN,
            format!("Token does not permit {required_action:?} action"),
        ));
    }

    Ok(())
}

/// Validate a bearer token as a project's own, for every operation of a push: the token that a
/// project key gets, or the one that a registry credential gets.
pub(crate) fn validate_project_token(
    context: &ApiContext,
    token: &Jwt,
) -> Result<ProjectOciClaims, TokenError> {
    context
        .token_key
        .validate_oci_project(token)
        .or_else(|_err| {
            context
                .token_key
                .validate_oci_push(token, context.clock.now())
        })
}

/// Keep the code of a refused push for the setup of the token's project, if its credential is one of
/// the setup's own.
pub(crate) async fn note_refusal(context: &ApiContext, token: &Jwt, error: &HttpError) {
    // A push asks for each blob before it sends it, and most are not there
    if SetupRefusal::code(error).is_none() {
        return;
    }
    let Ok(claims) = validate_project_token(context, token) else {
        return;
    };
    // A token from before the claim says nothing of its credential
    let Some(parent) = claims.parent else {
        return;
    };
    let read = async {
        let conn = public_conn!(context);
        let project = ProjectResourceId::Uuid(claims.project_uuid());
        let query_project = QueryProject::from_resource_id(conn, &project)?;
        Ok::<_, HttpError>((query_project.id, SetupSender::of_parent(conn, parent).ok()))
    };
    if let Ok((project_id, Some(sender))) = read.await {
        QueryProjectSetup::refuse(context, project_id, Refused::Push { sender }, error).await;
    }
}

/// Try to validate a bearer token as a runner, user, or public OCI token,
/// then check that it grants pull access to the specified repository.
///
/// Runner tokens are tried first because in production the vast majority of OCI pull
/// requests come from runners. Only server admins pull otherwise, so we optimise for
/// the common case. Public tokens are tried last.
fn validate_pull_identity(
    context: &ApiContext,
    token: &Jwt,
    repository: &str,
) -> Result<OciPullIdentity, HttpError> {
    // Try runner token first (common case)
    if let Ok(runner_claims) = context.token_key.validate_oci_runner(token) {
        validate_oci_scope(&runner_claims.oci, repository, &OciAction::Pull)?;
        return Ok(OciPullIdentity::Runner(runner_claims));
    }

    // Try project token
    if let Ok(project_claims) = validate_project_token(context, token) {
        validate_oci_scope(&project_claims.oci, repository, &OciAction::Pull)?;
        return Ok(OciPullIdentity::Project(project_claims));
    }

    // Try user token
    if let Ok(user_claims) = context.token_key.validate_oci_auth(token) {
        validate_oci_scope(&user_claims.oci, repository, &OciAction::Pull)?;
        return Ok(OciPullIdentity::Auth(user_claims));
    }

    // Try public token
    if let Ok(public_claims) = context.token_key.validate_oci_public(token) {
        validate_oci_scope(&public_claims.oci, repository, &OciAction::Pull)?;
        return Ok(OciPullIdentity::Public);
    }

    Err(HttpError::for_client_error(
        Some(OCI_ERROR_UNAUTHORIZED.to_owned()),
        ClientErrorStatusCode::UNAUTHORIZED,
        "Invalid or expired token".to_owned(),
    ))
}

/// Validate pull access for an OCI operation.
///
/// Requires a Bearer token (runner, auth, or public). Public tokens are restricted
/// to unclaimed projects, and an auth token's user needs permission on the project.
///
/// Use this for read operations during push flows (e.g. HEAD blob checks).
pub async fn validate_pull_access(
    rqctx: &RequestContext<ApiContext>,
    repository: &RepositoryPath,
) -> Result<QueryProject, HttpError> {
    let project_id = &repository.project;
    let context = rqctx.context();
    let repository_str = repository.to_string();
    let scope = format!("repository:{repository_str}:pull");

    let token = extract_oci_bearer_token(rqctx)
        .map_err(|e| log_unauthorized_with_www_authenticate(rqctx, Some(&scope), &e))?;
    let identity = validate_pull_identity(context, &token, &repository_str)?;

    // Project tokens can pull from their own project regardless of claimed status
    if let OciPullIdentity::Project(pk_claims) = &identity {
        let project = resolve_token_project(context, project_id, pk_claims).await?;
        apply_project_rate_limit(context, pk_claims)?;
        return Ok(project);
    }

    // Public tokens can only pull from unclaimed projects
    if matches!(identity, OciPullIdentity::Public) {
        let conn = public_conn!(context);
        if let Ok(project) = QueryProject::from_resource_id(conn, project_id)
            && project.is_public()
            && is_claimed(conn, &project)?
        {
            return Err(unauthorized_with_www_authenticate(rqctx, Some(&scope)));
        }
    }

    apply_pull_rate_limit(rqctx, &identity).await?;

    match &identity {
        OciPullIdentity::Auth(claims) => {
            resolve_user_project(&rqctx.log, context, project_id, claims).await
        },
        OciPullIdentity::Public => {
            let project = resolve_project(context, project_id).await?;
            if !project.is_public() {
                return Err(repository_not_found(project_id));
            }
            Ok(project)
        },
        OciPullIdentity::Runner(_) | OciPullIdentity::Project(_) => {
            resolve_project(context, project_id).await
        },
    }
}

/// Require push access for an OCI operation (simple ops like delete, not project creation).
///
/// Validates the bearer token as an authenticated user OCI token, and checks its push scope
/// and its user's permission on the project.
/// Use this for simple write operations that don't need the full project creation flow.
/// For operations that may create projects, use `validate_push_access` instead.
pub async fn require_push_access(
    rqctx: &RequestContext<ApiContext>,
    repository: &RepositoryPath,
) -> Result<(), HttpError> {
    let context = rqctx.context();
    let repository_str = repository.to_string();
    let scope = format!("repository:{repository_str}:push");
    let token = extract_oci_bearer_token(rqctx)
        .map_err(|e| log_unauthorized_with_www_authenticate(rqctx, Some(&scope), &e))?;

    // Try project token first
    if let Ok(pk_claims) = context.token_key.validate_oci_project(&token) {
        validate_oci_scope(&pk_claims.oci, &repository_str, &OciAction::Push)?;
        let project = resolve_token_project(context, &repository.project, &pk_claims).await?;
        context.rate_limiting.project_request(project.uuid)?;
        return Ok(());
    }

    if context
        .token_key
        .validate_oci_push(&token, context.clock.now())
        .is_ok()
    {
        return Err(HttpError::for_client_error(
            Some(OCI_ERROR_DENIED.to_owned()),
            ClientErrorStatusCode::FORBIDDEN,
            "Registry credentials cannot delete. Use an API key to sign in to the registry."
                .to_owned(),
        ));
    }

    let claims = context
        .token_key
        .validate_oci_auth(&token)
        .map_err(|e| log_unauthorized_with_www_authenticate(rqctx, Some(&scope), &e))?;
    validate_oci_scope(&claims.oci, &repository_str, &OciAction::Push)?;

    apply_user_rate_limit(&rqctx.log, context, &claims).await?;

    resolve_user_project(&rqctx.log, context, &repository.project, &claims).await?;

    Ok(())
}

/// [`resolve_project`] for a user token, whose user is checked on the push start's terms:
/// a claimed project needs Create permission, and an unclaimed project allows any user.
/// A private project that refuses the user answers as a missing one, for the same work.
///
/// A token lives until it expires, and in that time its user can lose their role or a claim
/// can take the project, so every request of a user token checks again.
async fn resolve_user_project(
    log: &Logger,
    context: &ApiContext,
    project_id: &ProjectResourceId,
    claims: &AuthOciClaims,
) -> Result<QueryProject, HttpError> {
    let conn = public_conn!(context);
    let project = QueryProject::from_resource_id(conn, project_id).ok();
    if let Some(project) = &project
        && project.is_public()
        && !is_claimed(conn, project)?
    {
        return Ok(project.clone());
    }

    let query_user = QueryUser::get_with_email(conn, claims.email()).map_err(|_err| {
        HttpError::for_client_error(
            Some(OCI_ERROR_UNAUTHORIZED.to_owned()),
            ClientErrorStatusCode::UNAUTHORIZED,
            "Invalid or expired token".to_owned(),
        )
    })?;
    let auth_user = AuthUser::load(conn, query_user)?;
    let is_permitted = QueryProject::is_permitted(
        project.as_ref(),
        &context.rbac,
        &auth_user,
        Permission::Create,
    );
    match project {
        Some(project) if is_permitted => Ok(project),
        Some(project) if project.is_public() => {
            slog::info!(log, "OCI RBAC check failed"; "project" => %project.uuid, "user" => %auth_user.user.uuid);
            Err(insufficient_permissions())
        },
        _ => Err(repository_not_found(project_id)),
    }
}

fn insufficient_permissions() -> HttpError {
    HttpError::for_client_error(
        Some(OCI_ERROR_DENIED.to_owned()),
        ClientErrorStatusCode::FORBIDDEN,
        "Insufficient permissions".to_owned(),
    )
}

/// Whether the project's organization is claimed
fn is_claimed(conn: &mut DbConnection, project: &QueryProject) -> Result<bool, HttpError> {
    project
        .organization(conn)
        .map_err(|e| HttpError::for_internal_error(format!("Failed to get organization: {e}")))?
        .is_claimed(conn)
        .map_err(|e| HttpError::for_internal_error(format!("Failed to check claimed status: {e}")))
}

/// Result of push access validation (for operations that may create projects)
pub struct PushAccess {
    /// The project being pushed to (existing or newly created)
    pub project: QueryProject,
    /// OCI claims if authenticated, None if unauthenticated push to unclaimed project
    pub claims: Option<AuthOciClaims>,
}

/// Validate push access for OCI operations and get or create the project
///
/// This function implements the claimed/unclaimed project logic with auto-creation:
/// - If the project is private and refuses the user → by UUID, returns the `NOT_FOUND` error of a
///   missing project; by slug, refuses the push as below, since a missing one would be created
/// - If the project exists and is claimed → requires auth token with Create permission
/// - If the project exists and is unclaimed → allows public or auth tokens
/// - If the project doesn't exist:
///   - If UUID is used → returns `NOT_FOUND` error (UUIDs must reference existing projects)
///   - If slug is used → creates the project (under user's org if authenticated, new unclaimed org if public)
///
/// Requires a Bearer token (auth or public). Returns the project and optional claims,
/// or an error if access is denied.
pub async fn validate_push_access(
    log: &Logger,
    rqctx: &RequestContext<ApiContext>,
    repository: &RepositoryPath,
) -> Result<PushAccess, HttpError> {
    let context = rqctx.context();
    let repository_str = repository.to_string();
    let project_id = &repository.project;
    let scope = format!("repository:{repository_str}:push");

    // Bearer token is required (Docker obtains one from the token endpoint)
    let token = extract_oci_bearer_token(rqctx)
        .map_err(|e| log_unauthorized_with_www_authenticate(rqctx, Some(&scope), &e))?;

    // Project tokens bypass the standard auth flow: the key, or the registry credential, is the
    // authorization
    if let Ok(pk_claims) = validate_project_token(context, &token) {
        validate_oci_scope(&pk_claims.oci, &repository_str, &OciAction::Push)?;
        let project = resolve_token_project(context, project_id, &pk_claims).await?;
        slog::info!(
            log,
            "OCI push with project token";
            "project_uuid" => %project.uuid
        );
        apply_project_rate_limit(context, &pk_claims)?;
        return Ok(PushAccess {
            project,
            claims: None,
        });
    }

    let (public_user, claims) =
        build_public_user(log, context, rqctx, token, &repository_str).await?;

    // Apply rate limiting based on authentication status
    apply_push_rate_limit(log, context, &public_user)?;

    // Try to find existing project, or create if using a slug.
    // Bind the lookup result so the pool connection is dropped before the async match arms.
    // Temporaries in a match scrutinee live until the end of the match expression,
    // which includes the `.await` — holding the connection across that would deadlock
    // under containerd's ~19 concurrent layer pushes.
    let existing_project = QueryProject::from_resource_id(public_conn!(context), project_id).ok();
    let is_open = QueryProject::is_public_or_permitted(
        existing_project.as_ref(),
        &context.rbac,
        public_user.auth_user(),
        Permission::Create,
    );
    let existing_project = existing_project
        .filter(|_project| is_open || matches!(project_id, ProjectResourceId::Slug(_)));
    match existing_project {
        Some(project) => {
            handle_existing_project(log, rqctx, context, project, &public_user, claims).await
        },
        None => {
            handle_nonexistent_project(log, rqctx, context, project_id, &public_user, claims).await
        },
    }
}

/// Apply rate limiting for push operations based on authentication status.
///
/// OCI pushes use the general request rate limiter rather than the run rate
/// limiter so that multi-layer Docker pushes (which hit this for each blob
/// upload start and manifest PUT) don't exhaust the run quota before the
/// actual `bencher run` request.
fn apply_push_rate_limit(
    log: &Logger,
    context: &ApiContext,
    public_user: &PublicUser,
) -> Result<(), HttpError> {
    match public_user {
        PublicUser::Public(remote_ip) => {
            if let Some(remote_ip) = remote_ip {
                slog::debug!(log, "Applying public OCI push rate limit"; "remote_ip" => ?remote_ip);
                context.rate_limiting.public_request(*remote_ip)?;
            }
        },
        PublicUser::Auth(auth_user) => {
            slog::debug!(log, "Applying claimed OCI push rate limit"; "user_uuid" => %auth_user.user.uuid);
            context.rate_limiting.user_request(auth_user.user.uuid)?;
        },
    }
    Ok(())
}

/// Handle push access for an existing project
///
/// Checks if the organization is claimed or unclaimed and enforces appropriate access control.
async fn handle_existing_project(
    log: &Logger,
    rqctx: &RequestContext<ApiContext>,
    context: &ApiContext,
    project: QueryProject,
    public_user: &PublicUser,
    claims: Option<AuthOciClaims>,
) -> Result<PushAccess, HttpError> {
    let (organization, is_claimed) = {
        let conn = public_conn!(context);
        let organization = project.organization(conn).map_err(|e| {
            HttpError::for_internal_error(format!("Failed to get organization: {e}"))
        })?;
        let is_claimed = organization.is_claimed(conn).map_err(|e| {
            HttpError::for_internal_error(format!("Failed to check claimed status: {e}"))
        })?;
        (organization, is_claimed)
    };

    // A private project is its members' alone, even once its organization has none left.
    let push_access = if is_claimed || !project.is_public() {
        handle_claimed_project(log, rqctx, context, project, public_user, claims).await?
    } else {
        PushAccess { project, claims }
    };
    if is_claimed {
        Ok(push_access)
    } else {
        handle_unclaimed_project(log, context, push_access, organization, public_user).await
    }
}

/// Handle push to a claimed project (requires authentication and RBAC permission)
async fn handle_claimed_project(
    log: &Logger,
    rqctx: &RequestContext<ApiContext>,
    context: &ApiContext,
    project: QueryProject,
    public_user: &PublicUser,
    claims: Option<AuthOciClaims>,
) -> Result<PushAccess, HttpError> {
    let scope = format!("repository:{}:push", project.slug);

    // Authentication is required for claimed projects
    let claims = claims.ok_or_else(|| unauthorized_with_www_authenticate(rqctx, Some(&scope)))?;

    let PublicUser::Auth(auth_user) = public_user else {
        // This shouldn't happen since we have claims
        return Err(unauthorized_with_www_authenticate(rqctx, Some(&scope)));
    };

    slog::debug!(
        log,
        "Validating push access for claimed project";
        "project" => %project.uuid
    );

    // Verify RBAC permission. A concurrent request may have given the user a role here since the
    // user was loaded, such as by creating the user's organization, so a denial checks again.
    let mut allowed = project.try_allowed(&context.rbac, auth_user, Permission::Create);
    if allowed.is_err() {
        let auth_user = auth_user.reload(public_conn!(context))?;
        allowed = project.try_allowed(&context.rbac, &auth_user, Permission::Create);
    }
    allowed
        .inspect_err(|e| {
            slog::info!(log, "OCI RBAC check failed"; "error" => %e);
        })
        .map_err(|_err| insufficient_permissions())?;

    Ok(PushAccess {
        project,
        claims: Some(claims),
    })
}

/// Handle push to an unclaimed project (allows unauthenticated, auto-claims if authenticated)
async fn handle_unclaimed_project(
    log: &Logger,
    context: &ApiContext,
    push_access: PushAccess,
    organization: QueryOrganization,
    public_user: &PublicUser,
) -> Result<PushAccess, HttpError> {
    let PushAccess { project, claims } = &push_access;
    slog::info!(
        log,
        "Allowing push to unclaimed project";
        "project" => %project.uuid,
        "organization" => %organization.uuid,
        "authenticated" => claims.is_some()
    );

    // If authenticated, claim the organization for the user
    if let PublicUser::Auth(auth_user) = public_user {
        organization
            .claim_or_lead(log, context, &auth_user.user)
            .await
            .map_err(|e| {
                slog::error!(
                    log,
                    "Failed to claim organization during OCI push - rejecting push";
                    "organization" => %organization.uuid,
                    "user" => %auth_user.user.uuid,
                    "error" => %e
                );
                // Someone else claimed it since its check.
                if is_conflict(&e) {
                    return HttpError::for_client_error(
                        Some(OCI_ERROR_DENIED.to_owned()),
                        ClientErrorStatusCode::CONFLICT,
                        e.external_message,
                    );
                }
                // Someone deleted it since its check.
                if is_not_found(&e) {
                    return HttpError::for_client_error(
                        Some(OCI_ERROR_NAME_UNKNOWN.to_owned()),
                        ClientErrorStatusCode::NOT_FOUND,
                        e.external_message,
                    );
                }
                HttpError::for_internal_error(format!(
                    "Failed to claim organization: {e}. Push rejected to prevent security issues."
                ))
            })?;
    }

    Ok(push_access)
}

/// Handle push to a non-existent project (UUID → 404, slug → auto-create)
async fn handle_nonexistent_project(
    log: &Logger,
    rqctx: &RequestContext<ApiContext>,
    context: &ApiContext,
    repository: &ProjectResourceId,
    public_user: &PublicUser,
    claims: Option<AuthOciClaims>,
) -> Result<PushAccess, HttpError> {
    match repository {
        ProjectResourceId::Uuid(uuid) => {
            slog::debug!(log, "OCI push to non-existent project by UUID"; "uuid" => %uuid);
            Err(repository_not_found(repository))
        },
        ProjectResourceId::Slug(slug) => {
            slog::info!(
                log,
                "Creating project on-the-fly for OCI push";
                "slug" => %slug,
                "authenticated" => claims.is_some()
            );

            let slug_str: &str = slug.as_ref();
            let project_name: ResourceName = slug_str.parse().map_err(|e| {
                HttpError::for_client_error(
                    Some(OCI_ERROR_NAME_INVALID.to_owned()),
                    ClientErrorStatusCode::BAD_REQUEST,
                    format!("Invalid project name: {e}"),
                )
            })?;

            let project =
                QueryProject::get_or_create(log, context, public_user, repository, || {
                    Ok(project_name)
                })
                .await?;

            // Another request may have created the project first,
            // so it gets the same checks as a project that exists.
            handle_existing_project(log, rqctx, context, project, public_user, claims).await
        },
    }
}

/// Apply rate limiting for OCI pull requests based on identity type.
///
/// - `Public` identity: applies IP-based public rate limiting.
/// - `Auth` identity: looks up the user by email and applies `user_request` rate limiting.
/// - `Runner` identity: skips rate limiting (runners already have per-runner rate limiting
///   on the claim endpoint).
async fn apply_pull_rate_limit(
    rqctx: &RequestContext<ApiContext>,
    identity: &OciPullIdentity,
) -> Result<(), HttpError> {
    let log = &rqctx.log;
    let context = rqctx.context();
    match identity {
        OciPullIdentity::Public => apply_public_rate_limit(log, context, rqctx),
        OciPullIdentity::Auth(claims) => apply_user_rate_limit(log, context, claims).await,
        OciPullIdentity::Runner(claims) => {
            slog::debug!(log, "Skipping rate limit for runner OCI pull"; "runner_uuid" => %claims.sub);
            Ok(())
        },
        OciPullIdentity::Project(_) => {
            // Project rate limit is applied after project resolution in validate_pull_access
            Ok(())
        },
    }
}

/// Apply rate limiting for a user OCI token
///
/// Looks up the user by email and applies `user_request` rate limiting.
/// Used by push endpoints and the base endpoint which only accept user tokens.
pub(crate) async fn apply_user_rate_limit(
    log: &Logger,
    context: &ApiContext,
    claims: &AuthOciClaims,
) -> Result<(), HttpError> {
    let query_user =
        QueryUser::get_with_email(public_conn!(context), claims.email()).map_err(|_err| {
            HttpError::for_client_error(
                Some(OCI_ERROR_UNAUTHORIZED.to_owned()),
                ClientErrorStatusCode::UNAUTHORIZED,
                "Invalid or expired token".to_owned(),
            )
        })?;
    slog::debug!(log, "Applying OCI request rate limit"; "user_uuid" => %query_user.uuid);
    context.rate_limiting.user_request(query_user.uuid)?;
    Ok(())
}

/// Apply rate limiting for a project token, which counts as the credential that it came from: a
/// person's toward the person, and one of the project itself toward the project.
pub(crate) fn apply_project_rate_limit(
    context: &ApiContext,
    claims: &ProjectOciClaims,
) -> Result<(), HttpError> {
    if let Some(user_uuid) = claims.user {
        context.rate_limiting.user_request(user_uuid)
    } else {
        context.rate_limiting.project_request(claims.project_uuid())
    }
}

/// Apply rate limiting for unauthenticated OCI requests (upload sessions)
///
/// Uses `public_request` rate limiting based on the client's IP address.
/// This is used for upload session operations where the session ID serves as authentication.
pub fn apply_public_rate_limit(
    log: &Logger,
    context: &ApiContext,
    rqctx: &RequestContext<ApiContext>,
) -> Result<(), HttpError> {
    if let Some(remote_ip) = context.remote_ip(log, rqctx.request.headers()) {
        slog::debug!(log, "Applying OCI public request rate limit"; "remote_ip" => ?remote_ip);
        context.rate_limiting.public_request(remote_ip)?;
    }
    Ok(())
}

/// [`resolve_project`] for a project token, which is good for its own project alone.
/// Another project that is private answers as a missing one.
async fn resolve_token_project(
    context: &ApiContext,
    project_id: &ProjectResourceId,
    claims: &ProjectOciClaims,
) -> Result<QueryProject, HttpError> {
    let project = resolve_project(context, project_id).await?;
    if project.uuid == claims.project_uuid() {
        return Ok(project);
    }
    if !project.is_public() {
        return Err(repository_not_found(project_id));
    }
    Err(HttpError::for_client_error(
        Some(OCI_ERROR_DENIED.to_owned()),
        ClientErrorStatusCode::FORBIDDEN,
        "Project token not authorized for this repository".to_owned(),
    ))
}

/// Resolve a `ProjectResourceId` (UUID or slug) to a `QueryProject`
///
/// This performs a database lookup to find the project and return it.
/// Used by pull endpoints and upload session endpoints to get the project
/// for storage paths and bandwidth tracking.
pub async fn resolve_project(
    context: &ApiContext,
    resource_id: &ProjectResourceId,
) -> Result<QueryProject, HttpError> {
    let conn = public_conn!(context);
    QueryProject::from_resource_id(conn, resource_id)
        .map_err(|_e| repository_not_found(resource_id))
}

/// The answer for a missing project, and for a private one that refuses the caller
fn repository_not_found(resource_id: &ProjectResourceId) -> HttpError {
    HttpError::for_client_error(
        Some(OCI_ERROR_NAME_UNKNOWN.to_owned()),
        ClientErrorStatusCode::NOT_FOUND,
        format!("Repository not found: {resource_id}"),
    )
}

/// Build a `PublicUser` from an OCI Bearer token.
///
/// Returns `PublicUser::Auth` for auth tokens (with claims), or `PublicUser::Public`
/// for public (anonymous) tokens. Returns 401 if the token is neither.
async fn build_public_user(
    log: &Logger,
    context: &ApiContext,
    rqctx: &RequestContext<ApiContext>,
    token: Jwt,
    repository_str: &str,
) -> Result<(PublicUser, Option<AuthOciClaims>), HttpError> {
    // If the token decodes as an auth OCI token, it IS an auth token — propagate
    // scope errors (403) rather than falling through to try as a public token.
    if let Ok(claims) = context.token_key.validate_oci_auth(&token) {
        validate_oci_scope(&claims.oci, repository_str, &OciAction::Push)?;
        let email = claims.email().clone();
        let conn = public_conn!(context);
        let query_user = QueryUser::get_with_email(conn, &email).map_err(|_err| {
            HttpError::for_client_error(
                Some(OCI_ERROR_UNAUTHORIZED.to_owned()),
                ClientErrorStatusCode::UNAUTHORIZED,
                "Invalid token".to_owned(),
            )
        })?;
        let auth_user = AuthUser::load(conn, query_user).map_err(|_err| {
            HttpError::for_client_error(
                Some(OCI_ERROR_UNAUTHORIZED.to_owned()),
                ClientErrorStatusCode::UNAUTHORIZED,
                "Invalid token".to_owned(),
            )
        })?;
        slog::debug!(
            log,
            "OCI push with valid authentication";
            "user" => %auth_user.user.uuid
        );
        return Ok((PublicUser::Auth(Box::new(auth_user)), Some(claims)));
    }

    // Try as public OCI token (anonymous push) — must validate scope too.
    if let Ok(public_claims) = context.token_key.validate_oci_public(&token) {
        validate_oci_scope(&public_claims.oci, repository_str, &OciAction::Push)?;
        let remote_ip = context.remote_ip(log, rqctx.request.headers());
        slog::debug!(log, "OCI push with public token (anonymous)"; "remote_ip" => ?remote_ip);
        return Ok((PublicUser::Public(remote_ip), None));
    }

    // Token provided but invalid as both auth and public
    slog::warn!(log, "OCI push with invalid token");
    Err(HttpError::for_client_error(
        Some(OCI_ERROR_UNAUTHORIZED.to_owned()),
        ClientErrorStatusCode::UNAUTHORIZED,
        "Invalid or expired token".to_owned(),
    ))
}

/// Check bandwidth limit for a project's organization. Call BEFORE data transfer.
///
/// Returns the organization UUID for use in `record_oci_bandwidth` without a second DB lookup.
pub(crate) async fn check_oci_bandwidth(
    context: &ApiContext,
    project: &QueryProject,
) -> Result<OrganizationUuid, HttpError> {
    check_upload_bandwidth(context, project)
        .await
        .map(|(org_uuid, _owner)| org_uuid)
}

/// Check bandwidth limit for a project's organization, as [`check_oci_bandwidth`] does, for an upload.
///
/// Returns the owner whose share of the part buffers the upload fills too.
pub(crate) async fn check_upload_bandwidth(
    context: &ApiContext,
    project: &QueryProject,
) -> Result<(OrganizationUuid, UploadOwner), HttpError> {
    let conn = public_conn!(context);
    let organization = project.organization(conn)?;
    let priority =
        organization.oci_bandwidth_priority(conn, &context.licensor, context.clock.now())?;
    context
        .rate_limiting
        .check_oci_bandwidth(organization.uuid, priority, &organization)?;
    let owner = match priority {
        Priority::Unclaimed => UploadOwner::Unclaimed,
        Priority::Free | Priority::Plus => UploadOwner::Organization(organization.uuid),
    };
    Ok((organization.uuid, owner))
}

/// Record bytes transferred. Call AFTER successful data transfer.
pub(crate) fn record_oci_bandwidth(context: &ApiContext, org_uuid: OrganizationUuid, bytes: u64) {
    context.rate_limiting.record_oci_bandwidth(org_uuid, bytes);
}
