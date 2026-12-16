//! A way out of the alert digest by the token its email carries, which needs no sign-in: a mail
//! client's own unsubscribe button posts here, and so does the page the email's link opens.

use bencher_endpoint::{CorsResponse, Endpoint, Post, ResponseOk};
use bencher_json::{Jwt, SignInRefusal};
use bencher_schema::{
    context::ApiContext,
    error::{bad_request_error, issue_error},
    model::user::digest,
    write_conn,
};
use dropshot::{HttpError, Query, RequestContext, endpoint};
use schemars::JsonSchema;
use serde::Deserialize;

use crate::sign_in::refused;

/// One message for a token that is not one, has expired, or names nobody, so none tells why.
const INVALID_UNSUBSCRIBE: &str = "This unsubscribe link is not valid";

#[derive(Deserialize, JsonSchema)]
pub struct AuthUnsubscribeQuery {
    /// The token from the alert digest's email.
    pub token: String,
}

#[endpoint {
    method = OPTIONS,
    path = "/v0/auth/unsubscribe",
    unpublished = true,
}]
pub async fn auth_unsubscribe_options(
    _rqctx: RequestContext<ApiContext>,
) -> Result<CorsResponse, HttpError> {
    Ok(Endpoint::cors(&[Post.into()]))
}

/// Unsubscribe from the alert digest
///
/// Turn off the alert digest of the user the token names, and change nothing else of theirs. A
/// mail client's one-click unsubscribe (RFC 8058) posts its form from no origin, so the token
/// alone authorizes the request, whatever its body.
#[endpoint {
    method = POST,
    path = "/v0/auth/unsubscribe",
    unpublished = true,
}]
pub async fn auth_unsubscribe_post(
    rqctx: RequestContext<ApiContext>,
    query: Query<AuthUnsubscribeQuery>,
) -> Result<ResponseOk<()>, HttpError> {
    let context = rqctx.context();
    let AuthUnsubscribeQuery { token } = query.into_inner();
    let claims = token
        .parse::<Jwt>()
        .ok()
        .and_then(|token| {
            context
                .token_key
                .validate_unsubscribe(&token, context.clock.now())
                .ok()
        })
        .ok_or_else(invalid_unsubscribe)?;
    let unsubscribed = digest::unsubscribe(write_conn!(context), claims.sub).map_err(|e| {
        issue_error(
            "Failed to unsubscribe from the alert digest",
            "Failed to turn off a user's alert digest:",
            e,
        )
    })?;
    if unsubscribed {
        Ok(Post::pub_response_ok(()))
    } else {
        Err(invalid_unsubscribe())
    }
}

/// The one refusal of a token that is not one, has expired, or names nobody.
fn invalid_unsubscribe() -> HttpError {
    refused(
        bad_request_error(INVALID_UNSUBSCRIBE),
        SignInRefusal::InvalidUnsubscribe,
    )
}
