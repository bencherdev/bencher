#![cfg(feature = "plus")]

//! OCI Token Endpoint
//!
//! - GET /v0/auth/oci/token - Exchange credentials for an OCI bearer token
//! - POST /v0/auth/oci/token - `OAuth2` token exchange (Docker 29+ / containerd)
//!
//! This endpoint implements the Docker Registry Auth specification.
//! Clients authenticate using Basic auth with their deprecated Bencher API token (JWT),
//! user API key (`bencher_user_*`), project API key (`bencher_run_*`),
//! or a project's registry credential (JWT)
//! as the password, and receive a short-lived JWT for OCI operations.
//!
//! Authorization:
//! - "pull" action alone requires server admin privileges
//! - "push,pull" keeps both actions since the token is repository-scoped (Docker's push protocol requires pull for HEAD blob checks)
//! - "push" action requires Create permission on the project (for claimed orgs), which the
//!   registry checks for a private project
//!
//! A repository is `<project>` or `<project>/<name>`, and a token is valid for every
//! repository of its repository's project.

use base64::{Engine as _, engine::general_purpose::STANDARD};
use bencher_endpoint::{CorsResponse, Endpoint, Get, Post, Unquoted, UntypedBody};
use bencher_json::oci::{OCI_ERROR_DENIED, OCI_ERROR_UNAUTHORIZED};
use bencher_json::{Email, Jwt, ProjectKey, ProjectKeyHash, ProjectResourceId, UserKey};
use bencher_rbac::project::Permission;
use bencher_schema::{
    context::ApiContext,
    error::issue_error,
    model::{
        project::{
            QueryProject,
            key::QueryProjectKey,
            project_setup::{QueryProjectSetup, SetupSender},
            registry,
        },
        user::{QueryUser, auth::AuthUser},
    },
    public_conn,
};
use bencher_token::{OciAction, OciScopeClaims, RegistryCredentialClaims, RegistryParent};
use chrono::Utc;
use dropshot::{Body, ClientErrorStatusCode, HttpError, Query, RequestContext, endpoint};
use http::Response;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

mod error;

pub use error::{
    ErrorBody, OAuthError, OAuthErrorBody, OciErrors, ProtocolError, RegistryError,
    protocol_response,
};
use error::{OAUTH_ERROR_INVALID_REQUEST, OAUTH_ERROR_UNSUPPORTED_GRANT_TYPE};

/// OCI token TTL: 5 minutes (300 seconds)
pub const OCI_TOKEN_TTL: u32 = 300;

/// Query parameters for token endpoint
///
/// The `scope` parameter is parsed from the raw query string rather than
/// through Dropshot's `Query<T>`, because Docker 29+ (containerd image store)
/// sends multiple `scope` query params which `serde_urlencoded` rejects as
/// duplicate fields on a scalar type.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct TokenQuery {
    /// Service identifier (e.g., "registry.bencher.dev")
    pub service: Option<String>,
}

/// Token response following Docker Registry Auth spec (GET)
#[derive(Debug, Serialize, JsonSchema)]
pub struct TokenResponse {
    /// The short-lived OCI JWT
    pub token: String,
    /// Token lifetime in seconds
    pub expires_in: u32,
    /// When the token was issued (RFC3339)
    pub issued_at: String,
}

/// `OAuth2` token form body for POST requests (containerd / Docker 29+)
#[derive(Debug, Deserialize)]
struct OAuthTokenForm {
    grant_type: String,
    #[expect(dead_code, reason = "accepted for spec compliance")]
    service: Option<String>,
    scope: Option<String>,
    #[expect(dead_code, reason = "accepted for spec compliance")]
    client_id: Option<String>,
    username: Option<String>,
    password: Option<String>,
    #[expect(dead_code, reason = "accepted for spec compliance")]
    refresh_token: Option<String>,
    #[expect(dead_code, reason = "accepted for spec compliance")]
    access_type: Option<String>,
}

/// `OAuth2` token response for POST requests
///
/// Per the `OAuth2` token spec, the response field is `access_token` (not `token`).
#[derive(Debug, Serialize)]
struct OAuthTokenResponse {
    access_token: String,
    expires_in: u32,
    scope: Option<String>,
    issued_at: String,
}

/// CORS preflight for token endpoint
#[endpoint {
    method = OPTIONS,
    path = "/v0/auth/oci/token",
    unpublished = true,
}]
pub async fn auth_oci_token_options(
    _rqctx: RequestContext<ApiContext>,
) -> Result<CorsResponse, HttpError> {
    Ok(Endpoint::cors(&[Get.into(), Post.into()]))
}

/// OCI token endpoint (GET)
///
/// Authenticates via Basic auth and returns a short-lived JWT for OCI operations.
/// Supports four credential types:
/// - `email:api-key-jwt`: user authentication via API token
/// - `email:bencher_user_xxxxx`: user authentication via user API key
/// - `project-slug-or-uuid:bencher_run_xxxxx`: project key authentication
/// - `project-slug-or-uuid:registry-credential-jwt`: a registry credential, for a push alone
///
/// If no Basic auth credentials are provided, issues a public (anonymous) OCI token.
///
/// Accepts multiple `scope` query parameters (Docker 29+ / containerd sends these).
#[endpoint {
    method = GET,
    path = "/v0/auth/oci/token",
    unpublished = true,
}]
pub async fn auth_oci_token_get(
    rqctx: RequestContext<ApiContext>,
    query: Query<TokenQuery>,
) -> Result<Response<Body>, RegistryError> {
    let log = rqctx.log.clone();
    protocol_response(&log, auth_oci_token_get_inner(rqctx, query).await)
}

async fn auth_oci_token_get_inner(
    rqctx: RequestContext<ApiContext>,
    _query: Query<TokenQuery>,
) -> Result<Response<Body>, HttpError> {
    let context = rqctx.context();

    // Docker 29+ (containerd) sends multiple `scope` query params that Dropshot
    // can't deserialize into a scalar. Parse all scopes from the raw query string.
    let scopes = extract_scopes_from_query(rqctx.request.uri());
    let (repository, actions) = if scopes.is_empty() {
        (None, vec![])
    } else {
        parse_scopes(&scopes)?
    };

    let scope_str = scopes.first().map(String::as_str);
    let credentials = extract_basic_credentials(&rqctx)?;
    let jwt =
        dispatch_oci_token(&rqctx, context, scope_str, repository, actions, credentials).await?;

    let response = TokenResponse {
        token: jwt.into(),
        expires_in: OCI_TOKEN_TTL,
        issued_at: Utc::now().to_rfc3339(),
    };

    let body = serde_json::to_vec(&response)
        .map_err(|e| HttpError::for_internal_error(format!("Failed to serialize response: {e}")))?;

    Response::builder()
        .status(http::StatusCode::OK)
        .header(http::header::CONTENT_TYPE, "application/json")
        .header(http::header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
        .body(Body::from(body))
        .map_err(|e| HttpError::for_internal_error(format!("Failed to build response: {e}")))
}

/// OCI token endpoint (POST) — `OAuth2` token exchange
///
/// Accepts `application/x-www-form-urlencoded` body with `grant_type=password`.
/// Docker 29+ (containerd image store) uses this flow before falling back to GET.
#[endpoint {
    method = POST,
    path = "/v0/auth/oci/token",
    unpublished = true,
}]
pub async fn auth_oci_token_post(
    rqctx: RequestContext<ApiContext>,
    body: UntypedBody,
) -> Result<Response<Body>, OAuthError> {
    let log = rqctx.log.clone();
    protocol_response(&log, auth_oci_token_post_inner(rqctx, body).await)
}

async fn auth_oci_token_post_inner(
    rqctx: RequestContext<ApiContext>,
    body: UntypedBody,
) -> Result<Response<Body>, HttpError> {
    let body = body.read(&rqctx).await?;
    let context = rqctx.context();

    let Unquoted::<OAuthTokenForm>(form) =
        serde_urlencoded::from_bytes(body.as_bytes()).map_err(|e| {
            HttpError::for_client_error(
                Some(OAUTH_ERROR_INVALID_REQUEST.to_owned()),
                ClientErrorStatusCode::BAD_REQUEST,
                format!("Invalid form body: {e}"),
            )
        })?;

    if form.grant_type == "refresh_token" {
        return Err(HttpError::for_client_error(
            Some(OAUTH_ERROR_UNSUPPORTED_GRANT_TYPE.to_owned()),
            ClientErrorStatusCode::BAD_REQUEST,
            "Bencher does not issue refresh tokens".to_owned(),
        ));
    }

    if form.grant_type != "password" {
        return Err(HttpError::for_client_error(
            Some(OAUTH_ERROR_UNSUPPORTED_GRANT_TYPE.to_owned()),
            ClientErrorStatusCode::BAD_REQUEST,
            "Expected the grant type \"password\"".to_owned(),
        ));
    }

    let credentials = match (form.username, form.password) {
        (Some(username), Some(password)) if !username.is_empty() => Some((username, password)),
        _ => extract_basic_credentials(&rqctx)?,
    };

    let Some(credentials) = credentials else {
        return Err(HttpError::for_client_error(
            Some(OAUTH_ERROR_INVALID_REQUEST.to_owned()),
            ClientErrorStatusCode::BAD_REQUEST,
            "grant_type=password requires username and password".to_owned(),
        ));
    };

    // Containerd joins multiple scopes with spaces in the POST body:
    // form.Set("scope", strings.Join(scopes, " "))
    let (repository, actions) = if let Some(scope) = &form.scope {
        let scopes: Vec<String> = scope
            .split(' ')
            .filter(|s| !s.is_empty())
            .map(String::from)
            .collect();
        parse_scopes(&scopes)?
    } else {
        (None, vec![])
    };

    let scope_str = form.scope.as_ref().and_then(|s| s.split(' ').next());
    let jwt = dispatch_oci_token(
        &rqctx,
        context,
        scope_str,
        repository,
        actions,
        Some(credentials),
    )
    .await?;

    let response = OAuthTokenResponse {
        access_token: jwt.into(),
        expires_in: OCI_TOKEN_TTL,
        scope: form.scope,
        issued_at: Utc::now().to_rfc3339(),
    };

    let body = serde_json::to_vec(&response)
        .map_err(|e| HttpError::for_internal_error(format!("Failed to serialize response: {e}")))?;

    Response::builder()
        .status(http::StatusCode::OK)
        .header(http::header::CONTENT_TYPE, "application/json")
        .header(http::header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
        .body(Body::from(body))
        .map_err(|e| HttpError::for_internal_error(format!("Failed to build response: {e}")))
}

/// Dispatch to the appropriate token issuer based on credential type.
async fn dispatch_oci_token(
    rqctx: &RequestContext<ApiContext>,
    context: &ApiContext,
    scope: Option<&str>,
    repository: Option<String>,
    actions: Vec<OciAction>,
    credentials: Option<(String, String)>,
) -> Result<Jwt, HttpError> {
    if let Some((username, password)) = &credentials
        && let Ok(password) = password.parse::<Jwt>()
        && let Ok(claims) = context
            .token_key
            .validate_registry_credential(&password, context.clock.now())
    {
        return registry_credential_oci_token(
            rqctx, context, scope, username, claims, repository, actions,
        )
        .await;
    }
    match credentials {
        Some((username, password)) if password.starts_with(ProjectKey::PREFIX) => {
            if let (Ok(project), Ok(project_key)) = (
                username.parse::<ProjectResourceId>(),
                password.parse::<ProjectKey>(),
            ) {
                project_key_oci_token(
                    rqctx,
                    context,
                    scope,
                    &project,
                    &project_key,
                    repository,
                    actions,
                )
                .await
            } else {
                Err(unauthorized_with_www_authenticate(rqctx, scope))
            }
        },
        Some((username, password)) if password.starts_with(UserKey::PREFIX) => {
            if let (Ok(email), Ok(user_key)) =
                (username.parse::<Email>(), password.parse::<UserKey>())
            {
                user_key_oci_token(
                    rqctx, context, scope, &email, &user_key, repository, actions,
                )
                .await
            } else {
                Err(unauthorized_with_www_authenticate(rqctx, scope))
            }
        },
        Some((username, password)) => {
            if let (Ok(email), Ok(api_token)) = (username.parse::<Email>(), password.parse::<Jwt>())
            {
                auth_oci_token(
                    rqctx, context, scope, &email, &api_token, repository, actions,
                )
                .await
            } else {
                Err(unauthorized_with_www_authenticate(rqctx, scope))
            }
        },
        None => context
            .token_key
            .new_oci_public(OCI_TOKEN_TTL, repository, actions)
            .map_err(|e| {
                HttpError::for_internal_error(format!("Failed to create public OCI token: {e}"))
            }),
    }
}

/// Issue an authenticated OCI token after checking a deprecated user API token (JWT) by its row.
async fn auth_oci_token(
    rqctx: &RequestContext<ApiContext>,
    context: &ApiContext,
    scope: Option<&str>,
    email: &Email,
    api_token: &Jwt,
    repository: Option<String>,
    actions: Vec<OciAction>,
) -> Result<Jwt, HttpError> {
    // Not found, revoked, expired, and locked all fail closed inside `user_from_api_token`.
    let now = context.clock.now();
    let (query_user, query_token) =
        AuthUser::user_from_api_token(context, public_conn!(context), api_token)
            .map_err(|e| log_unauthorized_with_www_authenticate(rqctx, scope, &e))?;

    // Verify the email matches the token's owner
    if query_user.email != *email {
        return Err(unauthorized_with_www_authenticate(rqctx, scope));
    }

    context.rate_limiting.user_request(query_user.uuid)?;
    AuthUser::record_api_token_use(context, &query_token, now);

    slog::info!(
        &rqctx.log,
        "Issuing OCI user token via API token";
        "token_uuid" => %query_token.uuid,
        "user_uuid" => %query_user.uuid
    );

    user_oci_token(rqctx, context, scope, email, repository, actions).await
}

/// Issue an authenticated OCI token after validating a `bencher_user_*` API key.
async fn user_key_oci_token(
    rqctx: &RequestContext<ApiContext>,
    context: &ApiContext,
    scope: Option<&str>,
    email: &Email,
    user_key: &UserKey,
    repository: Option<String>,
    actions: Vec<OciAction>,
) -> Result<Jwt, HttpError> {
    // Validate the user key. Not found, revoked, expired, and locked all fail
    // closed inside `user_from_user_key` with distinct telemetry per reason.
    let (query_user, query_key) =
        AuthUser::user_from_user_key(context, public_conn!(context), user_key)
            .map_err(|e| log_unauthorized_with_www_authenticate(rqctx, scope, &e))?;

    // Verify the email matches the key owner
    if query_user.email != *email {
        return Err(unauthorized_with_www_authenticate(rqctx, scope));
    }

    context.rate_limiting.user_request(query_user.uuid)?;

    slog::info!(
        &rqctx.log,
        "Issuing OCI user token via user key";
        "user_key_uuid" => %query_key.uuid,
        "user_uuid" => %query_user.uuid
    );

    user_oci_token(rqctx, context, scope, email, repository, actions).await
}

/// Shared authorization for user-credential OCI tokens (API token or user key):
/// the admin gate for pull-only access, RBAC for claimed-org pushes, then minting.
/// The caller must already have verified that `email` belongs to the credential.
async fn user_oci_token(
    rqctx: &RequestContext<ApiContext>,
    context: &ApiContext,
    scope: Option<&str>,
    email: &Email,
    repository: Option<String>,
    actions: Vec<OciAction>,
) -> Result<Jwt, HttpError> {
    // Check admin status for pull-only requests
    // Only server admins can pull OCI images standalone (to prevent abuse of the registry).
    // When push is also requested, we keep pull because Docker's push protocol
    // requires pull access (HEAD blob checks) for the same repository.
    // The token is already repository-scoped, so pull is constrained to that single repo.
    if actions.contains(&OciAction::Pull) && !actions.contains(&OciAction::Push) {
        let conn = public_conn!(context);
        let query_user = QueryUser::get_with_email(conn, email)
            .map_err(|e| log_unauthorized_with_www_authenticate(rqctx, scope, &e))?;
        let auth_user = AuthUser::load(conn, query_user)
            .map_err(|e| log_unauthorized_with_www_authenticate(rqctx, scope, &e))?;

        if !auth_user.is_admin(&context.rbac) {
            return Err(HttpError::for_client_error(
                Some(OCI_ERROR_DENIED.to_owned()),
                ClientErrorStatusCode::FORBIDDEN,
                "Only server admins can pull OCI images".to_owned(),
            ));
        }
    }

    // Validate RBAC permissions for push if a repository is requested AND the organization is claimed.
    // A private project gets the token that a missing one does: every request that presents it
    // checks the user again.
    if actions.contains(&OciAction::Push)
        && let Some(repo_name) = &repository
        && let Ok(project_id) = repository_project(repo_name).parse::<ProjectResourceId>()
    {
        let conn = public_conn!(context);
        if let Ok(query_project) = QueryProject::from_resource_id(conn, &project_id)
            && query_project.is_public()
        {
            let is_claimed = query_project
                .organization(conn)
                .map_err(|e| {
                    HttpError::for_internal_error(format!("Failed to query organization: {e}"))
                })?
                .is_claimed(conn)
                .map_err(|e| {
                    HttpError::for_internal_error(format!(
                        "Failed to check organization claim status: {e}"
                    ))
                })?;

            if is_claimed {
                let query_user = QueryUser::get_with_email(conn, email)
                    .map_err(|e| log_unauthorized_with_www_authenticate(rqctx, scope, &e))?;
                let auth_user = AuthUser::load(conn, query_user)
                    .map_err(|e| log_unauthorized_with_www_authenticate(rqctx, scope, &e))?;

                check_create(rqctx, &query_project, &auth_user, repo_name)?;
            }
        }
    }

    context
        .token_key
        .new_oci_auth(email.clone(), OCI_TOKEN_TTL, repository, actions)
        .map_err(|e| HttpError::for_internal_error(format!("Failed to create OCI token: {e}")))
}

/// Refuse a user who may not push to the project's repository.
fn check_create(
    rqctx: &RequestContext<ApiContext>,
    query_project: &QueryProject,
    auth_user: &AuthUser,
    repository: &str,
) -> Result<(), HttpError> {
    query_project
        .try_allowed(&rqctx.context().rbac, auth_user, Permission::Create)
        .inspect_err(|e| {
            slog::info!(&rqctx.log, "OCI RBAC check failed"; "error" => %e);
        })
        .map_err(|_err| {
            HttpError::for_client_error(
                Some(OCI_ERROR_DENIED.to_owned()),
                ClientErrorStatusCode::FORBIDDEN,
                format!(
                    "Access denied to repository: {repository}. You need Create permission to push.",
                ),
            )
        })
}

/// Create a 401 Unauthorized error with WWW-Authenticate header
///
/// Per the OCI Distribution Spec, when authentication is required,
/// the registry returns 401 with a WWW-Authenticate header indicating
/// how to obtain a token.
pub fn unauthorized_with_www_authenticate(
    rqctx: &RequestContext<ApiContext>,
    scope: Option<&str>,
) -> HttpError {
    use std::fmt::Write as _;

    let context = rqctx.context();
    let registry_url = context.registry_url();

    // Use the configured registry URL for the service and realm
    let Some(service) = registry_url.host_str() else {
        return issue_error(
            "Missing registry URL host",
            "The configured registry_url has no host component",
            "registry_url.host_str() returned None",
        );
    };
    let realm = format!("{registry_url}v0/auth/oci/token");

    let mut www_auth = format!("Bearer realm=\"{realm}\",service=\"{service}\"");
    if let Some(scope) = scope {
        // Sanitize scope to prevent header injection via embedded quotes
        let sanitized_scope = scope.replace('"', "");
        // Using write! to avoid extra allocation per clippy::format_push_string
        _ = write!(www_auth, ",scope=\"{sanitized_scope}\"");
    }

    let mut error = HttpError::for_client_error(
        Some(OCI_ERROR_UNAUTHORIZED.to_owned()),
        ClientErrorStatusCode::UNAUTHORIZED,
        "Authentication required".to_owned(),
    );

    // Best-effort: header may fail if value is not valid ASCII
    _ = error.add_header(http::header::WWW_AUTHENTICATE, &www_auth);

    error
}

pub fn log_unauthorized_with_www_authenticate(
    rqctx: &RequestContext<ApiContext>,
    scope: Option<&str>,
    error: &dyn std::fmt::Display,
) -> HttpError {
    slog::info!(&rqctx.log, "OCI auth failed"; "error" => %error);
    unauthorized_with_www_authenticate(rqctx, scope)
}

/// Issue a project-scoped OCI token after validating a project key.
async fn project_key_oci_token(
    rqctx: &RequestContext<ApiContext>,
    context: &ApiContext,
    scope: Option<&str>,
    project_rid: &ProjectResourceId,
    project_key: &ProjectKey,
    repository: Option<String>,
    actions: Vec<OciAction>,
) -> Result<Jwt, HttpError> {
    // Pull-only requests are not allowed for project key auth.
    // Only bare metal runners should be pulling, and they use runner tokens.
    if actions.contains(&OciAction::Pull) && !actions.contains(&OciAction::Push) {
        return Err(HttpError::for_client_error(
            Some(OCI_ERROR_DENIED.to_owned()),
            ClientErrorStatusCode::FORBIDDEN,
            "Project keys cannot be used for pull-only access. Use a runner token to pull."
                .to_owned(),
        ));
    }

    let key_hash = ProjectKeyHash::from(project_key);
    let now = context.clock.now();

    let query_key = QueryProjectKey::from_hash(public_conn!(context), &key_hash, now)
        .map_err(|e| log_unauthorized_with_www_authenticate(rqctx, scope, &e))?;

    let query_project = QueryProject::get(public_conn!(context), query_key.project_id)
        .map_err(|e| log_unauthorized_with_www_authenticate(rqctx, scope, &e))?;

    if !query_project.matches_resource_id(project_rid) {
        return Err(unauthorized_with_www_authenticate(rqctx, scope));
    }

    // If scope specifies a repository, verify it is in the key's project
    if let Some(repo_name) = &repository
        && !repository_project(repo_name)
            .parse::<ProjectResourceId>()
            .is_ok_and(|repo_rid| query_project.matches_resource_id(&repo_rid))
    {
        return Err(HttpError::for_client_error(
            Some(OCI_ERROR_DENIED.to_owned()),
            ClientErrorStatusCode::FORBIDDEN,
            "Project key is not authorized for the requested repository".to_owned(),
        ));
    }

    context.rate_limiting.project_request(query_project.uuid)?;

    slog::info!(
        &rqctx.log,
        "Issuing OCI project token via project key";
        "project_key_uuid" => %query_key.uuid,
        "project_uuid" => %query_project.uuid
    );

    context
        .token_key
        .new_oci_project(
            query_project.uuid,
            RegistryParent::ProjectKey(query_key.uuid),
            OCI_TOKEN_TTL,
            repository,
            actions,
        )
        .map_err(|e| {
            HttpError::for_internal_error(format!("Failed to create OCI project token: {e}"))
        })
}

/// Issue a token for a push to the project of a registry credential, after validating the credential
/// that it was made with, as it is now.
async fn registry_credential_oci_token(
    rqctx: &RequestContext<ApiContext>,
    context: &ApiContext,
    scope: Option<&str>,
    username: &str,
    claims: RegistryCredentialClaims,
    repository: Option<String>,
    actions: Vec<OciAction>,
) -> Result<Jwt, HttpError> {
    let RegistryCredentialClaims {
        sub: project_uuid,
        parent,
        ..
    } = claims;
    let unauthorized = |e| log_unauthorized_with_www_authenticate(rqctx, scope, &e);
    let (query_project, auth_user, sender) = {
        let conn = public_conn!(context);
        let query_project =
            QueryProject::from_resource_id(conn, &ProjectResourceId::Uuid(project_uuid))
                .map_err(unauthorized)?;
        let auth_user =
            registry::authenticate(context, conn, &query_project, parent).map_err(unauthorized)?;
        (
            query_project,
            auth_user,
            SetupSender::of_parent(conn, parent),
        )
    };
    // The credential counts as the one that it was made with: a person's, or the project's own.
    let user_uuid = auth_user.as_ref().map(|auth_user| auth_user.user.uuid);
    if let Some(user_uuid) = user_uuid {
        context.rate_limiting.user_request(user_uuid)?;
    } else {
        context.rate_limiting.project_request(project_uuid)?;
    }
    if let Some(auth_user) = auth_user {
        let repository = repository.as_deref().unwrap_or(query_project.slug.as_ref());
        // A private project that refuses the user is answered as one that was deleted.
        check_create(rqctx, &query_project, &auth_user, repository).map_err(|e| {
            if query_project.is_public() {
                e
            } else {
                unauthorized(e)
            }
        })?;
    }

    let names_project = |name: &str| {
        name.parse::<ProjectResourceId>()
            .is_ok_and(|resource_id| query_project.matches_resource_id(&resource_id))
    };
    if !names_project(username) {
        return Err(unauthorized_with_www_authenticate(rqctx, scope));
    }
    if let Some(repository) = &repository
        && !names_project(repository_project(repository))
    {
        return Err(HttpError::for_client_error(
            Some(OCI_ERROR_DENIED.to_owned()),
            ClientErrorStatusCode::FORBIDDEN,
            "Registry credential is not authorized for the requested repository".to_owned(),
        ));
    }
    if actions.contains(&OciAction::Pull) && !actions.contains(&OciAction::Push) {
        return Err(HttpError::for_client_error(
            Some(OCI_ERROR_DENIED.to_owned()),
            ClientErrorStatusCode::FORBIDDEN,
            "Registry credentials cannot be used for pull-only access. Use a runner token to pull."
                .to_owned(),
        ));
    }

    // The parent was read above, so this fails only when it has gone since
    QueryProjectSetup::note(context, query_project.id, sender.ok()).await;

    slog::info!(
        &rqctx.log,
        "Issuing OCI push token via registry credential";
        "parent" => ?parent,
        "project_uuid" => %project_uuid
    );

    context
        .token_key
        .new_oci_push(
            context.clock.now(),
            project_uuid,
            user_uuid,
            parent,
            OCI_TOKEN_TTL,
            OciScopeClaims {
                repository,
                actions,
            },
        )
        .map_err(|e| HttpError::for_internal_error(format!("Failed to create OCI push token: {e}")))
}

/// Extract raw username and password from Basic auth header.
///
/// Returns `Ok(None)` if no Authorization header or non-Basic scheme (anonymous).
/// Returns `Ok(Some(...))` if valid Basic credentials were extracted.
/// Returns `Err(...)` if the header is Basic but the payload is malformed.
fn extract_basic_credentials(
    rqctx: &RequestContext<ApiContext>,
) -> Result<Option<(String, String)>, HttpError> {
    let headers = rqctx.request.headers();
    let Some(auth_header) = headers.get(http::header::AUTHORIZATION) else {
        return Ok(None);
    };
    let auth_str = auth_header
        .to_str()
        .inspect_err(|e| {
            slog::info!(&rqctx.log, "Invalid Authorization header encoding"; "error" => %e);
        })
        .map_err(|_err| unauthorized_with_www_authenticate(rqctx, None))?;
    let Some((scheme, credentials)) = auth_str.split_once(' ') else {
        return Ok(None);
    };
    if !scheme.eq_ignore_ascii_case("Basic") {
        return Ok(None);
    }
    let decoded = STANDARD
        .decode(credentials)
        .inspect_err(|e| {
            slog::info!(&rqctx.log, "Invalid base64 in Basic auth"; "error" => %e);
        })
        .map_err(|_err| unauthorized_with_www_authenticate(rqctx, None))?;
    let decoded_str = String::from_utf8(decoded)
        .inspect_err(|e| {
            slog::info!(&rqctx.log, "Invalid UTF-8 in Basic auth"; "error" => %e);
        })
        .map_err(|_err| unauthorized_with_www_authenticate(rqctx, None))?;
    let Some((username, password)) = decoded_str.split_once(':') else {
        slog::info!(&rqctx.log, "Missing colon in Basic auth credentials");
        return Err(unauthorized_with_www_authenticate(rqctx, None));
    };
    Ok(Some((username.to_owned(), password.to_owned())))
}

/// Parse multiple OCI scope strings into a single repository + its actions.
///
/// Docker 29+ (containerd) sends multiple `scope` query params, e.g.:
/// `scope=repository:proj:pull&scope=repository:proj:pull,push`
///
/// The issued token is single-repository, so we select one target repository
/// and union the actions requested for it:
/// - The target is the repository of the first scope that asks for `push`.
///   A push that may mount a layer from another repository also asks to pull
///   that source, and containerd sorts its scopes, so the source can come first.
/// - Without a `push` scope, the target is the first scope that names a repository.
/// - Actions are unioned **only** from scopes whose repository is in the
///   target's project, since the token is valid for every repository of that project.
///   Scopes for *other* projects (or any repository-less scope)
///   are dropped, so they can never widen the token's actions.
fn parse_scopes(scopes: &[String]) -> Result<(Option<String>, Vec<OciAction>), HttpError> {
    // Parse every scope first so a malformed scope still errors, as before.
    let parsed: Vec<(Option<String>, Vec<OciAction>)> = scopes
        .iter()
        .map(|s| parse_scope(s))
        .collect::<Result<_, _>>()?;

    let target = parsed
        .iter()
        .find(|(repo, actions)| repo.is_some() && actions.contains(&OciAction::Push))
        .or_else(|| parsed.iter().find(|(repo, _)| repo.is_some()))
        .and_then(|(repo, _)| repo.clone());

    let target_project = target.as_deref().map(repository_project);
    let mut actions = Vec::new();
    for (repo, scope_actions) in parsed {
        if repo.as_deref().map(repository_project) == target_project {
            for action in scope_actions {
                if !actions.contains(&action) {
                    actions.push(action);
                }
            }
        }
    }

    Ok((target, actions))
}

/// The project of a registry repository, `<project>` or `<project>/<name>`
pub fn repository_project(repository: &str) -> &str {
    repository
        .split_once('/')
        .map_or(repository, |(project, _name)| project)
}

/// Parse a single OCI scope string into repository and actions.
///
/// Format: "repository:name:actions" where actions is comma-separated
/// Example: "repository:org/project:pull,push"
fn parse_scope(scope: &str) -> Result<(Option<String>, Vec<OciAction>), HttpError> {
    let parts: Vec<&str> = scope.split(':').collect();

    let [resource_type, repository_name, actions_str] = parts.as_slice() else {
        return Err(HttpError::for_client_error(
            None,
            ClientErrorStatusCode::BAD_REQUEST,
            format!("Invalid scope format: {scope}. Expected: repository:name:actions"),
        ));
    };

    if *resource_type != "repository" {
        return Err(HttpError::for_client_error(
            None,
            ClientErrorStatusCode::BAD_REQUEST,
            format!("Unsupported scope type: {resource_type}. Only 'repository' is supported."),
        ));
    }

    let actions: Vec<OciAction> = actions_str
        .split(',')
        .map(str::trim)
        .filter(|a| !a.is_empty())
        .map(|a| match a {
            "pull" => Ok(OciAction::Pull),
            "push" => Ok(OciAction::Push),
            _ => Err(HttpError::for_client_error(
                None,
                ClientErrorStatusCode::BAD_REQUEST,
                format!("Unknown action: {a}. Supported: pull, push"),
            )),
        })
        .collect::<Result<Vec<_>, _>>()?;

    Ok((Some((*repository_name).to_owned()), actions))
}

/// Extract all `scope` query parameter values from a URI.
///
/// Docker 29+ (containerd) sends multiple `scope` query params, e.g.:
/// `?scope=repository:proj:pull&scope=repository:proj:pull,push`
///
/// Dropshot's `Query<T>` requires scalar types, so we parse the raw query string.
fn extract_scopes_from_query(uri: &http::Uri) -> Vec<String> {
    let Some(query) = uri.query() else {
        return Vec::new();
    };
    serde_urlencoded::from_str::<Vec<(String, String)>>(query)
        .unwrap_or_default()
        .into_iter()
        .filter(|(key, _)| key == "scope")
        .map(|(_, value)| value)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_scope_valid() {
        let (repo, actions) = parse_scope("repository:org/project:pull,push").unwrap();
        assert_eq!(repo, Some("org/project".to_owned()));
        assert_eq!(actions, vec![OciAction::Pull, OciAction::Push]);
    }

    #[test]
    fn parse_scope_single_action() {
        let (repo, actions) = parse_scope("repository:myrepo:pull").unwrap();
        assert_eq!(repo, Some("myrepo".to_owned()));
        assert_eq!(actions, vec![OciAction::Pull]);
    }

    #[test]
    fn parse_scope_invalid_format() {
        parse_scope("invalid").unwrap_err();
    }

    #[test]
    fn parse_scope_invalid_resource_type() {
        parse_scope("image:myrepo:pull").unwrap_err();
    }

    #[test]
    fn parse_scope_invalid_action() {
        parse_scope("repository:myrepo:delete").unwrap_err();
    }

    #[test]
    fn parse_scope_sanitizes_quotes() {
        let (repo, actions) = parse_scope("repository:org/project:pull").unwrap();
        assert_eq!(repo, Some("org/project".to_owned()));
        assert_eq!(actions, vec![OciAction::Pull]);
    }

    #[test]
    fn parse_scopes_merges_actions() {
        let scopes = vec![
            "repository:the-computer:pull".to_owned(),
            "repository:the-computer:pull,push".to_owned(),
        ];
        let (repo, actions) = parse_scopes(&scopes).unwrap();
        assert_eq!(repo, Some("the-computer".to_owned()));
        assert_eq!(actions, vec![OciAction::Pull, OciAction::Push]);
    }

    #[test]
    fn parse_scopes_single() {
        let scopes = vec!["repository:myrepo:push".to_owned()];
        let (repo, actions) = parse_scopes(&scopes).unwrap();
        assert_eq!(repo, Some("myrepo".to_owned()));
        assert_eq!(actions, vec![OciAction::Push]);
    }

    #[test]
    fn parse_scopes_empty() {
        let scopes: Vec<String> = vec![];
        let (repo, actions) = parse_scopes(&scopes).unwrap();
        assert_eq!(repo, None);
        assert_eq!(actions, Vec::new());
    }

    // containerd sorts its scopes, so a mount source can come before the push target.
    #[test]
    fn parse_scopes_push_repo_first() {
        let scopes = vec![
            "repository:repo-b:pull,push".to_owned(),
            "repository:repo-a:pull".to_owned(),
        ];
        let (repo, actions) = parse_scopes(&scopes).unwrap();
        assert_eq!(repo, Some("repo-b".to_owned()));
        assert_eq!(actions, vec![OciAction::Pull, OciAction::Push]);
    }

    #[test]
    fn parse_scopes_push_repo_last() {
        let scopes = vec![
            "repository:repo-a:pull".to_owned(),
            "repository:repo-b:pull,push".to_owned(),
        ];
        let (repo, actions) = parse_scopes(&scopes).unwrap();
        assert_eq!(repo, Some("repo-b".to_owned()));
        assert_eq!(actions, vec![OciAction::Pull, OciAction::Push]);
    }

    #[test]
    fn parse_scopes_push_repo_among_three() {
        let scopes = vec![
            "repository:repo-a:pull".to_owned(),
            "repository:repo-b:push".to_owned(),
            "repository:repo-c:pull".to_owned(),
        ];
        let (repo, actions) = parse_scopes(&scopes).unwrap();
        assert_eq!(repo, Some("repo-b".to_owned()));
        assert_eq!(actions, vec![OciAction::Push]);
    }

    #[test]
    fn parse_scopes_push_repo_merges_own_scopes() {
        let scopes = vec![
            "repository:repo-a:pull".to_owned(),
            "repository:repo-b:pull".to_owned(),
            "repository:repo-b:push".to_owned(),
        ];
        let (repo, actions) = parse_scopes(&scopes).unwrap();
        assert_eq!(repo, Some("repo-b".to_owned()));
        assert_eq!(actions, vec![OciAction::Pull, OciAction::Push]);
    }

    // A token is valid for every repository of its project, so the scopes of the target's project join it.
    #[test]
    fn parse_scopes_merges_by_project() {
        let scopes = vec![
            "repository:proj/base:pull".to_owned(),
            "repository:proj/api:push".to_owned(),
            "repository:other/api:pull,push".to_owned(),
            "repository:proj-other:pull".to_owned(),
        ];
        let (repo, actions) = parse_scopes(&scopes).unwrap();
        assert_eq!(repo, Some("proj/api".to_owned()));
        assert_eq!(actions, vec![OciAction::Pull, OciAction::Push]);
    }

    #[test]
    fn parse_scopes_first_push_repo_wins() {
        let scopes = vec![
            "repository:repo-a:pull".to_owned(),
            "repository:repo-b:push".to_owned(),
            "repository:repo-c:pull,push".to_owned(),
        ];
        let (repo, actions) = parse_scopes(&scopes).unwrap();
        assert_eq!(repo, Some("repo-b".to_owned()));
        assert_eq!(actions, vec![OciAction::Push]);
    }

    #[test]
    fn parse_scopes_no_push_keeps_first_repo() {
        let scopes = vec![
            "repository:repo-a:pull".to_owned(),
            "repository:repo-b:pull".to_owned(),
        ];
        let (repo, actions) = parse_scopes(&scopes).unwrap();
        assert_eq!(repo, Some("repo-a".to_owned()));
        assert_eq!(actions, vec![OciAction::Pull]);
    }

    // Multiple scopes for the same (target) repository still union, in order.
    #[test]
    fn parse_scopes_unions_same_repo_in_order() {
        let scopes = vec![
            "repository:r:push".to_owned(),
            "repository:r:pull".to_owned(),
        ];
        let (repo, actions) = parse_scopes(&scopes).unwrap();
        assert_eq!(repo, Some("r".to_owned()));
        assert_eq!(actions, vec![OciAction::Push, OciAction::Pull]);
    }
}
