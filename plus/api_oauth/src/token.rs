use bencher_endpoint::{CorsResponse, Endpoint, Post};
use bencher_json::{
    DateTime, OAuthClientId, OAuthCode, OAuthCodeHash, OAuthCodeVerifier, OAuthResource,
    OAuthScopes, OAuthTokenHash, UserUuid,
};
use bencher_schema::{
    context::{ApiContext, DbConnection, OAuthCredential, OAuthServer},
    model::user::{
        QueryUser,
        key::QueryUserKey,
        oauth::{
            OAuthGrantId, OAuthTokenKind, OAuthTokens, QueryOAuthGrant, QueryOAuthToken,
            RefreshTokens, approver_failure, grant_failure, oauth_token_hash,
        },
        oauth_authorization::QueryOAuthAuthorization,
    },
    write_transaction,
};
use dropshot::{Body, HttpError, RequestContext, UntypedBody, endpoint};
use http::{HeaderMap, Response};
use serde::Serialize;

use crate::{
    AUTHORIZATION_CODE, Authority, REFRESH_TOKEN, cli_scopes,
    client::{CLIENT_CREDENTIALS, CLIENT_ID, authenticates_client},
    error::{GrantRefusal, InvalidRequest, TokenError, charge_refusal},
    id_token::SignIn,
    params::Params,
    response::json,
    supported_scopes,
};

const GRANT_TYPE: &str = "grant_type";
const CODE: &str = "code";
const REDIRECT_URI: &str = "redirect_uri";
const CODE_VERIFIER: &str = "code_verifier";
const SCOPE: &str = "scope";
const RESOURCE: &str = "resource";
const PARAMETERS: [&str; 11] = [
    GRANT_TYPE,
    CODE,
    REDIRECT_URI,
    CLIENT_ID,
    CODE_VERIFIER,
    REFRESH_TOKEN,
    SCOPE,
    RESOURCE,
    CLIENT_CREDENTIALS[0],
    CLIENT_CREDENTIALS[1],
    CLIENT_CREDENTIALS[2],
];
const BEARER: &str = "Bearer";

#[endpoint {
    method = OPTIONS,
    path = "/oauth/token",
    unpublished = true,
}]
pub async fn oauth_token_options(
    rqctx: RequestContext<ApiContext>,
) -> Result<CorsResponse, HttpError> {
    Authority::new(&rqctx)?;
    Ok(Endpoint::cors(&[Post.into()]))
}

/// OAuth token endpoint
///
/// Exchanges an authorization code, or a refresh token, for an access token.
/// A code or refresh token presented a second time revokes its grant.
#[endpoint {
    method = POST,
    path = "/oauth/token",
    unpublished = true,
}]
pub async fn oauth_token_post(
    rqctx: RequestContext<ApiContext>,
    body: UntypedBody,
) -> Result<Response<Body>, HttpError> {
    let context = rqctx.context();
    let authority = Authority::new(&rqctx)?;
    let now = context.clock.now();
    match token(
        context,
        authority.configured(),
        rqctx.request.headers(),
        body.as_bytes(),
        now,
    )
    .await
    {
        Ok(issued) => json(&TokenResponse::new(&issued, now)),
        Err(error) => error
            .charged(&rqctx)
            .into_response(&rqctx.log, authority.issuer()),
    }
}

/// `oauth` is the configured server, without which only the Bencher CLI's codes and tokens are
/// honored.
async fn token(
    context: &ApiContext,
    oauth: Option<&OAuthServer>,
    headers: &HeaderMap,
    body: &[u8],
    now: DateTime,
) -> Result<Issued, TokenError> {
    let params =
        Params::parse(body, &PARAMETERS).ok_or(TokenError::Request(InvalidRequest::Repeated))?;
    if authenticates_client(&params, headers) {
        return Err(TokenError::Client);
    }
    match params.get(GRANT_TYPE) {
        Some(AUTHORIZATION_CODE) => {
            let issued = exchange(context, oauth, &params, now).await?;
            #[cfg(feature = "otel")]
            bencher_otel::ApiMeter::increment(bencher_otel::ApiCounter::OAuthTokenIssue(
                bencher_otel::OAuthGrantKind::AuthorizationCode,
            ));
            Ok(issued)
        },
        Some(REFRESH_TOKEN) => {
            let tokens = refresh(context, oauth, &params, now).await?;
            #[cfg(feature = "otel")]
            bencher_otel::ApiMeter::increment(bencher_otel::ApiCounter::OAuthTokenIssue(
                bencher_otel::OAuthGrantKind::RefreshToken,
            ));
            Ok(Issued {
                tokens,
                id_token: None,
                user: None,
            })
        },
        Some(_) => Err(TokenError::GrantType),
        None => Err(TokenError::Request(InvalidRequest::GrantType)),
    }
}

async fn exchange(
    context: &ApiContext,
    oauth: Option<&OAuthServer>,
    params: &Params<'_>,
    now: DateTime,
) -> Result<Issued, TokenError> {
    let (Some(code), Some(client_id), Some(code_verifier)) = (
        params.get(CODE),
        params.get(CLIENT_ID),
        params.get(CODE_VERIFIER),
    ) else {
        return Err(TokenError::Request(InvalidRequest::CodeParameters));
    };
    let code_verifier = code_verifier
        .parse::<OAuthCodeVerifier>()
        .map_err(|_err| TokenError::Request(InvalidRequest::CodeVerifier))?;
    let resource = requested_resource(oauth, params)?;
    let code_hash = code
        .parse::<OAuthCode>()
        .map(|code| OAuthCodeHash::from(&code))
        .map_err(|_err| TokenError::Grant(GrantRefusal::UnknownCode))?;
    let exchange = CodeExchange {
        code_hash,
        client_id,
        redirect_uri: params.get(REDIRECT_URI),
        code_verifier,
        resource,
    };
    // Judged and charged first on a read connection, so only an exchange, or a reuse that revokes
    // a live grant, takes the writer.
    {
        let mut conn = context
            .database
            .get_public_conn()
            .await
            .map_err(TokenError::pool)?;
        let conn = &mut *conn;
        let Some((authorization, query_user, query_key)) =
            QueryOAuthAuthorization::approved(conn, &exchange.code_hash)
                .map_err(TokenError::server)?
        else {
            return Err(TokenError::Grant(GrantRefusal::UnknownCode));
        };
        if let Some(error) =
            exchange.refusal(oauth, &authorization, &query_user, query_key.as_ref(), now)
        {
            let revokes = matches!(error, TokenError::Grant(GrantRefusal::CodeReused))
                && live_grant(conn, authorization.grant_id, now).map_err(TokenError::server)?;
            if !revokes {
                charge_refusal(context, OAuthCredential::Authorization(authorization.uuid))?;
                return Err(error);
            }
        } else if context.rate_limiting.user_request(query_user.uuid).is_err() {
            return Err(TokenError::Throttled);
        }
    }
    let Granted {
        tokens,
        sign_in,
        user,
    } = write_transaction!(context, |conn| exchange.grant(conn, oauth, now))
        .map_err(TokenError::server)??;
    let id_token = sign_in.map(|sign_in| sign_in.id_token(now)).transpose()?;
    Ok(Issued {
        tokens,
        id_token,
        user,
    })
}

async fn refresh(
    context: &ApiContext,
    oauth: Option<&OAuthServer>,
    params: &Params<'_>,
    now: DateTime,
) -> Result<OAuthTokens, TokenError> {
    let (Some(refresh_token), Some(client_id)) = (params.get(REFRESH_TOKEN), params.get(CLIENT_ID))
    else {
        return Err(TokenError::Request(InvalidRequest::RefreshParameters));
    };
    let resource = requested_resource(oauth, params)?;
    let scope = params.get(SCOPE);
    // An access token hashes too, so that one presented here is refused as the wrong kind.
    let token_hash =
        oauth_token_hash(refresh_token).ok_or(TokenError::Grant(GrantRefusal::UnknownToken))?;
    let refresh = Refresh {
        token_hash,
        client_id,
        scope,
        resource,
    };
    // Judged and charged first on a read connection, so only a refresh, or a reuse that revokes a
    // live grant, takes the writer.
    {
        let mut conn = context
            .database
            .get_public_conn()
            .await
            .map_err(TokenError::pool)?;
        let conn = &mut *conn;
        let Some((query_token, query_grant, query_user, query_key)) =
            QueryOAuthToken::with_grant(conn, &refresh.token_hash).map_err(TokenError::server)?
        else {
            return Err(TokenError::Grant(GrantRefusal::UnknownToken));
        };
        if let Some(error) = refresh.refusal(
            oauth,
            &query_token,
            &query_grant,
            &query_user,
            query_key.as_ref(),
            now,
        ) {
            if !(matches!(error, TokenError::Grant(GrantRefusal::TokenReused))
                && query_grant.is_live(now))
            {
                charge_refusal(context, OAuthCredential::Grant(query_grant.uuid))?;
                return Err(error);
            }
        } else if context.rate_limiting.user_request(query_user.uuid).is_err() {
            return Err(TokenError::Throttled);
        }
    }
    write_transaction!(context, |conn| refresh.rotate(conn, oauth, now))
        .map_err(TokenError::server)?
}

/// The resource a request names, which must be one the configured server serves: the Bencher CLI
/// names none.
fn requested_resource(
    oauth: Option<&OAuthServer>,
    params: &Params<'_>,
) -> Result<Option<OAuthResource>, TokenError> {
    let resource = params
        .value::<OAuthResource>(RESOURCE)
        .map_err(|()| TokenError::Target)?;
    if let Some(resource) = &resource
        && !oauth.is_some_and(|oauth| oauth.serves(resource))
    {
        return Err(TokenError::Target);
    }
    Ok(resource)
}

/// Why a client's codes and tokens for `resource` are no longer honored, if they are not: the
/// Bencher CLI's always are, and an outside app's only while OAuth is configured, serves the
/// resource, and allows the client.
fn unhonored(
    oauth: Option<&OAuthServer>,
    client_id: &OAuthClientId,
    resource: &OAuthResource,
) -> Option<GrantRefusal> {
    if client_id.is_bencher_cli() {
        return None;
    }
    let Some(oauth) = oauth else {
        return Some(GrantRefusal::UnlistedClient);
    };
    if !oauth.serves(resource) {
        Some(GrantRefusal::ResourceUnserved)
    } else if !oauth.clients().allows(client_id) {
        Some(GrantRefusal::UnlistedClient)
    } else {
        None
    }
}

/// The scopes a refresh asks for, as the grant's client understands them.
fn requested_scopes(
    oauth: Option<&OAuthServer>,
    client_id: &OAuthClientId,
    scope: Option<&str>,
) -> OAuthScopes {
    if client_id.is_bencher_cli() {
        scope
            .map(|scope| cli_scopes(Some(scope)))
            .unwrap_or_default()
    } else {
        oauth
            .map(|oauth| supported_scopes(oauth, scope))
            .unwrap_or_default()
    }
}

/// Whether `grant_id` names a grant that is still live, which a replayed code revokes.
fn live_grant(
    conn: &mut DbConnection,
    grant_id: Option<OAuthGrantId>,
    now: DateTime,
) -> diesel::QueryResult<bool> {
    Ok(grant_id
        .map(|grant_id| QueryOAuthGrant::from_id(conn, grant_id))
        .transpose()?
        .is_some_and(|query_grant| query_grant.is_live(now)))
}

/// An authorization code to exchange, with what the request binds it to.
struct CodeExchange<'p> {
    code_hash: OAuthCodeHash,
    client_id: &'p str,
    /// Compared with the authorization request's as sent, byte for byte.
    redirect_uri: Option<&'p str>,
    code_verifier: OAuthCodeVerifier,
    resource: Option<OAuthResource>,
}

/// What a code exchange grants: its tokens, who signed in when the grant includes `openid`, and
/// the user for the Bencher CLI.
struct Granted<'o> {
    tokens: OAuthTokens,
    sign_in: Option<SignIn<'o>>,
    user: Option<UserUuid>,
}

impl CodeExchange<'_> {
    /// In one write transaction, judged again as it now stands: an exchanged code is reuse, which
    /// revokes the grant made from it; any other code issues a new grant's tokens if it is live and
    /// bound to this request, with who signed in when the grant includes `openid`, and the user
    /// for the Bencher CLI. The read path already charged the request.
    fn grant<'o>(
        &self,
        conn: &mut DbConnection,
        oauth: Option<&'o OAuthServer>,
        now: DateTime,
    ) -> diesel::QueryResult<Result<Granted<'o>, TokenError>> {
        let Some((authorization, query_user, query_key)) =
            QueryOAuthAuthorization::approved(conn, &self.code_hash)?
        else {
            return Ok(Err(TokenError::Grant(GrantRefusal::Vanished)));
        };
        if let Some(error) =
            self.refusal(oauth, &authorization, &query_user, query_key.as_ref(), now)
        {
            if let Some(grant_id) = authorization.grant_id {
                QueryOAuthGrant::revoke(conn, grant_id, now)?;
            }
            return Ok(Err(error));
        }
        let query_grant = authorization.grant(conn, &query_user, query_key.as_ref(), now)?;
        let refresh = if authorization.refresh {
            RefreshTokens::Issue
        } else {
            RefreshTokens::Withhold
        };
        let tokens = query_grant.issue(conn, refresh, now)?;
        Ok(Ok(Granted {
            tokens,
            sign_in: oauth.and_then(|oauth| SignIn::new(oauth, &authorization, &query_user)),
            user: authorization
                .client_id
                .is_bencher_cli()
                .then_some(query_user.uuid),
        }))
    }

    /// Why the code cannot be exchanged, if it cannot. An exchanged code is reuse, whatever else
    /// is wrong with the request.
    fn refusal(
        &self,
        oauth: Option<&OAuthServer>,
        authorization: &QueryOAuthAuthorization,
        query_user: &QueryUser,
        query_key: Option<&QueryUserKey>,
        now: DateTime,
    ) -> Option<TokenError> {
        let refusal = if authorization.grant_id.is_some() {
            GrantRefusal::CodeReused
        } else if authorization.is_expired(now) {
            GrantRefusal::CodeExpired
        } else if authorization.client_id.as_ref() != self.client_id {
            GrantRefusal::OtherClient
        } else if self
            .redirect_uri
            .is_some_and(|redirect_uri| redirect_uri != authorization.redirect_uri.as_ref())
        {
            GrantRefusal::RedirectUri
        } else if self
            .resource
            .as_ref()
            .is_some_and(|resource| *resource != authorization.resource)
        {
            GrantRefusal::Resource
        } else if let Some(refusal) =
            unhonored(oauth, &authorization.client_id, &authorization.resource)
        {
            refusal
        } else if !self.code_verifier.verifies(&authorization.code_challenge) {
            GrantRefusal::CodeVerifier
        } else {
            GrantRefusal::Grant(approver_failure(
                query_user,
                authorization.user_key_id,
                query_key,
                now,
            )?)
        };
        Some(TokenError::Grant(refusal))
    }
}

/// A refresh token to exchange, with what the request asks of it.
struct Refresh<'p> {
    token_hash: OAuthTokenHash,
    client_id: &'p str,
    /// What the new access token should allow, as asked; it is never more than the grant allows.
    scope: Option<&'p str>,
    resource: Option<OAuthResource>,
}

impl Refresh<'_> {
    /// In one write transaction, judged again as it now stands: a used refresh token is reuse,
    /// which revokes its grant; any other live refresh token of a live grant is used up for a new
    /// pair of tokens. The read path already charged the request.
    fn rotate(
        &self,
        conn: &mut DbConnection,
        oauth: Option<&OAuthServer>,
        now: DateTime,
    ) -> diesel::QueryResult<Result<OAuthTokens, TokenError>> {
        let Some((query_token, query_grant, query_user, query_key)) =
            QueryOAuthToken::with_grant(conn, &self.token_hash)?
        else {
            return Ok(Err(TokenError::Grant(GrantRefusal::Vanished)));
        };
        if let Some(error) = self.refusal(
            oauth,
            &query_token,
            &query_grant,
            &query_user,
            query_key.as_ref(),
            now,
        ) {
            if matches!(error, TokenError::Grant(GrantRefusal::TokenReused)) {
                QueryOAuthGrant::revoke(conn, query_grant.id, now)?;
            }
            return Ok(Err(error));
        }
        query_token.use_up(conn, now)?;
        query_grant.refreshed(conn, now)?;
        query_grant.issue(conn, RefreshTokens::Issue, now).map(Ok)
    }

    /// Why the token cannot be refreshed, if it cannot. A used refresh token is reuse, whatever
    /// else is wrong with the request.
    fn refusal(
        &self,
        oauth: Option<&OAuthServer>,
        query_token: &QueryOAuthToken,
        query_grant: &QueryOAuthGrant,
        query_user: &QueryUser,
        query_key: Option<&QueryUserKey>,
        now: DateTime,
    ) -> Option<TokenError> {
        let refusal = if query_token.kind != OAuthTokenKind::Refresh {
            GrantRefusal::TokenKind
        } else if query_token.used.is_some() {
            GrantRefusal::TokenReused
        } else if query_token.is_expired(now) {
            GrantRefusal::TokenExpired
        } else if query_grant.client_id.as_ref() != self.client_id {
            GrantRefusal::OtherClient
        } else if let Some(failure) = grant_failure(query_grant, query_user, query_key, now) {
            GrantRefusal::Grant(failure)
        } else if let Some(refusal) =
            unhonored(oauth, &query_grant.client_id, &query_grant.resource)
        {
            refusal
        } else if self
            .resource
            .as_ref()
            .is_some_and(|resource| *resource != query_grant.resource)
        {
            GrantRefusal::Resource
        } else if !requested_scopes(oauth, &query_grant.client_id, self.scope)
            .iter()
            .all(|scope| query_grant.scope.permits(scope))
        {
            return Some(TokenError::Scope);
        } else {
            return None;
        };
        Some(TokenError::Grant(refusal))
    }
}

/// The tokens a request was issued, with an ID token for a user who signed in with `openid`.
struct Issued {
    tokens: OAuthTokens,
    id_token: Option<String>,
    /// Who the Bencher CLI signed in as, which its code exchange says.
    user: Option<UserUuid>,
}

/// A successful token response (RFC 6749, section 5.1, and OIDC Core, section 3.1.3.3).
#[derive(Serialize)]
struct TokenResponse<'t> {
    access_token: &'t str,
    token_type: &'static str,
    expires_in: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    refresh_token: Option<&'t str>,
    scope: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    id_token: Option<&'t str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    user: Option<UserUuid>,
}

impl<'t> TokenResponse<'t> {
    fn new(issued: &'t Issued, now: DateTime) -> Self {
        let Issued {
            tokens,
            id_token,
            user,
        } = issued;
        let OAuthTokens {
            access_token,
            access_expiration,
            refresh_token,
            scope,
        } = tokens;
        Self {
            access_token: access_token.as_ref(),
            token_type: BEARER,
            // A live grant always leaves time; the floor keeps a client from reading the token
            // as already expired.
            expires_in: (access_expiration.timestamp() - now.timestamp()).max(1),
            refresh_token: refresh_token.as_ref().map(AsRef::as_ref),
            scope: scope.to_string(),
            id_token: id_token.as_deref(),
            user: *user,
        }
    }
}
