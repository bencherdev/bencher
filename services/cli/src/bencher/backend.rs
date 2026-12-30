use std::{
    fmt,
    ops::Deref,
    sync::{Arc, OnceLock},
    time::Duration,
};

use bencher_json::{BENCHER_API_URL, BENCHER_URL, JsonApiVersion, JsonConsole};
use serde::{Serialize, de::DeserializeOwned};

use crate::{
    CLI_VERSION, cli_eprintln_quietable,
    parser::{CliBackend, CliBackendOptions, CliHost},
};
#[cfg(feature = "plus")]
use crate::{
    auth::{AuthError, HostSignIn, OAuth},
    cli_eprintln,
};

/// How the API refuses a bearer that is not a browser session, for an action that needs one.
const SESSION_ONLY: &str = "Only a user session";
const FORBIDDEN: u16 = 403;
#[cfg(feature = "plus")]
const UNAUTHORIZED: u16 = 401;

#[derive(Debug, Clone)]
pub struct PubBackend {
    inner: Backend,
}

#[derive(Debug, Clone)]
pub struct AuthBackend {
    inner: Backend,
}

#[derive(Debug, Clone)]
pub struct Backend {
    client: bencher_client::BencherClient,
    /// The stored sign-in for the host, used when no key or token is given.
    #[cfg(feature = "plus")]
    sign_in: Option<Arc<HostSignIn>>,
    /// The server's version, fetched once and shared by every clone of the backend.
    api_version: Arc<OnceLock<String>>,
}

#[derive(Clone, Copy)]
enum BackendKind {
    Pub,
    Auth,
}

#[derive(thiserror::Error, Debug)]
pub enum BackendError {
    #[error("Failed to parse host URL: {0}")]
    ParseHost(bencher_json::ValidError),
    #[cfg_attr(
        feature = "plus",
        error(
            "Failed to find Bencher API credential, and this API endpoint requires authorization. Run `bencher auth login`, or set `--key`/`BENCHER_API_KEY`."
        )
    )]
    #[cfg_attr(
        not(feature = "plus"),
        error(
            "Failed to find Bencher API credential, and this API endpoint requires authorization. Set `--token`/`BENCHER_API_TOKEN` or `--key`/`BENCHER_API_KEY`."
        )
    )]
    NoCredential,
    #[error("Failed to get API server version: {0}")]
    ApiVersion(bencher_client::ClientError),
    #[error("{err}\nHint: This may be due to a version mismatch. {mismatch}")]
    ClientMismatch {
        mismatch: Box<VersionMismatch>,
        err: bencher_client::ClientError,
    },
    #[error("{0}")]
    Client(#[from] bencher_client::ClientError),
    #[error("{err}\nHint: Do this in the Bencher Console{at}.", at = console.as_ref().map_or_default(|console| format!(" at {console}")))]
    SessionOnly {
        err: bencher_client::ClientError,
        console: Option<Box<url::Url>>,
    },
    #[error("Invalid console URL: {0}")]
    BadConsoleUrl(bencher_json::ValidError),
    #[cfg(feature = "plus")]
    #[error("{0}")]
    Auth(#[from] AuthError),
}

impl BackendError {
    /// The stable code of the error.
    pub fn code(&self) -> crate::code::CliCode {
        use bencher_json::CliErrorCode;

        use crate::code::CliCode;
        match self {
            Self::ParseHost(..) => CliCode::Cli(CliErrorCode::HostInvalid),
            Self::NoCredential => CliCode::Cli(CliErrorCode::CredentialMissing),
            Self::ApiVersion(err) => crate::code::client_code(err),
            Self::ClientMismatch { err, .. } => crate::code::client_code(err),
            Self::Client(err) => crate::code::client_code(err),
            Self::SessionOnly { err, .. } => crate::code::client_code(err),
            Self::BadConsoleUrl(..) => CliCode::Cli(CliErrorCode::ConsoleUrlInvalid),
            #[cfg(feature = "plus")]
            Self::Auth(err) => err.code(),
        }
    }
}

impl TryFrom<CliBackend> for PubBackend {
    type Error = BackendError;

    fn try_from(backend: CliBackend) -> Result<Self, Self::Error> {
        (backend, BackendKind::Pub)
            .try_into()
            .map(|inner| Self { inner })
    }
}

impl TryFrom<CliBackend> for AuthBackend {
    type Error = BackendError;

    fn try_from(backend: CliBackend) -> Result<Self, Self::Error> {
        (backend, BackendKind::Auth)
            .try_into()
            .map(|inner| Self { inner })
    }
}

impl TryFrom<(CliBackend, BackendKind)> for Backend {
    type Error = BackendError;

    fn try_from((backend, kind): (CliBackend, BackendKind)) -> Result<Self, Self::Error> {
        let CliBackend {
            host,
            token,
            key,
            options,
        } = backend;
        let mut builder = client_builder(CliHost { host, options })?;

        // `--key` takes precedence: if a key is supplied, send it as the bearer.
        // Otherwise fall back to the JWT `--token`, and then to the stored sign-in for the
        // host. The CLI's `bencher_credential` ArgGroup already enforces that the key and
        // token are mutually exclusive, so at most one is set in practice.
        if let Some(key) = key {
            builder = builder.key(key);
        } else if let Some(token) = token {
            builder = builder.token(token);
        } else {
            #[cfg(feature = "plus")]
            {
                let client = builder.build();
                let sign_in = stored_sign_in(&client);
                if sign_in.is_none() && matches!(kind, BackendKind::Auth) {
                    return Err(BackendError::NoCredential);
                }
                return Ok(Self {
                    client,
                    sign_in: sign_in.map(Arc::new),
                    api_version: Arc::default(),
                });
            }
            #[cfg(not(feature = "plus"))]
            if matches!(kind, BackendKind::Auth) {
                return Err(BackendError::NoCredential);
            }
        }

        Ok(Self {
            client: builder.build(),
            #[cfg(feature = "plus")]
            sign_in: None,
            api_version: Arc::default(),
        })
    }
}

/// A client builder for the host, with no credential.
pub fn client_builder(host: CliHost) -> Result<bencher_client::BencherClientBuilder, BackendError> {
    let CliHost { host, options } = host;
    let CliBackendOptions {
        insecure_host,
        native_tls,
        timeout,
        attempts,
        retry_after,
        max_retry_after,
        strict,
    } = options;
    let host = host.try_into().map_err(BackendError::ParseHost)?;
    Ok(bencher_client::BencherClient::builder()
        .host(host)
        .insecure_host(insecure_host)
        .native_tls(native_tls)
        .timeout(Duration::from_secs(timeout.into()))
        .attempts(attempts.into())
        .retry_after(retry_after.into())
        .max_retry_after(max_retry_after.into())
        .strict(strict)
        .log(true))
}

impl Deref for PubBackend {
    type Target = Backend;

    fn deref(&self) -> &Self::Target {
        &self.inner
    }
}

impl PubBackend {
    pub fn log(mut self, log: bool) -> Self {
        self.inner.client.log = log;
        self
    }

    /// Prints the failed attempts of a request whose response is not logged.
    #[cfg(feature = "plus")]
    pub fn log_attempts(mut self, log_attempts: bool) -> Self {
        self.inner.client.log_attempts = log_attempts;
        self
    }
}

impl Deref for AuthBackend {
    type Target = Backend;

    fn deref(&self) -> &Self::Target {
        &self.inner
    }
}

impl AuthBackend {
    pub fn log(mut self, log: bool) -> Self {
        self.inner.client.log = log;
        self
    }
}

impl Backend {
    /// A backend that sends with the stored sign-in.
    #[cfg(feature = "plus")]
    pub fn with_sign_in(client: bencher_client::BencherClient, sign_in: HostSignIn) -> Self {
        Self {
            client,
            sign_in: Some(Arc::new(sign_in)),
            api_version: Arc::default(),
        }
    }

    pub async fn send<F, R, T, E>(&self, sender: F) -> Result<serde_json::Value, BackendError>
    where
        F: Fn(bencher_client::Client) -> R,
        R: Future<
            Output = Result<
                progenitor_client::ResponseValue<T>,
                bencher_client::Error<bencher_client::types::Error>,
            >,
        >,
        T: Serialize + DeserializeOwned,
        E: std::error::Error + Send + Sync + 'static,
        bencher_client::JsonValue: TryFrom<T, Error = E>,
    {
        self.send_with(sender)
            .await
            .map(|json: bencher_client::JsonValue| json.into())
    }

    pub async fn send_with<F, R, T, Json, E>(&self, sender: F) -> Result<Json, BackendError>
    where
        F: Fn(bencher_client::Client) -> R,
        R: Future<
            Output = Result<
                progenitor_client::ResponseValue<T>,
                bencher_client::Error<bencher_client::types::Error>,
            >,
        >,
        T: Serialize + DeserializeOwned,
        Json: DeserializeOwned + Serialize + TryFrom<T, Error = E>,
        E: std::error::Error + Send + Sync + 'static,
    {
        self.send_with_unread(sender)
            .await
            .map(|(json, _unread_warnings)| json)
    }

    /// As [`Self::send_with`], with the count of the report warnings this build cannot read.
    pub async fn send_with_unread<F, R, T, Json, E>(
        &self,
        sender: F,
    ) -> Result<(Json, u32), BackendError>
    where
        F: Fn(bencher_client::Client) -> R,
        R: Future<
            Output = Result<
                progenitor_client::ResponseValue<T>,
                bencher_client::Error<bencher_client::types::Error>,
            >,
        >,
        T: Serialize + DeserializeOwned,
        Json: DeserializeOwned + Serialize + TryFrom<T, Error = E>,
        E: std::error::Error + Send + Sync + 'static,
    {
        let sender = &sender;
        self.send_as(|client| async move { client.send_with_unread(sender).await })
            .await
    }

    /// As [`Self::send_with`], for a response that is a file, whose bytes it returns as they
    /// arrive.
    #[cfg(feature = "plus")]
    pub async fn send_stream<F, R>(
        &self,
        sender: F,
    ) -> Result<bencher_client::ByteStream, BackendError>
    where
        F: Fn(bencher_client::Client) -> R,
        R: Future<
            Output = Result<
                progenitor_client::ResponseValue<bencher_client::ByteStream>,
                bencher_client::Error<bencher_client::ByteStream>,
            >,
        >,
    {
        let sender = &sender;
        self.send_as(|client| async move { client.send_stream(sender).await })
            .await
    }

    /// Whether its requests carry a credential: a key, a token, or the stored sign-in.
    #[cfg(feature = "plus")]
    pub fn has_credential(&self) -> bool {
        self.client.key.is_some() || self.client.token.is_some() || self.sign_in.is_some()
    }

    /// Sends with the backend's credential, after the version check.
    async fn send_as<F, R, T>(&self, request: F) -> Result<T, BackendError>
    where
        F: Fn(bencher_client::BencherClient) -> R,
        R: Future<Output = Result<T, bencher_client::ClientError>>,
    {
        let mismatch = self.check_version().await?;
        let client = self.client().await?;
        let sent = request(client.clone()).await;
        #[cfg(feature = "plus")]
        let sent = if let Some(sign_in) = &self.sign_in
            && let Err(err) = &sent
            && is_unauthorized(err)
            && let Some(used) = &client.access_token
        {
            // The server no longer takes the access token: refresh once and send again.
            let access_token = sign_in.refresh(used).await?;
            request(self.with_access_token(access_token)).await
        } else {
            sent
        };
        match sent {
            Ok(response) => Ok(response),
            Err(err) => Err(self.error(err, mismatch).await),
        }
    }

    /// A single attempt, without the version check, for a request whose failure the caller passes over.
    pub async fn send_once<F, R, T, Json, E>(&self, sender: F) -> Result<Json, BackendError>
    where
        F: Fn(bencher_client::Client) -> R,
        R: Future<
            Output = Result<
                progenitor_client::ResponseValue<T>,
                bencher_client::Error<bencher_client::types::Error>,
            >,
        >,
        T: Serialize + DeserializeOwned,
        Json: DeserializeOwned + Serialize + TryFrom<T, Error = E>,
        E: std::error::Error + Send + Sync + 'static,
    {
        let mut client = self.client().await?;
        client.attempts = 1;
        client.send_with(sender).await.map_err(Into::into)
    }

    /// The client to send with: with the stored sign-in's access token, refreshed first if it is
    /// past its time.
    #[cfg(feature = "plus")]
    async fn client(&self) -> Result<bencher_client::BencherClient, BackendError> {
        if let Some(sign_in) = &self.sign_in {
            let access_token = sign_in.access_token().await?;
            return Ok(self.with_access_token(access_token));
        }
        Ok(self.client.clone())
    }

    /// The client to send with.
    #[cfg(not(feature = "plus"))]
    fn client(&self) -> std::future::Ready<Result<bencher_client::BencherClient, BackendError>> {
        std::future::ready(Ok(self.client.clone()))
    }

    #[cfg(feature = "plus")]
    fn with_access_token(
        &self,
        access_token: bencher_json::OAuthAccessToken,
    ) -> bencher_client::BencherClient {
        self.client
            .clone()
            .into_builder()
            .access_token(access_token)
            .build()
    }

    async fn error(
        &self,
        err: bencher_client::ClientError,
        mismatch: Option<VersionMismatch>,
    ) -> BackendError {
        if let bencher_client::ClientError::ErrorResponse(response) = &err
            && response.status.as_u16() == FORBIDDEN
            && response.message.starts_with(SESSION_ONLY)
        {
            let console = self.console_url().await.map(Box::new);
            return BackendError::SessionOnly { err, console };
        }
        if let Some(mismatch) = mismatch {
            BackendError::ClientMismatch {
                mismatch: Box::new(mismatch),
                err,
            }
        } else {
            err.into()
        }
    }

    /// The console's URL, for a hint, if it can be found at once.
    pub async fn console_url(&self) -> Option<url::Url> {
        if self.client.host == *BENCHER_API_URL {
            return Some(BENCHER_URL.clone());
        }
        let mut client = self.client.clone();
        client.attempts = 1;
        client.log = false;
        let json_console: JsonConsole = client
            .send_with(|client| async move { client.server_config_console_get().send().await })
            .await
            .ok()?;
        json_console.url.try_into().ok()
    }

    pub async fn check_version(&self) -> Result<Option<VersionMismatch>, BackendError> {
        let api_version = if let Some(api_version) = self.api_version.get() {
            api_version.clone()
        } else {
            let json_api_version: JsonApiVersion = self
                .client
                .clone()
                .into_builder()
                .log(false)
                .build()
                .send_with(|client| async move { client.server_version_get().send().await })
                .await
                .map_err(BackendError::ApiVersion)?;
            self.api_version
                .get_or_init(|| json_api_version.version)
                .clone()
        };
        let mismatch = VersionMismatch::check(&self.client.host, api_version);
        if let Some(mismatch) = &mismatch {
            cli_eprintln_quietable!(self.client.log, "Warning: {mismatch}",);
        }
        Ok(mismatch)
    }

    pub async fn get_console_url(&self) -> Result<url::Url, BackendError> {
        if self.client.host == *BENCHER_API_URL {
            return Ok(BENCHER_URL.clone());
        }

        let json_console: JsonConsole = self
            .send_with(|client| async move { client.server_config_console_get().send().await })
            .await?;
        json_console
            .url
            .try_into()
            .map_err(BackendError::BadConsoleUrl)
    }
}

#[derive(Debug)]
pub struct VersionMismatch {
    pub host: url::Url,
    pub api_version: String,
    pub cli_version: String,
}

impl fmt::Display for VersionMismatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "The Bencher API server version is {}, but this CLI version is {}.\n{}",
            self.api_version,
            self.cli_version,
            if self.host == *BENCHER_API_URL {
                "You should use the latest version of the Bencher CLI when using Bencher Cloud."
            } else {
                "You should use the same version of the Bencher CLI as your Bencher Self-Hosted server."
            }
        )
    }
}

impl VersionMismatch {
    pub fn check(host: &url::Url, api_version: String) -> Option<Self> {
        (api_version != CLI_VERSION).then(|| Self {
            host: host.clone(),
            api_version,
            cli_version: CLI_VERSION.into(),
        })
    }
}

/// The sign-in stored for the client's host. A command that calls the API goes on without one,
/// as it did before the CLI could sign in, when the store cannot be read.
#[cfg(feature = "plus")]
fn stored_sign_in(client: &bencher_client::BencherClient) -> Option<HostSignIn> {
    match OAuth::new(client)
        .map_err(AuthError::from)
        .and_then(HostSignIn::load)
    {
        Ok(sign_in) => sign_in,
        Err(err) => {
            cli_eprintln!("Warning: {err}. Going on without the stored sign-in.");
            None
        },
    }
}

#[cfg(feature = "plus")]
fn is_unauthorized(err: &bencher_client::ClientError) -> bool {
    matches!(err, bencher_client::ClientError::ErrorResponse(response) if response.status.as_u16() == UNAUTHORIZED)
}
