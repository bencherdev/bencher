use bencher_json::{OAuthIssuer, ProjectSlug, SetupRefusalReason};
use bencher_schema::{
    context::{ApiContext, OAuthCredential},
    error::{InsertRefusal, issue_error},
    model::user::oauth::OAuthGrantFailure,
};
use dropshot::{Body, ClientErrorStatusCode, ErrorStatusCode, HttpError, RequestContext};
use http::{Response, StatusCode};
use slog::Logger;

use crate::{
    judge::SetupRefusal,
    response::{oauth_error, setup_error},
};

/// Why the token or revocation endpoint refused a request (RFC 6749, section 5.2).
/// Every description is fixed text that never quotes the request.
#[derive(Debug)]
pub(crate) enum TokenError {
    Request(InvalidRequest),
    Client,
    GrantType,
    Grant(GrantRefusal),
    /// The code is good, and what it was approved for cannot be set up now.
    Setup {
        reason: SetupRefusalReason,
        /// The project that has the other visibility.
        project: Option<ProjectSlug>,
    },
    Scope,
    Target,
    Throttled,
    Server,
    /// The database was locked, so a retry may succeed.
    Unavailable,
}

impl TokenError {
    pub(crate) fn server(error: diesel::result::Error) -> Self {
        let error = issue_error(
            "Failed to answer an OAuth token request",
            "Failed to answer an OAuth token request:",
            error,
        );
        if error.status_code == ErrorStatusCode::SERVICE_UNAVAILABLE {
            Self::Unavailable
        } else {
            Self::Server
        }
    }

    /// The pool reports its own failures, so this one is not reported again.
    pub(crate) fn pool(_reported: HttpError) -> Self {
        Self::Server
    }

    /// A failure on the way to a setup, which was reported where it happened.
    fn reported(error: &HttpError) -> Self {
        if error.status_code == ErrorStatusCode::SERVICE_UNAVAILABLE {
            Self::Unavailable
        } else if error.status_code == ClientErrorStatusCode::TOO_MANY_REQUESTS {
            Self::Throttled
        } else {
            Self::Server
        }
    }

    /// The same, for a read of Stripe or GitHub. The answer leaves its cause out, as every error of
    /// the token endpoint does, so the log has it.
    pub(crate) fn unread(log: &Logger, error: &HttpError) -> Self {
        slog::warn!(
            log,
            "Failed to read the setup of a code: {}",
            error.internal_message
        );
        Self::reported(error)
    }

    pub(crate) fn write(refusal: InsertRefusal) -> Self {
        match refusal {
            InsertRefusal::Diesel(error) => Self::server(error),
            InsertRefusal::Refused(error) => Self::reported(&error),
        }
    }

    /// The refusal, charged to the caller's address when the request named no known code or
    /// token, which makes it anonymous; over the address's limit, it is refused for that instead.
    /// Any other refusal was charged to the code or token it named.
    pub(crate) fn charged(self, rqctx: &RequestContext<ApiContext>) -> Self {
        if self.is_anonymous() {
            charge_address(rqctx).err().unwrap_or(self)
        } else {
            self
        }
    }

    fn is_anonymous(&self) -> bool {
        matches!(
            self,
            Self::Request(_)
                | Self::Client
                | Self::GrantType
                | Self::Target
                | Self::Grant(GrantRefusal::UnknownCode | GrantRefusal::UnknownToken)
        )
    }

    pub(crate) fn into_response(
        self,
        log: &Logger,
        issuer: &OAuthIssuer,
    ) -> Result<Response<Body>, HttpError> {
        slog::info!(log, "OAuth token request refused";
            "error" => self.code(),
            "reason" => ?self,
        );
        #[cfg(feature = "otel")]
        bencher_otel::ApiMeter::increment(bencher_otel::ApiCounter::OAuthTokenFailed(
            (&self).into(),
        ));
        let (status, code, description) = (self.status(), self.code(), self.description());
        if let Self::Setup { reason, project } = &self {
            return setup_error(status, code, description, *reason, project.as_ref());
        }
        oauth_error(status, code, description, issuer)
    }

    fn status(&self) -> StatusCode {
        match self {
            Self::Request(_)
            | Self::GrantType
            | Self::Grant(_)
            | Self::Setup { .. }
            | Self::Scope
            | Self::Target => StatusCode::BAD_REQUEST,
            Self::Client => StatusCode::UNAUTHORIZED,
            Self::Throttled => StatusCode::TOO_MANY_REQUESTS,
            Self::Server => StatusCode::INTERNAL_SERVER_ERROR,
            Self::Unavailable => StatusCode::SERVICE_UNAVAILABLE,
        }
    }

    fn code(&self) -> &'static str {
        match self {
            Self::Request(_) => "invalid_request",
            Self::Client => "invalid_client",
            Self::GrantType => "unsupported_grant_type",
            Self::Grant(_) => "invalid_grant",
            Self::Setup { .. } => "setup_refused",
            Self::Scope => "invalid_scope",
            Self::Target => "invalid_target",
            Self::Throttled | Self::Unavailable => "temporarily_unavailable",
            Self::Server => "server_error",
        }
    }

    fn description(&self) -> &'static str {
        match self {
            Self::Request(invalid) => invalid.description(),
            Self::Client => {
                "Only public clients are supported: send client_id, and no client credentials"
            },
            Self::GrantType => {
                "Only the authorization_code and refresh_token grant types are supported"
            },
            Self::Grant(_) => {
                "The authorization code or refresh token is invalid, expired, revoked, or was issued to another client"
            },
            Self::Setup { reason, .. } => match reason {
                SetupRefusalReason::ProjectGone => "The project of the setup was deleted",
                SetupRefusalReason::OrganizationGone => "The organization of the setup was deleted",
                SetupRefusalReason::RoleLost => {
                    "The user who approved the setup no longer has the role that it needs"
                },
                SetupRefusalReason::CreationLimit => {
                    "The setup needs a new project, and there are too many new ones"
                },
                SetupRefusalReason::OtherVisibility => {
                    "Another approval of the same setup made its project with the other visibility"
                },
                SetupRefusalReason::PlanEnded => {
                    "The organization of the setup does not have the plan or the license that it needs"
                },
            },
            Self::Scope => "The scope asked for is more than the user granted",
            Self::Target => "The resource is not one this server issues tokens for",
            Self::Throttled => "Too many requests, please try again later",
            Self::Server => "The request could not be completed, please try again",
            Self::Unavailable => "The server is temporarily unavailable, please try again",
        }
    }
}

impl From<SetupRefusal> for TokenError {
    fn from(refusal: SetupRefusal) -> Self {
        Self::Setup {
            reason: refusal.reason(),
            project: match refusal {
                SetupRefusal::OtherVisibility(project, _) => Some(project),
                SetupRefusal::ProjectGone(_)
                | SetupRefusal::OrganizationGone(_)
                | SetupRefusal::RoleLost
                | SetupRefusal::CreationLimit(_)
                | SetupRefusal::PlanEnded(_) => None,
            },
        }
    }
}

/// Charge a refusal that revokes nothing to the known code or token it named, refusing it for that
/// instead once that credential is over its limit.
pub(crate) fn charge_refusal(
    context: &ApiContext,
    credential: OAuthCredential,
) -> Result<(), TokenError> {
    context
        .rate_limiting
        .oauth_refusal(credential)
        .map_err(|_err| TokenError::Throttled)
}

/// Charge an anonymous request to its address, refusing it once the address is over its limit.
pub(crate) fn charge_address(rqctx: &RequestContext<ApiContext>) -> Result<(), TokenError> {
    if let Some(remote_ip) = rqctx
        .context()
        .remote_ip(&rqctx.log, rqctx.request.headers())
    {
        rqctx
            .context()
            .rate_limiting
            .public_request(remote_ip)
            .map_err(|_err| TokenError::Throttled)?;
    }
    Ok(())
}

/// What is wrong with a malformed request.
#[derive(Debug, Clone, Copy)]
pub(crate) enum InvalidRequest {
    Repeated,
    GrantType,
    CodeParameters,
    CodeVerifier,
    RefreshParameters,
    RevokeParameters,
}

impl InvalidRequest {
    fn description(self) -> &'static str {
        match self {
            Self::Repeated => "A request parameter is repeated",
            Self::GrantType => "The grant_type parameter is required",
            Self::CodeParameters => {
                "The code, client_id, and code_verifier parameters are required"
            },
            Self::CodeVerifier => {
                "The code_verifier parameter must be 43 to 128 unreserved characters"
            },
            Self::RefreshParameters => "The refresh_token and client_id parameters are required",
            Self::RevokeParameters => "The token and client_id parameters are required",
        }
    }
}

/// Why an authorization code or refresh token was refused, for logs and telemetry only:
/// the client always hears the same `invalid_grant`.
#[derive(Debug, Clone, Copy)]
pub(crate) enum GrantRefusal {
    UnknownCode,
    CodeReused,
    CodeExpired,
    OtherClient,
    RedirectUri,
    Resource,
    CodeVerifier,
    ResourceUnserved,
    UnlistedClient,
    UnknownToken,
    /// Known when read, gone by the time it was written.
    Vanished,
    /// The request proposes a setup, and nobody chose what it is for.
    NoChoice,
    TokenKind,
    TokenReused,
    TokenExpired,
    Grant(OAuthGrantFailure),
}

#[cfg(feature = "otel")]
impl From<&TokenError> for bencher_otel::OAuthTokenFailureReason {
    fn from(error: &TokenError) -> Self {
        match error {
            TokenError::Request(_) => Self::InvalidRequest,
            TokenError::Client => Self::InvalidClient,
            TokenError::GrantType => Self::UnsupportedGrantType,
            TokenError::Grant(refusal) => (*refusal).into(),
            TokenError::Setup { .. } => Self::SetupRefused,
            TokenError::Scope => Self::InvalidScope,
            TokenError::Target => Self::InvalidTarget,
            TokenError::Throttled => Self::Throttled,
            TokenError::Server | TokenError::Unavailable => Self::ServerError,
        }
    }
}

#[cfg(feature = "otel")]
impl From<GrantRefusal> for bencher_otel::OAuthTokenFailureReason {
    fn from(refusal: GrantRefusal) -> Self {
        match refusal {
            GrantRefusal::UnknownCode => Self::UnknownCode,
            GrantRefusal::CodeReused => Self::CodeReused,
            GrantRefusal::CodeExpired => Self::CodeExpired,
            GrantRefusal::OtherClient => Self::OtherClient,
            GrantRefusal::RedirectUri => Self::RedirectUri,
            GrantRefusal::Resource => Self::Resource,
            GrantRefusal::CodeVerifier => Self::CodeVerifier,
            GrantRefusal::ResourceUnserved => Self::ResourceUnserved,
            GrantRefusal::UnlistedClient => Self::UnlistedClient,
            GrantRefusal::UnknownToken => Self::UnknownToken,
            GrantRefusal::Vanished => Self::Vanished,
            GrantRefusal::NoChoice => Self::NoChoice,
            GrantRefusal::TokenKind => Self::TokenKind,
            GrantRefusal::TokenReused => Self::TokenReused,
            GrantRefusal::TokenExpired => Self::TokenExpired,
            GrantRefusal::Grant(OAuthGrantFailure::Revoked) => Self::GrantRevoked,
            GrantRefusal::Grant(OAuthGrantFailure::Expired) => Self::GrantExpired,
            GrantRefusal::Grant(OAuthGrantFailure::Locked) => Self::Locked,
            GrantRefusal::Grant(OAuthGrantFailure::KeyRevoked) => Self::KeyRevoked,
            GrantRefusal::Grant(OAuthGrantFailure::KeyExpired) => Self::KeyExpired,
        }
    }
}
