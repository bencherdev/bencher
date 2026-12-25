//! A way out of the alert digest or usage alerts by the token the email carries, which needs no
//! sign-in: a mail client's own unsubscribe button posts here, and so does the page the email's
//! link opens.

use bencher_endpoint::{CorsResponse, Endpoint, Post, ResponseOk};
use bencher_json::{Jwt, SignInRefusal};
use bencher_schema::{
    context::ApiContext,
    error::{ErrorCode, api_error, issue_error},
    model::user::unsubscribe::unsubscribe,
    write_conn,
};
use dropshot::{HttpError, Query, RequestContext, endpoint};
use schemars::JsonSchema;
use serde::Deserialize;

/// One message for a token that is not one, has expired, or names nobody, so none tells why.
const INVALID_UNSUBSCRIBE: &str = "This unsubscribe link is not valid";

#[derive(Deserialize, JsonSchema)]
pub struct AuthUnsubscribeQuery {
    /// The token from the email.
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

/// Unsubscribe from the alert digest or usage alerts
///
/// Turn off the emails the token names, for the user it names, and change nothing else of theirs.
/// A mail client's one-click unsubscribe (RFC 8058) posts its form from no origin, so the token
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
    let unsubscribed =
        unsubscribe(write_conn!(context), claims.sub, claims.scope).map_err(|e| {
            issue_error(
                "Failed to unsubscribe",
                "Failed to turn off a user's emails:",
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
    api_error(
        ErrorCode::SignIn(SignInRefusal::InvalidUnsubscribe),
        INVALID_UNSUBSCRIBE,
    )
}
