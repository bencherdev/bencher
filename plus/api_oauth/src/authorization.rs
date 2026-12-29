use bencher_endpoint::{CorsResponse, Endpoint, Get, Post, ResponseOk, SecretBody};
use bencher_json::{
    DateTime, JsonOAuthAuthorization, JsonOAuthDecision, JsonOAuthRedirect, Jwt,
    OAuthAuthorizationUuid, OAuthCode, OAuthCodeHash, OAuthScope, ProjectKey, ProjectUuid, UserKey,
};
use bencher_schema::{
    context::{ApiContext, OAuthServer},
    error::{ErrorCode, api_error, invalid_credential, issue_error},
    model::user::{
        auth::{AuthCredential, AuthUser, BearerToken},
        oauth_authorization::{OAuthAnswer, QueryOAuthAuthorization},
        oauth_setup::{OAuthSetupEnd, QueryOAuthSetup},
        session::cookie::CookieCredential,
    },
    public_conn, write_transaction,
};
use diesel::OptionalExtension as _;
use dropshot::{Body, HttpError, Path, RequestContext, endpoint};
use http::Response;
use schemars::JsonSchema;
use serde::Deserialize;

use crate::{
    checkout::abandon,
    press::press,
    response::{client_redirect, json},
};

pub(crate) const NOT_FOUND: &str = "No such request to connect, or it expired";
pub(crate) const ANSWERED: &str = "This request to connect has already been answered";
pub(crate) const CLI_NEEDS_A_SESSION: &str =
    "Only a browser session can approve the Bencher CLI. Sign in to approve it.";
const NO_SETUP: &str = "This request proposes no setup, so it takes no choices for one";
const CLI_NEEDS_A_SERVER_ADMIN: &str = "Only a server admin can approve the Bencher CLI as admin";

#[derive(Deserialize, JsonSchema)]
pub struct OAuthAuthorizationParams {
    /// The UUID of an app's request to connect.
    pub authorization: OAuthAuthorizationUuid,
}

#[endpoint {
    method = OPTIONS,
    path = "/v0/oauth/authorizations/{authorization}",
    unpublished = true,
}]
pub async fn oauth_authorization_options(
    _rqctx: RequestContext<ApiContext>,
    _path_params: Path<OAuthAuthorizationParams>,
) -> Result<CorsResponse, HttpError> {
    Ok(Endpoint::cors(&[Get.into(), Post.into()]))
}

/// View a request to connect
///
/// View an app's pending request to connect to a user's account, for the consent page.
/// A request with a setup is viewed however it ended, for as long as the setup is kept.
#[endpoint {
    method = GET,
    path = "/v0/oauth/authorizations/{authorization}",
    unpublished = true,
}]
pub async fn oauth_authorization_get(
    rqctx: RequestContext<ApiContext>,
    path_params: Path<OAuthAuthorizationParams>,
) -> Result<ResponseOk<JsonOAuthAuthorization>, HttpError> {
    let context = rqctx.context();
    charge_public_request(&rqctx)?;
    let OAuthAuthorizationParams { authorization } = path_params.into_inner();
    let now = context.clock.now();
    let (authorization, setup, project) = with_setup(context, authorization).await?;
    let setup = if let Some(setup) = setup {
        Some(setup.into_json(&authorization, project, now))
    } else {
        check_live(&authorization, now)?;
        if authorization.is_answered() {
            return Err(api_error(ErrorCode::OAuthRequestAnswered, ANSWERED));
        }
        None
    };
    Ok(Get::pub_response_ok(
        authorization.into_json(context.oauth.as_ref(), setup),
    ))
}

/// A request, with its setup and the project that the setup made.
pub(crate) async fn with_setup(
    context: &ApiContext,
    uuid: OAuthAuthorizationUuid,
) -> Result<
    (
        QueryOAuthAuthorization,
        Option<QueryOAuthSetup>,
        Option<ProjectUuid>,
    ),
    HttpError,
> {
    QueryOAuthAuthorization::with_setup(public_conn!(context), uuid)
        .optional()
        .map_err(|error| {
            issue_error(
                "Failed to view an OAuth authorization request",
                "Failed to view an OAuth authorization request:",
                error,
            )
        })?
        .ok_or_else(|| api_error(ErrorCode::OAuthRequestNotFound, NOT_FOUND))
}

/// Refuse a request that has expired, as if it were gone.
fn check_live(authorization: &QueryOAuthAuthorization, now: DateTime) -> Result<(), HttpError> {
    if authorization.is_expired(now) {
        Err(api_error(ErrorCode::OAuthRequestNotFound, NOT_FOUND))
    } else {
        Ok(())
    }
}

/// Answer a request to connect
///
/// Approve an app's pending request to connect, as the user of the session or user API key,
/// or deny it, which needs no credential. Either way, the response is where to send the browser.
/// A request with a setup is approved with the choices for it, as often as the user who approved it
/// first likes, until its code is exchanged. With Pro for an organization that has no plan, the
/// response leads to Stripe, and the setup gets its code once the plan is recorded.
#[endpoint {
    method = POST,
    path = "/v0/oauth/authorizations/{authorization}",
    unpublished = true,
}]
pub async fn oauth_authorization_post(
    rqctx: RequestContext<ApiContext>,
    path_params: Path<OAuthAuthorizationParams>,
    body: SecretBody<JsonOAuthDecision>,
) -> Result<Response<Body>, HttpError> {
    let body = body.read(&rqctx).await?;
    let context = rqctx.context();
    let OAuthAuthorizationParams { authorization } = path_params.into_inner();
    let JsonOAuthDecision {
        approve,
        key,
        setup: choice,
    } = body.into_inner();
    let now = context.clock.now();

    let (answered, code) = if approve {
        let (auth_user, auth_time) = approver(&rqctx, key).await?;
        let (pending, query_setup, _) = with_setup(context, authorization).await?;
        if let Some(setup) = &query_setup {
            return press(
                &rqctx.log, context, &pending, setup, &auth_user, choice, now,
            )
            .await;
        }
        check_approval(context, &pending, &auth_user, now)?;
        if choice.is_some() {
            return Err(api_error(ErrorCode::InvalidBody, NO_SETUP));
        }
        let code = OAuthCode::generate();
        let code_hash = OAuthCodeHash::from(&code);
        let answer = write_transaction!(context, |conn| {
            QueryOAuthAuthorization::approve_with_auth_time(
                conn,
                authorization,
                auth_user.id,
                auth_user.user_key_id(),
                auth_time,
                &code_hash,
                now,
            )
            .map(|answer| (answer, None))
        });
        (answer, Some(code))
    } else {
        charge_public_request(&rqctx)?;
        let answer = write_transaction!(context, |conn| {
            let answer = QueryOAuthAuthorization::deny(conn, authorization, now)?;
            let query_setup =
                QueryOAuthSetup::from_authorization(conn, authorization).optional()?;
            Ok::<_, diesel::result::Error>((answer, query_setup))
        });
        // A person who denies the setup does not mean to pay for it
        if let Ok((OAuthAnswer::Recorded(_), Some(query_setup))) = &answer
            && let Some(session) = &query_setup.checkout
        {
            abandon(&rqctx.log, context, session).await;
        }
        (answer, None)
    };
    let (answered, query_setup) = answered.map_err(not_recorded)?;
    let authorization = match answered {
        OAuthAnswer::Recorded(authorization) => *authorization,
        OAuthAnswer::Missing => return Err(api_error(ErrorCode::OAuthRequestNotFound, NOT_FOUND)),
        OAuthAnswer::Repeated => return Err(api_error(ErrorCode::OAuthRequestAnswered, ANSWERED)),
        OAuthAnswer::ForeignKey => {
            return Err(api_error(
                ErrorCode::ForeignUserKey,
                "The user API key is not the approving user's",
            ));
        },
        OAuthAnswer::LoginRequired(authorization) => {
            #[cfg(feature = "otel")]
            bencher_otel::ApiMeter::increment(bencher_otel::ApiCounter::OAuthConsent(
                bencher_otel::OAuthConsentKind::LoginRequired,
            ));
            return answer(
                context,
                &authorization,
                query_setup.as_ref(),
                &[
                    ("error", "login_required"),
                    (
                        "error_description",
                        "The user has not signed in recently enough",
                    ),
                ],
                now,
            );
        },
    };

    recorded(
        context,
        &authorization,
        query_setup.as_ref(),
        code.as_ref(),
        now,
    )
}

/// The answer that the user gave: an approval, with its `code`, or else a denial.
fn recorded(
    context: &ApiContext,
    authorization: &QueryOAuthAuthorization,
    query_setup: Option<&QueryOAuthSetup>,
    code: Option<&OAuthCode>,
    now: DateTime,
) -> Result<Response<Body>, HttpError> {
    if let Some(code) = code {
        #[cfg(feature = "otel")]
        bencher_otel::ApiMeter::increment(bencher_otel::ApiCounter::OAuthConsent(
            if authorization.user_key_id.is_some() {
                bencher_otel::OAuthConsentKind::ApproveKey
            } else {
                bencher_otel::OAuthConsentKind::ApproveSession
            },
        ));
        answer(
            context,
            authorization,
            query_setup,
            &[("code", code.as_ref())],
            now,
        )
    } else {
        #[cfg(feature = "otel")]
        bencher_otel::ApiMeter::increment(bencher_otel::ApiCounter::OAuthConsent(
            bencher_otel::OAuthConsentKind::Deny,
        ));
        answer(
            context,
            authorization,
            query_setup,
            &[
                ("error", "access_denied"),
                ("error_description", "The user denied the request"),
            ],
            now,
        )
    }
}

/// Where to send the browser with the answer to a request: its client's redirect URI, with `params`
/// and the configured issuer, if any. The browser waits while the answer to a setup goes to a CLI
/// that does not listen.
pub(crate) fn answer(
    context: &ApiContext,
    authorization: &QueryOAuthAuthorization,
    query_setup: Option<&QueryOAuthSetup>,
    params: &[(&str, &str)],
    now: DateTime,
) -> Result<Response<Body>, HttpError> {
    let query_setup = query_setup.filter(|_| authorization.redirect_uri.is_loopback());
    let promise = query_setup
        .and_then(|query_setup| query_setup.listener(now))
        .map(|listener| listener.promise);
    let url = client_redirect(
        &authorization.redirect_uri,
        params,
        authorization.state.as_ref(),
        context.oauth.as_ref().map(OAuthServer::issuer),
    );
    json(&JsonOAuthRedirect {
        url,
        hold: query_setup.is_some() && promise.is_none(),
        promise,
    })
}

/// Refuse an approval that a request without a setup does not take from `auth_user`: one of a
/// request that has expired, and one of the Bencher CLI that [`cli_approver`] refuses.
fn check_approval(
    context: &ApiContext,
    pending: &QueryOAuthAuthorization,
    auth_user: &AuthUser,
    now: DateTime,
) -> Result<(), HttpError> {
    check_live(pending, now)?;
    if pending.client_id.is_bencher_cli() {
        cli_approver(context, auth_user, pending)?;
    }
    Ok(())
}

/// The refusal of a request with a setup that ended.
pub(crate) fn ended(end: OAuthSetupEnd) -> HttpError {
    match end {
        OAuthSetupEnd::Denied | OAuthSetupEnd::Redeemed => {
            api_error(ErrorCode::OAuthRequestAnswered, ANSWERED)
        },
        OAuthSetupEnd::Expired => api_error(ErrorCode::OAuthRequestNotFound, NOT_FOUND),
    }
}

/// The failure to write an answer. A setup can go with its row while it is answered.
pub(crate) fn not_recorded(error: diesel::result::Error) -> HttpError {
    if matches!(error, diesel::result::Error::NotFound) {
        return api_error(ErrorCode::OAuthRequestNotFound, NOT_FOUND);
    }
    issue_error(
        "Failed to answer an OAuth authorization request",
        "Failed to answer an OAuth authorization request:",
        error,
    )
}

/// Refuse an approval of the Bencher CLI that is not a browser session signed in within the fresh
/// sign-in window, or that asks for server admin from a reader without it, which a later refresh
/// token could otherwise carry far past the session.
pub(crate) fn cli_approver(
    context: &ApiContext,
    auth_user: &AuthUser,
    pending: &QueryOAuthAuthorization,
) -> Result<(), HttpError> {
    if !auth_user.is_session() {
        return Err(api_error(ErrorCode::SessionRequired, CLI_NEEDS_A_SESSION));
    }
    if pending.scope.permits(OAuthScope::Admin) && !auth_user.is_admin(&context.rbac) {
        return Err(api_error(
            ErrorCode::NotAServerAdmin,
            CLI_NEEDS_A_SERVER_ADMIN,
        ));
    }
    auth_user.check_fresh_sign_in(context)
}

/// The user approving a request, and when they last proved who they are: a user API key pasted in
/// the decision or sent as a bearer, which proves no sign in and is charged as an attempt to sign
/// in from the caller's address, or else the session cookie.
/// No credential is ever quoted back.
async fn approver(
    rqctx: &RequestContext<ApiContext>,
    pasted: Option<UserKey>,
) -> Result<(AuthUser, Option<DateTime>), HttpError> {
    let context = rqctx.context();
    let headers = rqctx.request.headers();
    let bearer_token = if let Some(key) = pasted {
        charge_attempt(rqctx)?;
        BearerToken::UserKey(key)
    } else if let Some(token) = headers
        .get(bencher_json::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(bencher_json::strip_bearer_token)
    {
        bearer(rqctx, token)?
    } else if let Some(cookie) = CookieCredential::from_request(&rqctx.request) {
        BearerToken::Session(cookie)
    } else {
        return Err(api_error(
            ErrorCode::AuthenticationRequired,
            "Approving a request to connect requires a session or a user API key",
        ));
    };
    let auth_user = AuthUser::from_token(context, bearer_token).await?;
    let auth_time = match auth_user.credential {
        AuthCredential::Session(session) => Some(session.proved),
        AuthCredential::UserKey(_) => None,
        AuthCredential::ApiToken
        | AuthCredential::OAuthGrant { .. }
        | AuthCredential::CliGrant(_) => {
            #[cfg(feature = "otel")]
            bencher_otel::ApiMeter::increment(bencher_otel::ApiCounter::OAuthConsentBlocked);
            return Err(api_error(
                ErrorCode::ApiTokenNotAllowed,
                "An API token cannot approve a request to connect. Sign in, or use a user API key (bencher_user_) instead.",
            ));
        },
    };
    Ok((auth_user, auth_time))
}

/// The credential a bearer header names, refusing a project key, which cannot approve.
fn bearer(rqctx: &RequestContext<ApiContext>, token: &str) -> Result<BearerToken, HttpError> {
    let is_project_key = token.starts_with(ProjectKey::PREFIX);
    if is_project_key || token.starts_with(UserKey::PREFIX) {
        charge_attempt(rqctx)?;
    }
    if is_project_key {
        #[cfg(feature = "otel")]
        bencher_otel::ApiMeter::increment(bencher_otel::ApiCounter::OAuthConsentBlocked);
        return Err(api_error(
            ErrorCode::ProjectKeyNotAllowed,
            "A project API key (bencher_run_) cannot approve a request to connect. Sign in, or use a user API key (bencher_user_) instead.",
        ));
    }
    if token.starts_with(UserKey::PREFIX) {
        token.parse::<UserKey>().map(BearerToken::UserKey)
    } else {
        token.parse::<Jwt>().map(BearerToken::Jwt)
    }
    .map_err(|_err| invalid_credential())
}

/// Charge a pasted key as an attempt to sign in from the caller's address.
fn charge_attempt(rqctx: &RequestContext<ApiContext>) -> Result<(), HttpError> {
    let context = rqctx.context();
    if let Some(remote_ip) = context.remote_ip(&rqctx.log, rqctx.request.headers()) {
        context.rate_limiting.public_auth_attempt(remote_ip)?;
    }
    Ok(())
}

pub(crate) fn charge_public_request(rqctx: &RequestContext<ApiContext>) -> Result<(), HttpError> {
    if let Some(remote_ip) = rqctx
        .context()
        .remote_ip(&rqctx.log, rqctx.request.headers())
    {
        rqctx.context().rate_limiting.public_request(remote_ip)?;
    }
    Ok(())
}
