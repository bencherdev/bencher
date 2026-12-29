use bencher_endpoint::{CorsResponse, Endpoint, Put, ResponseOk, SecretBody};
use bencher_json::{JsonOAuthListen, JsonOAuthListener};
use bencher_schema::{
    context::ApiContext,
    error::{ErrorCode, api_error, issue_error},
    model::user::oauth_setup::{OAuthSetupEnd, QueryOAuthSetup},
    write_transaction,
};
use diesel::OptionalExtension as _;
use dropshot::{HttpError, Path, RequestContext, endpoint};

use crate::authorization::{ANSWERED, NOT_FOUND, OAuthAuthorizationParams, charge_public_request};

#[endpoint {
    method = OPTIONS,
    path = "/v0/oauth/authorizations/{authorization}/listener",
    unpublished = true,
}]
pub async fn oauth_listener_options(
    _rqctx: RequestContext<ApiContext>,
    _path_params: Path<OAuthAuthorizationParams>,
) -> Result<CorsResponse, HttpError> {
    Ok(Endpoint::cors(&[Put.into()]))
}

/// Say that the Bencher CLI listens
///
/// Say for how long the Bencher CLI listens for the answer to its request with a setup, so that the
/// consent page sends the browser only to a CLI that is there. The response is the promise as the
/// server keeps it, which ends with the request at the latest.
/// It needs no credential: it changes nothing but where the page sends the browser, and when.
#[endpoint {
    method = PUT,
    path = "/v0/oauth/authorizations/{authorization}/listener",
    unpublished = true,
}]
pub async fn oauth_listener_put(
    rqctx: RequestContext<ApiContext>,
    path_params: Path<OAuthAuthorizationParams>,
    body: SecretBody<JsonOAuthListen>,
) -> Result<ResponseOk<JsonOAuthListener>, HttpError> {
    let context = rqctx.context();
    charge_public_request(&rqctx)?;
    let OAuthAuthorizationParams { authorization } = path_params.into_inner();
    let JsonOAuthListen { seconds } = body.into_inner();
    let now = context.clock.now();
    let listener = write_transaction!(context, |conn| QueryOAuthSetup::listen(
        conn,
        authorization,
        seconds,
        now
    ))
    .optional()
    .map_err(|error| {
        issue_error(
            "Failed to record that the Bencher CLI listens",
            "Failed to record that the Bencher CLI listens:",
            error,
        )
    })?;
    match listener {
        Some(Ok(listener)) => Ok(Put::pub_response_ok(listener)),
        Some(Err(OAuthSetupEnd::Denied | OAuthSetupEnd::Redeemed)) => {
            Err(api_error(ErrorCode::OAuthRequestAnswered, ANSWERED))
        },
        Some(Err(OAuthSetupEnd::Expired)) | None => {
            Err(api_error(ErrorCode::OAuthRequestNotFound, NOT_FOUND))
        },
    }
}
