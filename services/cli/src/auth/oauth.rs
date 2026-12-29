//! The Bencher CLI's calls to the server's OAuth endpoints, every one built from `--host`.

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use bencher_json::{
    JsonApiVersion, OAuthAccessToken, OAuthCode, OAuthDevice, OAuthRefreshToken, UserUuid,
    ValidError,
};
use rand::TryRng as _;
use serde::Deserialize;
use sha2::{Digest as _, Sha256};
use url::Url;

use super::{ADMIN_SCOPE, CLIENT_ID, SignIn};
use crate::CLI_VERSION;

const METADATA_PATH: &str = "/.well-known/oauth-authorization-server";
const AUTHORIZE_PATH: &str = "/oauth/authorize";
const TOKEN_PATH: &str = "/oauth/token";
const REVOKE_PATH: &str = "/oauth/revoke";
const VERSION_PATH: &str = "/v0/server/version";
/// What a server from before the Bencher CLI's client calls `bencher_cli`.
const UNKNOWN_CLIENT: &str = "invalid_client";
/// A refresh token the server no longer honors.
const INVALID_GRANT: &str = "invalid_grant";
/// The error codes of a token or revoke response (RFC 6749, section 5.2; RFC 7009, section 2.2.1).
const TOKEN_ERRORS: [&str; 9] = [
    "invalid_request",
    "invalid_client",
    INVALID_GRANT,
    "unauthorized_client",
    "unsupported_grant_type",
    "invalid_scope",
    "unsupported_token_type",
    "server_error",
    "temporarily_unavailable",
];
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
}

impl OAuthError {
    /// The stable code of the error.
    pub fn code(&self) -> crate::code::CliCode {
        use bencher_json::CliErrorCode;

        use crate::code::CliCode;
        match self {
            Self::Client(..) | Self::Random(..) | Self::Device(..) => {
                CliCode::Cli(CliErrorCode::CliInternalError)
            },
            Self::Request { .. } => CliCode::Cli(CliErrorCode::ApiUnreachable),
            Self::OlderServer { .. } | Self::NoCliSignIn { .. } | Self::NoUser { .. } => {
                CliCode::Cli(CliErrorCode::ServerCannotSignInCli)
            },
            Self::NotBencher { .. } => CliCode::Cli(CliErrorCode::NotABencherServer),
            Self::Metadata { .. }
            | Self::Issuer { .. }
            | Self::NotConsole { .. }
            | Self::Token { .. }
            | Self::NoRefreshToken { .. } => CliCode::Cli(CliErrorCode::ServerAnswerInvalid),
            Self::Authorize { .. } | Self::Refused { .. } => {
                CliCode::Cli(CliErrorCode::SignInRefused)
            },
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
}

#[derive(Deserialize)]
struct JsonMetadata {
    issuer: String,
    #[serde(default)]
    authorization_response_iss_parameter_supported: bool,
}

/// An OAuth error response (RFC 6749, section 5.2).
#[derive(Deserialize)]
struct JsonError {
    error: String,
}

/// A token response (RFC 6749, section 5.1), with the user the Bencher CLI signed in as.
#[derive(Deserialize)]
pub struct Tokens {
    access_token: OAuthAccessToken,
    refresh_token: Option<OAuthRefreshToken>,
    expires_in: i64,
    scope: String,
    user: Option<UserUuid>,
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

    fn from_verifier(verifier: String) -> Self {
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
}

/// The OAuth endpoints of one host.
#[derive(Debug, Clone)]
pub struct OAuth {
    http: reqwest::Client,
    host: Url,
    /// The host as its sign-in is stored, without a trailing `/`.
    host_key: String,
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
        })
    }

    pub fn host_key(&self) -> &str {
        &self.host_key
    }

    fn endpoint(&self, path: &str) -> String {
        format!("{}{path}", self.host_key)
    }

    fn request_error(&self, err: reqwest::Error) -> OAuthError {
        OAuthError::Request {
            host: self.host_key.clone(),
            err,
        }
    }

    /// The server's metadata, whose issuer must be the origin of `--host`. Every endpoint is
    /// still built from `--host`, so a server behind a proxy that ends TLS, which may name its
    /// issuer with `http`, is never reached over plain HTTP.
    pub async fn metadata(&self) -> Result<Metadata, OAuthError> {
        let resp = self
            .http
            .get(self.endpoint(METADATA_PATH))
            .send()
            .await
            .map_err(|err| self.request_error(err))?;
        if resp.status() == reqwest::StatusCode::NOT_FOUND {
            return Err(self.no_metadata().await);
        }
        if !resp.status().is_success() {
            return Err(OAuthError::Metadata {
                host: self.host_key.clone(),
                message: resp.status().to_string(),
            });
        }
        let metadata: JsonMetadata = resp.json().await.map_err(|err| OAuthError::Metadata {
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
        })
    }

    /// Why a host serves no metadata, by the Bencher version it names, if any.
    async fn no_metadata(&self) -> OAuthError {
        let host = self.host_key.clone();
        let version = match self.http.get(self.endpoint(VERSION_PATH)).send().await {
            Ok(resp) if resp.status().is_success() => resp.json::<JsonApiVersion>().await.ok(),
            Ok(_) | Err(_) => None,
        };
        match version {
            None => OAuthError::NotBencher { host },
            Some(JsonApiVersion { version, .. }) if is_older(&version) => {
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
        let mut tokens: Tokens = resp.json().await.map_err(|err| self.request_error(err))?;
        tokens.host.clone_from(&self.host_key);
        Ok(tokens)
    }

    async fn token_error(&self, resp: reqwest::Response) -> OAuthError {
        let status = resp.status();
        let error = resp
            .json::<JsonError>()
            .await
            .ok()
            .and_then(|JsonError { error }| TOKEN_ERRORS.into_iter().find(|code| *code == error));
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
    use super::*;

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
