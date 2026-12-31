#![cfg(feature = "plus")]

//! Bencher as an OAuth 2.1 authorization server for its MCP server - A Bencher Plus Feature
//!
//! - GET `/oauth/authorize` - An app's request to connect, sent on to the console for consent
//! - GET and POST `/v0/oauth/authorizations/{authorization}` - The consent page's view of a
//!   request, and the user's answer to it
//! - PUT `/v0/oauth/authorizations/{authorization}/listener` - The Bencher CLI's word that it
//!   listens for the answer to a request with a setup
//! - GET `/v0/oauth/authorizations/{authorization}/setup` - What the consent page can offer for a
//!   request with a setup
//! - POST `/v0/oauth/authorizations/{authorization}/code` - A new code for a setup that the user has
//!   approved
//! - POST `/oauth/token` - An authorization code or refresh token exchanged for tokens
//! - POST `/oauth/revoke` - A refresh token's grant, or an access token, revoked
//! - GET `/.well-known/oauth-protected-resource` (also at `/mcp`) - The MCP server's metadata
//! - GET `/.well-known/oauth-authorization-server` - The authorization server's metadata
//! - GET `/.well-known/openid-configuration` - The same, for OIDC
//! - GET and POST `/oauth/userinfo` - Who the user of an access token is
//! - GET `/oauth/jwks.json` - The key that signs ID tokens
//!
//! The Bencher CLI is a client built into the server, with the client ID `bencher_cli`, so the
//! authorization server's metadata and its authorize, consent, token, and revoke routes answer it
//! on every server. Where `plus.oauth` is unset, they answer it alone, as an issuer at the URL the
//! request reached. Every outside app, and the MCP server's metadata, user info, and keys, answer
//! `404` until `plus.oauth` is configured, and the OIDC routes until `plus.oauth.signing_key` is
//! too.
//! These endpoints are `unpublished`: they belong to the OAuth protocol and the console's
//! consent page, not the REST API.

mod authorization;
mod authorize;
mod checkout;
mod client;
mod code;
mod discovery;
mod error;
mod id_token;
mod judge;
mod listener;
mod params;
mod press;
mod redemption;
mod response;
mod revoke;
mod setup;
mod token;
mod userinfo;

use bencher_endpoint::Registrar;
use bencher_json::{NonEmpty, OAuthIssuer, OAuthScope, OAuthScopes};
use bencher_schema::{
    context::{ApiContext, OAuthServer, request_issuer},
    error::{ErrorCode, api_error},
};
use bencher_token::OAuthSigningKey;
use dropshot::{ApiDescription, ApiDescriptionRegisterError, HttpError, RequestContext};

/// The authorization code flow's response type, the only one supported.
const AUTHORIZATION_CODE_RESPONSE: &str = "code";
/// The only PKCE code challenge method supported.
const S256: &str = "S256";
const AUTHORIZATION_CODE: &str = "authorization_code";
const REFRESH_TOKEN: &str = "refresh_token";
/// The name the consent page and Connected Apps give the Bencher CLI.
const BENCHER_CLI: &str = "Bencher CLI";

pub struct Api;

impl Registrar for Api {
    fn register(
        api_description: &mut ApiDescription<ApiContext>,
        _http_options: bool,
        #[cfg(feature = "plus")] _is_bencher_cloud: bool,
    ) -> Result<(), ApiDescriptionRegisterError> {
        // Like `api_mcp`, `OPTIONS` is registered unconditionally: the endpoints are
        // `unpublished`, so the OpenAPI spec is unaffected either way
        api_description.register(authorize::oauth_authorize_options)?;
        api_description.register(authorize::oauth_authorize_get)?;
        api_description.register(authorization::oauth_authorization_options)?;
        api_description.register(authorization::oauth_authorization_get)?;
        api_description.register(authorization::oauth_authorization_post)?;
        api_description.register(listener::oauth_listener_options)?;
        api_description.register(listener::oauth_listener_put)?;
        api_description.register(setup::oauth_setup_options)?;
        api_description.register(setup::oauth_setup_get)?;
        api_description.register(code::oauth_code_options)?;
        api_description.register(code::oauth_code_post)?;
        api_description.register(token::oauth_token_options)?;
        api_description.register(token::oauth_token_post)?;
        api_description.register(revoke::oauth_revoke_options)?;
        api_description.register(revoke::oauth_revoke_post)?;
        api_description.register(discovery::protected_resource_options)?;
        api_description.register(discovery::protected_resource_get)?;
        api_description.register(discovery::mcp_protected_resource_options)?;
        api_description.register(discovery::mcp_protected_resource_get)?;
        api_description.register(discovery::authorization_server_options)?;
        api_description.register(discovery::authorization_server_get)?;
        api_description.register(discovery::openid_configuration_options)?;
        api_description.register(discovery::openid_configuration_get)?;
        api_description.register(discovery::jwks_options)?;
        api_description.register(discovery::jwks_get)?;
        api_description.register(userinfo::oauth_userinfo_options)?;
        api_description.register(userinfo::oauth_userinfo_get)?;
        api_description.register(userinfo::oauth_userinfo_post)?;
        Ok(())
    }
}

/// The authorization server a request reaches: the configured one, which serves outside apps and
/// the Bencher CLI, or else the Bencher CLI's alone.
pub(crate) enum Authority<'c> {
    Configured(&'c OAuthServer),
    /// Without `plus.oauth`: the Bencher CLI only, issued as the URL the request reached.
    Cli(OAuthIssuer),
}

impl<'c> Authority<'c> {
    /// The configured server, or else the Bencher CLI's at the request's own URL, which must be an
    /// issuer: `https`, or plain `http` on any host.
    fn new(rqctx: &'c RequestContext<ApiContext>) -> Result<Self, HttpError> {
        if let Some(oauth) = &rqctx.context().oauth {
            return Ok(Self::Configured(oauth));
        }
        let using_tls = rqctx.server.using_tls();
        request_issuer(rqctx.request.headers(), rqctx.request.uri(), using_tls)
            .map(Self::Cli)
            .ok_or_else(|| {
                api_error(
                    ErrorCode::OAuthNotConfigured,
                    "No host to issue OAuth tokens as",
                )
            })
    }

    fn issuer(&self) -> &OAuthIssuer {
        match self {
            Self::Configured(oauth) => oauth.issuer(),
            Self::Cli(issuer) => issuer,
        }
    }

    fn configured(&self) -> Option<&'c OAuthServer> {
        match self {
            Self::Configured(oauth) => Some(oauth),
            Self::Cli(_) => None,
        }
    }
}

/// The Bencher CLI's name, which it never chooses.
#[expect(clippy::expect_used, reason = "a fixed name that is not empty")]
fn bencher_cli_name() -> NonEmpty {
    BENCHER_CLI.parse().expect("Invalid name")
}

/// The Bencher CLI's scopes asked for: always acting as the user, and with server admin when it
/// asks for `admin`. Every other scope is ignored.
fn cli_scopes(scope: Option<&str>) -> OAuthScopes {
    scope
        .unwrap_or_default()
        .split(' ')
        .filter_map(|scope| scope.parse::<OAuthScope>().ok())
        .filter(|scope| scope.is_cli())
        .chain([OAuthScope::User])
        .collect()
}

fn oauth_server(context: &ApiContext) -> Result<&OAuthServer, HttpError> {
    context.oauth.as_ref().ok_or_else(|| {
        api_error(
            ErrorCode::OAuthNotConfigured,
            "OAuth is not configured on this server",
        )
    })
}

/// The OAuth server and the key it signs ID tokens with, when OIDC is configured.
fn openid_provider(context: &ApiContext) -> Result<(&OAuthServer, &OAuthSigningKey), HttpError> {
    let oauth = oauth_server(context)?;
    let signing_key = oauth.signing_key().ok_or_else(|| {
        api_error(
            ErrorCode::OAuthNotConfigured,
            "OpenID Connect is not configured on this server",
        )
    })?;
    Ok((oauth, signing_key))
}

/// The scopes in `scope` that this server grants an outside app: the identity scopes only when it
/// signs ID tokens. Unknown scopes, the Bencher CLI's and `offline_access` among them, are ignored.
fn supported_scopes(oauth: &OAuthServer, scope: Option<&str>) -> OAuthScopes {
    scope
        .unwrap_or_default()
        .split(' ')
        .filter_map(|scope| scope.parse::<OAuthScope>().ok())
        .filter(|scope| !scope.is_cli())
        .filter(|scope| scope.is_project() || oauth.signing_key().is_some())
        .collect()
}
