use bencher_endpoint::{CorsResponse, Endpoint, Post};
use bencher_json::{OAuthAuthorizationUuid, OAuthCode, OAuthCodeHash};
use bencher_schema::{
    context::ApiContext,
    error::{ErrorCode, api_error},
    model::{
        stored_json::StoredJson,
        user::{
            auth::{AuthUser, BearerToken},
            oauth_authorization::QueryOAuthAuthorization,
            oauth_setup::QueryOAuthSetup,
        },
    },
    write_transaction,
};
use dropshot::{Body, HttpError, Path, RequestContext, endpoint};
use http::Response;
use slog::Logger;

use crate::{
    authorization::{NOT_FOUND, OAuthAuthorizationParams, answer, ended, not_recorded, with_setup},
    checkout::{EarlierCheckout, log_lost},
    judge::place,
};

const NEEDS_A_SESSION: &str =
    "Only a browser session can get a new code for a setup. Sign in to get one.";
pub(crate) const PRESSED_AGAIN: &str =
    "The setup was approved again with other choices, and has a newer answer than this one";

#[endpoint {
    method = OPTIONS,
    path = "/v0/oauth/authorizations/{authorization}/code",
    unpublished = true,
}]
pub async fn oauth_code_options(
    _rqctx: RequestContext<ApiContext>,
    _path_params: Path<OAuthAuthorizationParams>,
) -> Result<CorsResponse, HttpError> {
    Ok(Endpoint::cors(&[Post.into()]))
}

/// Make a new code for a setup
///
/// Make another code for a setup that the user of the session has approved, in place of any code
/// that it has, as long as its request is open. The choices are judged again, and a checkout that
/// nobody has to pay any more ends. The response is where to send the browser.
/// It needs no new sign-in, since the setup keeps the one of its approval.
#[endpoint {
    method = POST,
    path = "/v0/oauth/authorizations/{authorization}/code",
    unpublished = true,
}]
pub async fn oauth_code_post(
    rqctx: RequestContext<ApiContext>,
    bearer_token: BearerToken,
    path_params: Path<OAuthAuthorizationParams>,
) -> Result<Response<Body>, HttpError> {
    let context = rqctx.context();
    let auth_user = AuthUser::from_token(context, bearer_token).await?;
    if !auth_user.is_session() {
        return Err(api_error(ErrorCode::SessionRequired, NEEDS_A_SESSION));
    }
    let OAuthAuthorizationParams { authorization } = path_params.into_inner();
    post_inner(&rqctx.log, context, authorization, &auth_user).await
}

async fn post_inner(
    log: &Logger,
    context: &ApiContext,
    authorization: OAuthAuthorizationUuid,
    auth_user: &AuthUser,
) -> Result<Response<Body>, HttpError> {
    let now = context.clock.now();
    let not_found = || api_error(ErrorCode::OAuthRequestNotFound, NOT_FOUND);
    let (query_authorization, query_setup, _) = with_setup(context, authorization).await?;
    let query_setup = query_setup
        .filter(|query_setup| query_setup.user_id == Some(auth_user.id))
        .ok_or_else(not_found)?;
    if let Some(end) = query_setup.end(&query_authorization, now) {
        return Err(ended(end));
    }
    let StoredJson(choice) = query_setup.choice.as_ref().ok_or_else(not_found)?;
    let judged = match place(context, auth_user, &query_setup, choice, now).await? {
        Ok(judged) => judged,
        Err(refusal) => {
            log_lost(log, context, auth_user, &query_setup, now).await;
            return Err(refusal.into_http_error(context));
        },
    };
    // The plan can be from elsewhere, and a checkout still open
    EarlierCheckout::read(context, auth_user, &query_setup, now)
        .await?
        .leave(log, context, auth_user, judged.paying(), now)
        .await?;

    let code = OAuthCode::generate();
    let code_hash = OAuthCodeHash::from(&code);
    let made = write_transaction!(context, |conn| {
        // The request can have ended while its choices were judged again
        let now = context.clock.now();
        // The choice that was judged is the one that the code is for
        let pressed = QueryOAuthSetup::from_authorization(conn, authorization)?;
        let is_same = pressed.user_id == Some(auth_user.id)
            && pressed
                .choice
                .is_some_and(|StoredJson(pressed)| pressed == *choice);
        if !is_same {
            return Ok(Err(api_error(
                ErrorCode::OAuthRequestAnswered,
                PRESSED_AGAIN,
            )));
        }
        Ok(
            match QueryOAuthSetup::code(conn, authorization, &code_hash, now)? {
                Ok(()) => Ok(QueryOAuthAuthorization::with_setup(conn, authorization)?),
                Err(end) => Err(ended(end)),
            },
        )
    });
    let (query_authorization, query_setup, _) = made.map_err(not_recorded)??;
    answer(
        context,
        &query_authorization,
        query_setup.as_ref(),
        &[("code", code.as_ref())],
        now,
    )
}
