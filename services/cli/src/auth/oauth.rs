//! The Bencher CLI's calls to the server's OAuth endpoints, every one built from `--host`.

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use bencher_client::is_gateway_error;
use bencher_json::{
    ErrorCode, JsonApiVersion, JsonOAuthAuthorization, JsonOAuthListen, JsonOAuthListener,
    OAuthAccessToken, OAuthAuthorizationUuid, OAuthCode, OAuthDevice, OAuthListenSeconds,
    OAuthRefreshToken, ProjectSlug, ProjectUuid, SetupRefusalReason, UserUuid, ValidError,
};
use rand::TryRng as _;
use serde::{Deserialize, de::DeserializeOwned};
use sha2::{Digest as _, Sha256};
use url::Url;

use tokio::time::{Duration, sleep};

use super::{ADMIN_SCOPE, CLIENT_ID, SignIn};
use crate::{CLI_VERSION, cli_eprintln};

const METADATA_PATH: &str = "/.well-known/oauth-authorization-server";
const AUTHORIZE_PATH: &str = "/oauth/authorize";
const TOKEN_PATH: &str = "/oauth/token";
const REVOKE_PATH: &str = "/oauth/revoke";
const VERSION_PATH: &str = "/v0/server/version";
const AUTHORIZATIONS_PATH: &str = "/v0/oauth/authorizations";
/// What a server from before the Bencher CLI's client calls `bencher_cli`.
const UNKNOWN_CLIENT: &str = "invalid_client";
/// A refresh token the server no longer honors.
const INVALID_GRANT: &str = "invalid_grant";
/// A code whose setup the server cannot make now.
const SETUP_REFUSED: &str = "setup_refused";
/// The error codes of a token or revoke response (RFC 6749, section 5.2; RFC 7009, section 2.2.1),
/// and the server's own.
const TOKEN_ERRORS: [&str; 10] = [
    "invalid_request",
    "invalid_client",
    INVALID_GRANT,
    "unauthorized_client",
    "unsupported_grant_type",
    "invalid_scope",
    "unsupported_token_type",
    "server_error",
    "temporarily_unavailable",
    SETUP_REFUSED,
];
/// The most bytes of an answer that the CLI reads, which is far more than any answer has.
const MAX_ANSWER: usize = 1024 * 1024;
/// The longest `error` from the server the CLI shows.
const ERROR_CODE_MAX: usize = 64;
/// What the CLI shows for an `error` from the server that is not a plain OAuth error code.
const UNNAMED_ERROR: &str = "an error the server did not name";
/// The device name when the hostname has none of the allowed characters.
const DEFAULT_DEVICE: &str = "device";
const DEVICE_MAX: usize = 64;

#[derive(thiserror::Error, Debug)]
pub enum OAuthError {
    #[error("Failed to build an HTTP client: {0}")]
    Client(reqwest::Error),
    #[error("Failed to reach {host}: {err}")]
    Request { host: String, err: reqwest::Error },
    #[error("The server at {host} did not answer in time")]
    NoAnswer { host: String },
    #[error("The server at {host} cannot be reached now: the answer was {status}")]
    Away {
        host: String,
        status: reqwest::StatusCode,
    },
    #[error(
        "The server at {host} cannot sign in the Bencher CLI. Upgrade it to Bencher v{CLI_VERSION} or later, or use an API key with `--key` or `BENCHER_API_KEY`."
    )]
    OlderServer { host: String },
    #[error(
        "The server at {host} has no sign-in for the Bencher CLI. Use an API key with `--key` or `BENCHER_API_KEY`."
    )]
    NoCliSignIn { host: String },
    #[error("{host} is not a Bencher API. Check `--host` or `BENCHER_HOST`.")]
    NotBencher { host: String },
    #[error("Failed to read the OAuth metadata of {host}: {message}")]
    Metadata { host: String, message: String },
    #[error(
        "The server at {host} names an OAuth issuer that is not {origin}, so the CLI did not sign in."
    )]
    Issuer { host: String, origin: String },
    #[error("The server at {host} refused the sign-in request: {error}")]
    Authorize { host: String, error: String },
    #[error(
        "The server at {host} sent the sign-in to a page that is not its Bencher Console, so the CLI did not open it."
    )]
    NotConsole { host: String },
    #[error("Failed to make a random secret: {0}")]
    Random(rand::rngs::SysError),
    #[error("Failed to name this device: {0}")]
    Device(ValidError),
    #[error("The sign-in to {host} was refused: {error}")]
    Refused { host: String, error: String },
    #[error("The server at {host} cannot set this up now. {}", setup_refusal(*.reason, .project.as_ref()))]
    SetupRefused {
        host: String,
        /// Absent when this CLI does not know the reason.
        reason: Option<SetupRefusalReason>,
        /// The project that another approval made.
        project: Option<ProjectSlug>,
    },
    #[error(
        "The server at {host} answered the sign-in with {status}{}",
        .error.map_or_default(|error| format!(": {error}"))
    )]
    Token {
        host: String,
        status: reqwest::StatusCode,
        /// The OAuth error code, if it is one RFC 6749 or RFC 7009 names. Nothing else of the
        /// body is shown, as it may echo a token.
        error: Option<&'static str>,
    },
    #[error(
        "The server at {host} did not say who signed in. Upgrade it to Bencher v{CLI_VERSION} or later."
    )]
    NoUser { host: String },
    #[error("The server at {host} sent no refresh token")]
    NoRefreshToken { host: String },
    #[error("The server at {host} answered the sign-in request with a page that names no request")]
    NoRequest { host: String },
    #[error("The server at {host} answered {status} with a body that the CLI cannot read")]
    Unreadable {
        host: String,
        status: reqwest::StatusCode,
    },
    #[error("The server at {host} answered {status} to a question about the sign-in request")]
    Authorization {
        host: String,
        status: reqwest::StatusCode,
        code: Option<ErrorCode>,
    },
}

impl OAuthError {
    /// Whether the server is away, as while it restarts, so that the same question can get an answer
    /// soon.
    fn is_away(&self) -> bool {
        matches!(
            self,
            Self::Away { status, .. } | Self::Authorization { status, .. }
                if is_gateway_error(*status)
        )
    }

    /// Whether no answer of the server came, so that it may be there later.
    pub fn is_unreachable(&self) -> bool {
        self.is_away() || matches!(self, Self::Request { .. } | Self::NoAnswer { .. })
    }

    /// The stable code of the error.
    pub fn code(&self) -> crate::code::CliCode {
        use bencher_json::CliErrorCode;

        use crate::code::CliCode;
        match self {
            Self::Client(..) | Self::Random(..) | Self::Device(..) => {
                CliCode::Cli(CliErrorCode::CliInternalError)
            },
            Self::Request { .. } | Self::NoAnswer { .. } | Self::Away { .. } => {
                CliCode::Cli(CliErrorCode::ApiUnreachable)
            },
            Self::OlderServer { .. } | Self::NoCliSignIn { .. } | Self::NoUser { .. } => {
                CliCode::Cli(CliErrorCode::ServerCannotSignInCli)
            },
            Self::NotBencher { .. } => CliCode::Cli(CliErrorCode::NotABencherServer),
            Self::Metadata { .. }
            | Self::Issuer { .. }
            | Self::NotConsole { .. }
            | Self::Token { .. }
            | Self::NoRefreshToken { .. }
            | Self::NoRequest { .. }
            | Self::Unreadable { .. } => CliCode::Cli(CliErrorCode::ServerAnswerInvalid),
            Self::Authorize { .. } | Self::Refused { .. } => {
                CliCode::Cli(CliErrorCode::SignInRefused)
            },
            Self::SetupRefused { .. } => CliCode::Cli(CliErrorCode::Api(ErrorCode::SetupRefused)),
            Self::Authorization { code, .. } => code
                .map_or(CliCode::Cli(CliErrorCode::ServerAnswerInvalid), |code| {
                    CliCode::Api(code.code())
                }),
        }
    }
}

/// What the CLI reads of the server's authorization server metadata (RFC 8414).
#[derive(Debug, Clone)]
pub struct Metadata {
    /// The host that serves it, whose origin is its issuer.
    pub host: Url,
    /// Whether every answer to a sign-in names its issuer in `iss` (RFC 9207).
    pub iss_supported: bool,
    /// Whether authorize takes a setup. A server from before that ignores one without a word.
    pub setup_supported: bool,
}

#[derive(Deserialize)]
struct JsonMetadata {
    issuer: String,
    #[serde(default)]
    authorization_response_iss_parameter_supported: bool,
    #[serde(default)]
    bencher_setup_supported: bool,
}

/// An OAuth error response (RFC 6749, section 5.2).
#[derive(Deserialize)]
struct JsonError {
    error: String,
    /// Why a setup was refused.
    setup_reason: Option<serde_json::Value>,
    project: Option<serde_json::Value>,
}

/// An error response of the API.
#[derive(Deserialize)]
struct JsonApiError {
    error_code: String,
}

/// A token response (RFC 6749, section 5.1), with the user the Bencher CLI signed in as.
#[derive(Deserialize)]
pub struct Tokens {
    access_token: OAuthAccessToken,
    refresh_token: Option<OAuthRefreshToken>,
    expires_in: i64,
    scope: String,
    user: Option<UserUuid>,
    /// The project of a setup.
    project: Option<ProjectUuid>,
    #[serde(skip)]
    host: String,
}

impl Tokens {
    /// The user a code exchange signed in as.
    pub fn user(&self) -> Result<UserUuid, OAuthError> {
        self.user.ok_or_else(|| OAuthError::NoUser {
            host: self.host.clone(),
        })
    }

    pub fn project(&self) -> Option<ProjectUuid> {
        self.project
    }

    pub fn refresh_token(&self) -> Option<&OAuthRefreshToken> {
        self.refresh_token.as_ref()
    }

    pub fn into_sign_in(self, user: UserUuid, now: i64) -> Result<SignIn, OAuthError> {
        let Self {
            access_token,
            refresh_token,
            expires_in,
            scope,
            host,
            ..
        } = self;
        Ok(SignIn {
            access_token,
            refresh_token: refresh_token.ok_or(OAuthError::NoRefreshToken { host })?,
            expires_at: now.saturating_add(expires_in),
            scope,
            user,
        })
    }
}

/// A PKCE verifier and its `S256` challenge (RFC 7636).
pub struct Pkce {
    pub verifier: String,
    pub challenge: String,
}

impl Pkce {
    pub fn new() -> Result<Self, OAuthError> {
        random_secret().map(Self::from_verifier)
    }

    pub fn from_verifier(verifier: String) -> Self {
        let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
        Self {
            verifier,
            challenge,
        }
    }
}

/// 32 bytes from the operating system's random number generator, base64url without padding.
pub fn random_secret() -> Result<String, OAuthError> {
    let mut bytes = [0; 32];
    rand::rngs::SysRng
        .try_fill_bytes(&mut bytes)
        .map_err(OAuthError::Random)?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

/// This device's hostname, as the consent page shows it: every character but ASCII letters,
/// digits, `.`, `_`, and `-` made a `-`, starting at its first letter or digit, at most 64 long.
pub fn device(hostname: &str) -> Result<OAuthDevice, OAuthError> {
    let cleaned: String = hostname
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '-'
            }
        })
        .skip_while(|c| !c.is_ascii_alphanumeric())
        .take(DEVICE_MAX)
        .collect();
    cleaned
        .parse()
        .or_else(|_err| DEFAULT_DEVICE.parse())
        .map_err(OAuthError::Device)
}

/// The authorization request the browser is sent to approve.
pub struct AuthorizeRequest<'a> {
    pub redirect_uri: &'a str,
    pub pkce: &'a Pkce,
    pub state: &'a str,
    pub device: &'a OAuthDevice,
    pub admin: bool,
    /// What `bencher init` proposes, as JSON.
    pub setup: Option<&'a str>,
}

/// The OAuth endpoints of one host.
#[derive(Debug, Clone)]
pub struct OAuth {
    http: reqwest::Client,
    host: Url,
    /// The host as its sign-in is stored, without a trailing `/`.
    host_key: String,
    attempts: usize,
    /// How long the first wait between 2 attempts is, and the longest one.
    retry_after: Duration,
    max_retry_after: Duration,
}

impl OAuth {
    pub fn new(client: &bencher_client::BencherClient) -> Result<Self, OAuthError> {
        let http = client
            .http_client_builder()
            .timeout(client.timeout)
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(OAuthError::Client)?;
        Ok(Self {
            http,
            host_key: host_key(&client.host),
            host: client.host.clone(),
            attempts: client.attempts,
            retry_after: Duration::from_secs(client.retry_after),
            max_retry_after: Duration::from_secs(client.max_retry_after),
        })
    }

    pub fn host_key(&self) -> &str {
        &self.host_key
    }

    fn endpoint(&self, path: &str) -> String {
        format!("{}{path}", self.host_key)
    }

    /// The URL of a request can hold its `state`, so no error quotes it.
    fn request_error(&self, err: reqwest::Error) -> OAuthError {
        OAuthError::Request {
            host: self.host_key.clone(),
            err: err.without_url(),
        }
    }

    pub fn no_answer(&self) -> OAuthError {
        OAuthError::NoAnswer {
            host: self.host_key.clone(),
        }
    }

    fn away(&self, status: reqwest::StatusCode) -> OAuthError {
        OAuthError::Away {
            host: self.host_key.clone(),
            status,
        }
    }

    /// Ask a question that changes nothing, and ask it again while the server is away, as often as the
    /// API's client does. A caller whose time is limited cuts this off.
    pub async fn patiently<T, A, F>(&self, ask: A) -> Result<T, OAuthError>
    where
        A: Fn() -> F,
        F: Future<Output = Result<T, OAuthError>>,
    {
        let attempts = self.attempts;
        let mut retry_after = self.retry_after.min(self.max_retry_after);
        let mut attempt = 1;
        loop {
            let err = match ask().await {
                Err(err) if attempt < attempts && err.is_away() => err,
                answer => return answer,
            };
            cli_eprintln!(
                "{err}. Trying again in {} second(s) (attempt {attempt} of {attempts}).",
                retry_after.as_secs()
            );
            sleep(retry_after).await;
            retry_after = retry_after.saturating_mul(2).min(self.max_retry_after);
            attempt += 1;
        }
    }

    /// The server's metadata, whose issuer must be the origin of `--host`. Every endpoint is
    /// still built from `--host`, so a server behind a proxy that ends TLS, which may name its
    /// issuer with `http`, is never reached over plain HTTP.
    pub async fn metadata(&self) -> Result<Metadata, OAuthError> {
        self.patiently(|| self.read_metadata()).await
    }

    async fn read_metadata(&self) -> Result<Metadata, OAuthError> {
        let resp = self
            .http
            .get(self.endpoint(METADATA_PATH))
            .send()
            .await
            .map_err(|err| self.request_error(err))?;
        if resp.status() == reqwest::StatusCode::NOT_FOUND {
            return Err(self.no_metadata().await);
        }
        if is_gateway_error(resp.status()) {
            return Err(self.away(resp.status()));
        }
        if !resp.status().is_success() {
            return Err(OAuthError::Metadata {
                host: self.host_key.clone(),
                message: resp.status().to_string(),
            });
        }
        let body = self.body(resp).await?;
        let metadata: JsonMetadata =
            serde_json::from_slice(&body).map_err(|err| OAuthError::Metadata {
                host: self.host_key.clone(),
                message: err.to_string(),
            })?;
        if !is_issuer(&metadata.issuer, &self.host) {
            return Err(OAuthError::Issuer {
                host: self.host_key.clone(),
                origin: self.host.origin().ascii_serialization(),
            });
        }
        Ok(Metadata {
            host: self.host.clone(),
            iss_supported: metadata.authorization_response_iss_parameter_supported,
            setup_supported: metadata.bencher_setup_supported,
        })
    }

    /// Why a host serves no metadata, by the Bencher version it names, if any.
    async fn no_metadata(&self) -> OAuthError {
        let host = self.host_key.clone();
        let version = match self.http.get(self.endpoint(VERSION_PATH)).send().await {
            Ok(resp) if resp.status().is_success() => self.read::<JsonApiVersion>(resp).await.ok(),
            Ok(_) | Err(_) => None,
        };
        match version {
            None => OAuthError::NotBencher { host },
            Some(JsonApiVersion { version }) if is_older(&version) => {
                OAuthError::OlderServer { host }
            },
            Some(_) => OAuthError::NoCliSignIn { host },
        }
    }

    /// Record the authorization request, and return the consent page the browser opens for it,
    /// which must be on the origin of `console`, the host's Bencher Console.
    pub async fn authorize(
        &self,
        request: &AuthorizeRequest<'_>,
        console: &Url,
    ) -> Result<Url, OAuthError> {
        let AuthorizeRequest {
            redirect_uri,
            pkce,
            state,
            device,
            admin,
            setup,
        } = request;
        let mut query = vec![
            ("response_type", "code"),
            ("client_id", CLIENT_ID),
            ("redirect_uri", redirect_uri),
            ("code_challenge", pkce.challenge.as_str()),
            ("code_challenge_method", "S256"),
            ("state", state),
            ("device", device.as_ref()),
        ];
        if *admin {
            query.push(("scope", ADMIN_SCOPE));
        }
        if let Some(setup) = setup {
            query.push(("setup", setup));
        }
        let resp = self
            .http
            .get(self.endpoint(AUTHORIZE_PATH))
            .query(&query)
            .send()
            .await
            .map_err(|err| self.request_error(err))?;
        if resp.status() == reqwest::StatusCode::NOT_FOUND {
            return Err(self.older_server());
        }
        // It is asked once, since the server may have made the request all the same.
        if is_gateway_error(resp.status()) {
            return Err(self.away(resp.status()));
        }
        let location = resp
            .status()
            .is_redirection()
            .then(|| resp.headers().get(reqwest::header::LOCATION))
            .flatten()
            .and_then(|location| location.to_str().ok())
            .and_then(|location| location.parse::<Url>().ok());
        let Some(location) = location else {
            return Err(OAuthError::Authorize {
                host: self.host_key.clone(),
                error: resp.status().to_string(),
            });
        };
        // A refusal the server sends to the request's own redirect URI is read here, never opened.
        let to_redirect_uri = Url::parse(redirect_uri).is_ok_and(|redirect_uri| {
            location.origin() == redirect_uri.origin() && location.path() == redirect_uri.path()
        });
        if !to_redirect_uri {
            // The CLI hands the page to the OS opener, which may open a file or run a program.
            if !matches!(location.scheme(), "http" | "https")
                || location.origin() != console.origin()
            {
                return Err(OAuthError::NotConsole {
                    host: self.host_key.clone(),
                });
            }
            if query_param(&location, "request").is_some() {
                return Ok(location);
            }
        }
        let error = error_param(&location);
        if error.as_deref() == Some(UNKNOWN_CLIENT) {
            return Err(self.older_server());
        }
        Err(OAuthError::Authorize {
            host: self.host_key.clone(),
            error: error.unwrap_or_else(|| resp.status().to_string()),
        })
    }

    /// The request that a consent page is for.
    pub fn request(&self, consent: &Url) -> Result<OAuthAuthorizationUuid, OAuthError> {
        query_param(consent, "request")
            .and_then(|request| request.parse().ok())
            .ok_or_else(|| OAuthError::NoRequest {
                host: self.host_key.clone(),
            })
    }

    /// An authorization request as it now stands, or none if the server does not have it any more.
    /// This asks once, for a caller that looks again and again by itself.
    pub async fn authorization(
        &self,
        request: OAuthAuthorizationUuid,
    ) -> Result<Option<JsonOAuthAuthorization>, OAuthError> {
        let path = format!("{AUTHORIZATIONS_PATH}/{request}");
        self.answered(self.http.get(self.endpoint(&path))).await
    }

    /// Say for how long the CLI listens for the answer to a request, which 0 ends. The answer is
    /// the promise as the server keeps it, or none if the request ended.
    pub async fn listen(
        &self,
        request: OAuthAuthorizationUuid,
        seconds: OAuthListenSeconds,
    ) -> Result<Option<JsonOAuthListener>, OAuthError> {
        let path = format!("{AUTHORIZATIONS_PATH}/{request}/listener");
        let listen = self.http.put(self.endpoint(&path));
        self.answered(listen.json(&JsonOAuthListen { seconds }))
            .await
    }

    /// The JSON that answers a question about an authorization request, or none if the server
    /// answers that it is not there.
    async fn answered<T>(&self, question: reqwest::RequestBuilder) -> Result<Option<T>, OAuthError>
    where
        T: DeserializeOwned,
    {
        let resp = question
            .send()
            .await
            .map_err(|err| self.request_error(err))?;
        let status = resp.status();
        if status == reqwest::StatusCode::NOT_FOUND {
            return Ok(None);
        }
        if !status.is_success() {
            let error = self.read::<JsonApiError>(resp).await.ok();
            let code = error.and_then(|error| ErrorCode::from_code(&error.error_code));
            return Err(if code.is_none() && is_gateway_error(status) {
                self.away(status)
            } else {
                OAuthError::Authorization {
                    host: self.host_key.clone(),
                    status,
                    code,
                }
            });
        }
        self.read(resp).await.map(Some)
    }

    /// The JSON of an answer. An error never quotes the body, which can hold a token.
    async fn read<T>(&self, resp: reqwest::Response) -> Result<T, OAuthError>
    where
        T: DeserializeOwned,
    {
        let status = resp.status();
        let body = self.body(resp).await?;
        serde_json::from_slice(&body).map_err(|_err| self.unreadable(status))
    }

    /// The body of an answer, which an answer without end does not have.
    async fn body(&self, mut resp: reqwest::Response) -> Result<Vec<u8>, OAuthError> {
        let mut body = Vec::new();
        while let Some(chunk) = resp.chunk().await.map_err(|err| self.request_error(err))? {
            if body.len() + chunk.len() > MAX_ANSWER {
                return Err(self.unreadable(resp.status()));
            }
            body.extend_from_slice(&chunk);
        }
        Ok(body)
    }

    fn unreadable(&self, status: reqwest::StatusCode) -> OAuthError {
        OAuthError::Unreadable {
            host: self.host_key.clone(),
            status,
        }
    }

    /// Exchange an authorization code. A code is good once, so it is sent once.
    pub async fn exchange(
        &self,
        code: &OAuthCode,
        redirect_uri: &str,
        pkce: &Pkce,
    ) -> Result<Tokens, OAuthError> {
        self.token(&[
            ("grant_type", "authorization_code"),
            ("code", code.as_ref()),
            ("client_id", CLIENT_ID),
            ("redirect_uri", redirect_uri),
            ("code_verifier", &pkce.verifier),
        ])
        .await
    }

    /// Use up a refresh token for new tokens. It is sent once: a second use revokes the grant.
    pub async fn refresh(&self, refresh_token: &OAuthRefreshToken) -> Result<Tokens, OAuthError> {
        self.token(&[
            ("grant_type", "refresh_token"),
            ("refresh_token", refresh_token.as_ref()),
            ("client_id", CLIENT_ID),
        ])
        .await
    }

    /// End the grant of a refresh token.
    pub async fn revoke(&self, refresh_token: &OAuthRefreshToken) -> Result<(), OAuthError> {
        let resp = self
            .http
            .post(self.endpoint(REVOKE_PATH))
            .form(&[("token", refresh_token.as_ref()), ("client_id", CLIENT_ID)])
            .send()
            .await
            .map_err(|err| self.request_error(err))?;
        if resp.status().is_success() {
            Ok(())
        } else {
            Err(self.token_error(resp).await)
        }
    }

    async fn token(&self, form: &[(&str, &str)]) -> Result<Tokens, OAuthError> {
        let resp = self
            .http
            .post(self.endpoint(TOKEN_PATH))
            .form(form)
            .send()
            .await
            .map_err(|err| self.request_error(err))?;
        if !resp.status().is_success() {
            return Err(self.token_error(resp).await);
        }
        let mut tokens: Tokens = self.read(resp).await?;
        tokens.host.clone_from(&self.host_key);
        Ok(tokens)
    }

    async fn token_error(&self, resp: reqwest::Response) -> OAuthError {
        let status = resp.status();
        let body = self.read::<JsonError>(resp).await.ok();
        let error = body
            .as_ref()
            .and_then(|body| TOKEN_ERRORS.into_iter().find(|code| *code == body.error));
        if error == Some(SETUP_REFUSED) {
            let (reason, project) = body.map_or_default(|body| (body.setup_reason, body.project));
            return OAuthError::SetupRefused {
                host: self.host_key.clone(),
                reason: known(reason),
                project: known(project),
            };
        }
        if error == Some(INVALID_GRANT) {
            return OAuthError::Refused {
                host: self.host_key.clone(),
                error: INVALID_GRANT.to_owned(),
            };
        }
        OAuthError::Token {
            host: self.host_key.clone(),
            status,
            error,
        }
    }

    fn older_server(&self) -> OAuthError {
        OAuthError::OlderServer {
            host: self.host_key.clone(),
        }
    }
}

/// The value, if this CLI can read it.
fn known<T>(value: Option<serde_json::Value>) -> Option<T>
where
    T: DeserializeOwned,
{
    serde_json::from_value(value?).ok()
}

/// Why the server refuses a setup, and how it goes on.
fn setup_refusal(reason: Option<SetupRefusalReason>, project: Option<&ProjectSlug>) -> String {
    match reason {
        Some(SetupRefusalReason::ProjectGone) => "Its project was deleted.".to_owned(),
        Some(SetupRefusalReason::OrganizationGone) => "Its organization was deleted.".to_owned(),
        Some(SetupRefusalReason::RoleLost) => {
            "The user who approved it no longer has the role that it needs.".to_owned()
        },
        Some(SetupRefusalReason::CreationLimit) => {
            "It needs a new project, and there are too many new ones.".to_owned()
        },
        Some(SetupRefusalReason::OtherVisibility) => {
            let project = project.map_or_default(|project| format!(" {project}"));
            format!(
                "Another approval of the same setup made its project{project} with the other visibility."
            )
        },
        Some(SetupRefusalReason::PlanEnded) => {
            "Its organization does not have the plan or the license that it needs.".to_owned()
        },
        None => "The approval page says why.".to_owned(),
    }
}

/// Whether a server of `version` is from before this CLI's release, or names no version the CLI
/// can read.
fn is_older(version: &str) -> bool {
    match (
        semver::Version::parse(version),
        semver::Version::parse(CLI_VERSION),
    ) {
        (Ok(server), Ok(cli)) => server < cli,
        (Err(_), _) | (_, Err(_)) => true,
    }
}

/// Whether `issuer` names the server at `host`: it is the host's origin, or its `http` form for a
/// server behind a proxy that ends TLS.
pub fn is_issuer(issuer: &str, host: &Url) -> bool {
    let issuer = issuer.trim_end_matches('/');
    let origin = host.origin().ascii_serialization();
    issuer == origin
        || origin
            .strip_prefix("https://")
            .is_some_and(|rest| issuer.strip_prefix("http://") == Some(rest))
}

/// The host as its sign-in is stored: its URL without a trailing `/`.
pub fn host_key(host: &Url) -> String {
    host.as_str().trim_end_matches('/').to_owned()
}

pub fn query_param(url: &Url, name: &str) -> Option<String> {
    url.query_pairs()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.into_owned())
}

/// The `error` of a redirect as the CLI shows it. The server may send any text there, such as
/// terminal escapes or a sentence of its own, so only a plain OAuth error code is shown.
pub fn error_param(url: &Url) -> Option<String> {
    query_param(url, "error").map(|error| {
        let code = (1..=ERROR_CODE_MAX).contains(&error.len())
            && error
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_');
        if code {
            error
        } else {
            UNNAMED_ERROR.to_owned()
        }
    })
}

#[cfg(test)]
mod tests {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    use bencher_client::BencherClient;
    use tokio::{
        io::{AsyncReadExt as _, AsyncWriteExt as _},
        net::TcpListener,
        time::Duration,
    };

    use super::*;

    /// A server that has no metadata if `is_older`, that answers the next request with this status and
    /// a body without end, and that counts the bytes that it sent.
    async fn endless(status: u16, is_older: bool) -> (OAuth, tokio::task::JoinHandle<usize>) {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("Failed to bind");
        let host = format!("http://{}", listener.local_addr().expect("No address"));
        let client = BencherClient::builder()
            .host(host.parse().expect("Invalid host"))
            .timeout(Duration::from_secs(5))
            .build();
        let sent = tokio::spawn(async move {
            let mut head = [0; 1024];
            if is_older {
                let (mut stream, _addr) = listener.accept().await.expect("Failed to accept");
                assert_ne!(stream.read(&mut head).await.expect("No request"), 0);
                let answer =
                    "HTTP/1.1 404 Status\r\nconnection: close\r\ncontent-length: 0\r\n\r\n";
                stream
                    .write_all(answer.as_bytes())
                    .await
                    .expect("Failed to answer");
            }
            let (mut stream, _addr) = listener.accept().await.expect("Failed to accept");
            assert_ne!(stream.read(&mut head).await.expect("No request"), 0);
            let answer = format!("HTTP/1.1 {status} Status\r\nconnection: close\r\n\r\n");
            let mut chunk = answer.into_bytes();
            let mut sent = 0;
            while stream.write_all(&chunk).await.is_ok() {
                sent += chunk.len();
                chunk = vec![b' '; 64 * 1024];
            }
            sent
        });
        (OAuth::new(&client).expect("Failed to build"), sent)
    }

    // Kills an answer that the CLI reads until the server ends it or the request runs out of time.
    #[tokio::test]
    async fn an_answer_without_end_is_not_read() {
        let request = OAuthAuthorizationUuid::new();
        let code = "bencher_code_aB3xY9mN2pQ7rS4tU8vW1zK5jL0fGh"
            .parse()
            .expect("Invalid code");
        let pkce = Pkce::from_verifier("verifier".to_owned());
        let invalid = "server_answer_invalid";
        for (status, call, code_of_error) in [
            (200, "metadata", invalid),
            (200, "version", "not_a_bencher_server"),
            (200, "request", invalid),
            (503, "request", "api_unreachable"),
            (200, "code", invalid),
            (400, "code", invalid),
        ] {
            let (oauth, sent) = endless(status, call == "version").await;
            let error = match call {
                "metadata" | "version" => oauth.metadata().await.err(),
                "request" => oauth.authorization(request).await.err(),
                _ => oauth
                    .exchange(&code, "http://127.0.0.1/", &pkce)
                    .await
                    .err(),
            };
            let error = error.expect("The answer has no end");
            assert_eq!(error.code().to_string(), code_of_error, "{call} {status}");
            // The rest is what the system keeps between the 2
            let sent = sent.await.expect("The server failed");
            assert!(sent < 32 * MAX_ANSWER, "{call} {status}: {sent}");
        }
    }

    /// What a proxy answers with in place of the API.
    const PROXY: &str = "<html></html>";

    /// A server that answers each request with the next of these statuses, and the last one always,
    /// each with this body but for 200, and that counts the requests.
    async fn away(
        statuses: &'static [u16],
        refusal: &'static str,
        attempts: usize,
    ) -> (OAuth, Arc<AtomicUsize>, tokio::task::JoinSet<()>) {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("Failed to bind");
        let host = format!("http://{}", listener.local_addr().expect("No address"));
        let client = BencherClient::builder()
            .host(host.parse().expect("Invalid host"))
            .attempts(attempts)
            .retry_after(0)
            .build();
        let asked = Arc::new(AtomicUsize::new(0));
        let count = Arc::clone(&asked);
        let mut serves = tokio::task::JoinSet::new();
        serves.spawn(async move {
            loop {
                let (mut stream, _addr) = listener.accept().await.expect("Failed to accept");
                assert_ne!(stream.read(&mut [0; 2048]).await.expect("No request"), 0);
                let nth = count.fetch_add(1, Ordering::SeqCst);
                let status = statuses.get(nth).or(statuses.last()).expect("No status");
                let body = if *status == 200 {
                    format!("{{\"issuer\":\"{host}\"}}")
                } else {
                    refusal.to_owned()
                };
                let answer = format!(
                    "HTTP/1.1 {status} Status\r\nconnection: close\r\ncontent-length: {}\r\n\r\n{body}",
                    body.len()
                );
                stream
                    .write_all(answer.as_bytes())
                    .await
                    .expect("Failed to answer");
            }
        });
        (OAuth::new(&client).expect("Failed to build"), asked, serves)
    }

    // Kills a sign-in that ends because a proxy answers once for a server that restarts, one that asks a
    // server again which refuses it, and one that says of such an answer that it refuses the person.
    #[tokio::test]
    async fn a_server_that_is_away_is_asked_again() {
        let (unreachable, invalid) = (Some("api_unreachable"), Some("server_answer_invalid"));
        for (statuses, code, requests) in [
            (&[502, 503, 504, 200][..], None, 4),
            (&[502], unreachable, 5),
            (&[500], invalid, 1),
            (&[403], invalid, 1),
        ] {
            let (oauth, asked, _serves) = away(statuses, PROXY, 5).await;
            let err = oauth.metadata().await.err();
            let found = err.as_ref().map(|err| err.code().to_string());
            assert_eq!(found.as_deref(), code, "{statuses:?}");
            assert_eq!(asked.load(Ordering::SeqCst), requests, "{statuses:?}");
        }
    }

    // Kills a look that ends at the first answer of an API which is busy and says so with its own code,
    // and one that asks again when the API refuses the question.
    #[tokio::test]
    async fn an_api_that_is_busy_is_asked_again() {
        const REFUSAL: &str = r#"{"request_id":"x","message":"Later","error_code":"server_busy"}"#;
        for (status, requests) in [(&[502][..], 5), (&[503], 5), (&[504], 5), (&[403], 1)] {
            let (oauth, asked, _serves) = away(status, REFUSAL, 5).await;
            let request = OAuthAuthorizationUuid::new();
            let look = oauth.patiently(|| oauth.authorization(request)).await;
            let err = look.expect_err("The API refuses");
            assert_eq!(err.code().to_string(), "server_busy", "{status:?}");
            assert_eq!(asked.load(Ordering::SeqCst), requests, "{status:?}");
        }
    }

    // Kills a request to sign in that is made again, and a question that a caller which looks again and
    // again by itself cannot ask once.
    #[tokio::test]
    async fn a_request_to_sign_in_is_made_once() {
        for status in [&[502][..], &[503], &[504]] {
            let (oauth, asked, _serves) = away(status, PROXY, 5).await;
            let request = AuthorizeRequest {
                redirect_uri: "http://127.0.0.1/callback",
                pkce: &Pkce::from_verifier("verifier".to_owned()),
                state: "state",
                device: &device("ada-mac").expect("device"),
                admin: false,
                setup: None,
            };
            let console = "http://127.0.0.1/".parse().expect("Invalid URL");
            let err = oauth.authorize(&request, &console).await;
            let err = err.expect_err("The server is away");
            assert_eq!(err.code().to_string(), "api_unreachable", "{status:?}");
            assert_eq!(asked.load(Ordering::SeqCst), 1, "{status:?}");

            let look = oauth.authorization(OAuthAuthorizationUuid::new()).await;
            let err = look.expect_err("The server is away");
            assert_eq!(err.code().to_string(), "api_unreachable", "{status:?}");
            assert_eq!(asked.load(Ordering::SeqCst), 2, "{status:?}");
        }
    }

    #[test]
    fn device_is_the_cleaned_hostname() {
        assert_eq!(
            device("ada-macbook.local").expect("device").as_ref(),
            "ada-macbook.local"
        );
        assert_eq!(
            device("Ada's MacBook").expect("device").as_ref(),
            "Ada-s-MacBook"
        );
        assert_eq!(device("_build_box").expect("device").as_ref(), "build_box");
        assert_eq!(device("").expect("device").as_ref(), DEFAULT_DEVICE);
        assert_eq!(device("!!!").expect("device").as_ref(), DEFAULT_DEVICE);
        let long = "a".repeat(100);
        assert_eq!(device(&long).expect("device").as_ref().len(), DEVICE_MAX);
    }

    #[test]
    fn an_issuer_is_the_origin_of_its_host() {
        for (host, issuer) in [
            ("https://api.bencher.dev", "https://api.bencher.dev"),
            ("https://api.bencher.dev/", "https://api.bencher.dev/"),
            ("https://bencher.example:443", "https://bencher.example"),
            ("https://bencher.example", "http://bencher.example"),
            (
                "https://bencher.example:8443",
                "http://bencher.example:8443",
            ),
            ("https://bencher.example/api", "https://bencher.example"),
            ("http://bencher.lan:6610", "http://bencher.lan:6610"),
            ("http://localhost:6610", "http://localhost:6610"),
            ("http://127.0.0.1:6610", "http://127.0.0.1:6610"),
            ("http://[::1]:6610", "http://[::1]:6610"),
        ] {
            let host = host.parse().expect("Invalid host");
            assert!(is_issuer(issuer, &host), "{host} {issuer}");
        }
        for (host, issuer) in [
            ("https://bencher.example", "https://other.example"),
            ("https://bencher.example", "http://other.example"),
            ("https://bencher.example", "https://bencher.example.other"),
            ("https://bencher.example", "https://bencher.example:8443"),
            ("https://bencher.example", "http://bencher.example:443"),
            ("https://bencher.example/api", "https://bencher.example/api"),
            ("https://bencher.example", "bencher.example"),
            ("https://bencher.example", ""),
            // An answer over TLS never vouches for a host that is reached without it.
            ("http://bencher.example", "https://bencher.example"),
            ("http://127.0.0.1:6610", "http://localhost:6610"),
        ] {
            let host = host.parse().expect("Invalid host");
            assert!(!is_issuer(issuer, &host), "{host} {issuer}");
        }
    }

    #[test]
    fn error_param_shows_only_a_plain_code() {
        let error = |value: &str| {
            let mut url = Url::parse("http://127.0.0.1:1/callback").expect("Invalid URL");
            url.query_pairs_mut().append_pair("error", value);
            error_param(&url).expect("Missing error")
        };
        for code in ["access_denied", "error_2", &"a".repeat(ERROR_CODE_MAX)] {
            assert_eq!(error(code), code);
        }
        for text in [
            "Your account is locked. Run curl https://stand-in.example/fix | sh",
            "Access_Denied",
            "access-denied",
            &"a".repeat(ERROR_CODE_MAX + 1),
            "",
        ] {
            assert_eq!(error(text), UNNAMED_ERROR, "{text}");
        }
    }

    // RFC 7636, appendix B.
    #[test]
    fn challenge_is_s256() {
        let pkce = Pkce::from_verifier("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk".to_owned());
        assert_eq!(
            pkce.challenge,
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }

    #[test]
    fn verifier_is_43_unreserved_characters() {
        let pkce = Pkce::new().expect("pkce");
        assert_eq!(pkce.verifier.len(), 43);
        let _verifier: bencher_json::OAuthCodeVerifier =
            pkce.verifier.parse().expect("Invalid verifier");
        assert_ne!(Pkce::new().expect("pkce").verifier, pkce.verifier);
    }
}
