use std::env;

use bencher_json::{
    BENCHER_API_URL, BencherKey, ErrorCode, Jwt,
    project::report::{ReportWarningAction, ReportWarningResource},
};
#[cfg(feature = "plus")]
use bencher_json::{CiToken, OAuthAccessToken};
use futures_util::TryStreamExt as _;
use progenitor_client::{ClientHooks, ClientInfo as _, OperationInfo};
use reqwest::{ClientBuilder, StatusCode};
use serde::{Serialize, de::DeserializeOwned};
use tokio::time::{Duration, sleep};

use crate::codegen;

use crate::SSL_CLIENT_CERT;

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(15);
const DEFAULT_ATTEMPTS: usize = 35;
const DEFAULT_RETRY_AFTER: u64 = 1;
const DEFAULT_MAX_RETRY_AFTER: u64 = 30;

#[expect(
    clippy::struct_excessive_bools,
    reason = "client config flags are independent options"
)]
/// A client for the Bencher API
#[derive(Debug, Clone)]
pub struct BencherClient {
    pub host: url::Url,
    pub token: Option<Jwt>,
    pub key: Option<BencherKey>,
    /// The Bencher CLI's OAuth access token, from its stored sign-in.
    #[cfg(feature = "plus")]
    pub access_token: Option<OAuthAccessToken>,
    /// The token that a job in CI got for its project.
    #[cfg(feature = "plus")]
    pub ci_token: Option<CiToken>,
    pub insecure_host: bool,
    pub native_tls: bool,
    pub timeout: Duration,
    pub attempts: usize,
    pub retry_after: u64,
    pub max_retry_after: u64,
    pub strict: bool,
    pub log: bool,
    /// Whether to print the failed attempts when `log` is off
    pub log_attempts: bool,
}

#[derive(thiserror::Error, Debug)]
pub enum ClientError {
    #[error("Failed to build. Missing `host` field.")]
    NoHost,

    #[error("Failed to parse Authorization header: {0}")]
    HeaderValue(reqwest::header::InvalidHeaderValue),
    #[error("Failed to build API client: {0}")]
    BuildClient(reqwest::Error),

    #[error("Failed to deserialize response JSON: {0}")]
    DeserializeResponse(Box<dyn std::error::Error + Send + Sync>),
    #[error("Failed to serialize response JSON: {0}")]
    SerializeResponse(serde_json::Error),

    #[error("Invalid request. The request did not conform to API requirements: {0}")]
    InvalidRequest(String),
    #[error("Error processing request:\n{0}")]
    ErrorResponse(Box<ErrorResponse>),
    #[error("Error upgrading request: {0}")]
    InvalidUpgrade(reqwest::Error),
    #[error("Invalid response body bytes: {0}")]
    ResponseBodyError(reqwest::Error),
    #[error("Invalid response payload ({len}): {1}", len = _0.len())]
    InvalidResponsePayloadStrict(bytes::Bytes, serde_json::Error),
    #[error("Invalid response payload: {0}")]
    InvalidResponsePayload(serde_json::Error),
    #[error("Request succeeded with an unexpected response: {0:?}")]
    UnexpectedResponseOkStrict(Box<reqwest::Response>),
    #[error("Request succeeded with an unexpected response body: {0}")]
    UnexpectedResponseOk(reqwest::Error),
    #[error("Request failed with an unexpected response: {0:?}")]
    UnexpectedResponseErr(Box<reqwest::Response>),
    #[error("Custom error: {0}")]
    Custom(String),

    #[error("Failed to send (attempts: {0})")]
    SendTimeout(usize),
    #[error(
        "Failed to send (attempts: {attempts}). The last answer, {status}, was not a Bencher API error."
    )]
    ProxyResponse { attempts: usize, status: StatusCode },
    #[error("Request failed. The answer, {0}, was not a Bencher API error.")]
    ProxyRefusal(StatusCode),
}

impl BencherClient {
    /// Create a new `BencherClientBuilder`
    pub fn builder() -> BencherClientBuilder {
        BencherClientBuilder::default()
    }

    /// Turn the `BencherClient` into a `BencherClientBuilder`
    pub fn into_builder(self) -> BencherClientBuilder {
        BencherClientBuilder {
            host: Some(self.host),
            token: self.token,
            key: self.key,
            #[cfg(feature = "plus")]
            access_token: self.access_token,
            #[cfg(feature = "plus")]
            ci_token: self.ci_token,
            insecure_host: Some(self.insecure_host),
            native_tls: Some(self.native_tls),
            timeout: Some(self.timeout),
            attempts: Some(self.attempts),
            retry_after: Some(self.retry_after),
            max_retry_after: Some(self.max_retry_after),
            strict: Some(self.strict),
            log: Some(self.log),
            log_attempts: Some(self.log_attempts),
        }
    }

    /// Send a request to the Bencher API
    ///
    /// Returns a generic JSON value as the response.
    /// To get a typed response, use `send_with` instead.
    ///
    /// # Parameters
    ///
    /// - `sender`: A function that takes a `codegen::Client` and returns a `Future` that resolves
    ///   to a `Result` containing a `serde_json::Value` or an `Error`
    ///
    /// # Returns
    ///
    /// A `Result` containing the response JSON value or an `Error`
    pub async fn send<F, R, T, E>(&self, sender: F) -> Result<serde_json::Value, ClientError>
    where
        F: Fn(codegen::Client) -> R,
        R: Future<
            Output = Result<
                progenitor_client::ResponseValue<T>,
                codegen::Error<codegen::types::Error>,
            >,
        >,
        T: Serialize + DeserializeOwned,
        E: std::error::Error + Send + Sync + 'static,
        crate::JsonValue: TryFrom<T, Error = E>,
    {
        self.send_with(sender)
            .await
            .map(|json: crate::JsonValue| json.into())
    }

    /// Send a request to the Bencher API
    ///
    /// # Parameters
    ///
    /// - `sender`: A function that takes a `codegen::Client` and returns a `Future` that resolves
    ///   to a `Result` containing a `ResponseValue` or an `Error`
    ///
    /// # Returns
    ///
    /// A `Result` containing the response JSON or an `Error`
    pub async fn send_with<F, R, T, Json, E>(&self, sender: F) -> Result<Json, ClientError>
    where
        F: Fn(codegen::Client) -> R,
        R: Future<
            Output = Result<
                progenitor_client::ResponseValue<T>,
                codegen::Error<codegen::types::Error>,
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

    /// As [`Self::send_with`], with the count of the report warnings in the response that this
    /// build cannot read, which it sets aside, so a server with a new warning breaks no client.
    pub async fn send_with_unread<F, R, T, Json, E>(
        &self,
        sender: F,
    ) -> Result<(Json, u32), ClientError>
    where
        F: Fn(codegen::Client) -> R,
        R: Future<
            Output = Result<
                progenitor_client::ResponseValue<T>,
                codegen::Error<codegen::types::Error>,
            >,
        >,
        T: Serialize + DeserializeOwned,
        Json: DeserializeOwned + Serialize + TryFrom<T, Error = E>,
        E: std::error::Error + Send + Sync + 'static,
    {
        match self.send_attempts(sender).await? {
            Ok(response) => {
                let json_response = Json::try_from(response)
                    .map_err(Into::into)
                    .map_err(ClientError::DeserializeResponse)?;
                self.log_json(&json_response)?;
                Ok((json_response, 0))
            },
            Err(codegen::Error::InvalidResponsePayload(bytes, e)) => {
                self.invalid_payload::<T, Json, E>(bytes, e)
            },
            Err(codegen::Error::UnexpectedResponse(response)) => {
                if response.status().is_success() {
                    if self.strict {
                        Err(ClientError::UnexpectedResponseOkStrict(Box::new(response)))
                    } else {
                        match response.json().await {
                            Ok(json_response) => {
                                self.log_json(&json_response)?;
                                Ok((json_response, 0))
                            },
                            Err(e) => Err(ClientError::UnexpectedResponseOk(e)),
                        }
                    }
                } else {
                    Err(ClientError::UnexpectedResponseErr(Box::new(response)))
                }
            },
            Err(err) => Err(self.final_error(err)),
        }
    }

    /// Send a request whose response is a file, and return its bytes as they arrive
    ///
    /// The attempts end with the response's head: a body that fails part way is not sent for again.
    ///
    /// # Parameters
    ///
    /// - `sender`: A function that takes a `codegen::Client` and returns a `Future` that resolves
    ///   to a `Result` containing a stream of bytes or an `Error`
    ///
    /// # Returns
    ///
    /// A `Result` containing the stream or an `Error`, with the API's message
    pub async fn send_stream<F, R>(&self, sender: F) -> Result<codegen::ByteStream, ClientError>
    where
        F: Fn(codegen::Client) -> R,
        R: Future<
            Output = Result<
                progenitor_client::ResponseValue<codegen::ByteStream>,
                codegen::Error<codegen::ByteStream>,
            >,
        >,
    {
        let sender = &sender;
        self.send_attempts(|client| async move {
            match sender(client).await {
                Ok(response) => Ok(response),
                Err(err) => Err(read_error(err).await),
            }
        })
        .await?
        .map_err(|err| self.final_error(err))
    }

    /// Sends until a response, or an error that another attempt would not change.
    async fn send_attempts<F, R, T>(
        &self,
        sender: F,
    ) -> Result<Result<T, codegen::Error<codegen::types::Error>>, ClientError>
    where
        F: Fn(codegen::Client) -> R,
        R: Future<
            Output = Result<
                progenitor_client::ResponseValue<T>,
                codegen::Error<codegen::types::Error>,
            >,
        >,
    {
        let reqwest_client = self
            .client_builder()?
            .build()
            .map_err(ClientError::BuildClient)?;
        let client = codegen::Client::new_with_client(self.host.as_ref(), reqwest_client);

        let attempts = self.attempts;
        let max_attempts = attempts.saturating_sub(1);
        let mut retry_after = self.retry_after.min(self.max_retry_after);
        let log_attempts = self.log || self.log_attempts;
        // The answer to the last attempt, when there was one, which is returned once the attempts
        // run out, so the server's code and error ID, or the proxy's status, reach the caller.
        let mut last_error = None;

        #[expect(
            clippy::print_stderr,
            reason = "CLI retry loop reports errors to stderr"
        )]
        for attempt in 0..attempts {
            let err = match sender(client.clone()).await {
                Ok(response_value) => return Ok(Ok(response_value.into_inner())),
                Err(codegen::Error::CommunicationError(e)) => {
                    last_error = if let Some(status) = e.status() {
                        if !is_gateway_error(status) {
                            return Err(ClientError::ProxyRefusal(status));
                        }
                        Some(ClientError::ProxyResponse {
                            attempts: attempt + 1,
                            status,
                        })
                    } else {
                        None
                    };
                    e.to_string()
                },
                Err(codegen::Error::ErrorResponse(e)) if is_sent_again(&e) => {
                    let response = ErrorResponse::from_response(e);
                    let err = format!("{}: {}", response.status, response.message);
                    last_error = Some(ClientError::ErrorResponse(Box::new(response)));
                    err
                },
                Err(err) => return Ok(Err(err)),
            };

            if log_attempts {
                eprintln!("\nSend attempt #{}/{attempts}: {err}", attempt + 1);
            }
            if attempt != max_attempts {
                if log_attempts {
                    eprintln!("Will retry after {retry_after} second(s).");
                }
                sleep(Duration::from_secs(retry_after)).await;
                retry_after = retry_after.saturating_mul(2).min(self.max_retry_after);
            }
        }

        Err(last_error.unwrap_or(ClientError::SendTimeout(attempts)))
    }

    fn final_error(&self, err: codegen::Error<codegen::types::Error>) -> ClientError {
        match err {
            codegen::Error::InvalidRequest(e) => ClientError::InvalidRequest(e),
            codegen::Error::CommunicationError(e) | codegen::Error::ResponseBodyError(e) => {
                ClientError::ResponseBodyError(e)
            },
            codegen::Error::ErrorResponse(e) => {
                ClientError::ErrorResponse(Box::new(ErrorResponse::from_response(e)))
            },
            codegen::Error::InvalidUpgrade(e) => ClientError::InvalidUpgrade(e),
            codegen::Error::InvalidResponsePayload(bytes, e) => self.unreadable_payload(bytes, e),
            codegen::Error::UnexpectedResponse(response) => {
                ClientError::UnexpectedResponseErr(Box::new(response))
            },
            codegen::Error::Custom(e) => ClientError::Custom(e),
        }
    }

    /// A response the generated client could not decode: strict mode refuses it and the default
    /// reads it as `Json`, unless setting aside the warnings this build cannot read decodes it.
    fn invalid_payload<T, Json, E>(
        &self,
        bytes: bytes::Bytes,
        mut err: serde_json::Error,
    ) -> Result<(Json, u32), ClientError>
    where
        T: DeserializeOwned,
        Json: DeserializeOwned + Serialize + TryFrom<T, Error = E>,
        E: std::error::Error + Send + Sync + 'static,
    {
        if !self.strict {
            match serde_json::from_slice(&bytes) {
                Ok(json_response) => {
                    self.log_json(&json_response)?;
                    return Ok((json_response, 0));
                },
                Err(e) => err = e,
            }
        }
        if let Some((value, unread_warnings)) = set_aside_unread_warnings(&bytes) {
            let json_response = if self.strict {
                serde_json::from_value::<T>(value).ok().map(Json::try_from)
            } else {
                serde_json::from_value::<Json>(value).ok().map(Ok)
            };
            if let Some(json_response) = json_response {
                let json_response = json_response
                    .map_err(Into::into)
                    .map_err(ClientError::DeserializeResponse)?;
                self.log_json(&json_response)?;
                return Ok((json_response, unread_warnings));
            }
        }
        Err(self.unreadable_payload(bytes, err))
    }

    fn unreadable_payload(&self, bytes: bytes::Bytes, err: serde_json::Error) -> ClientError {
        if self.strict {
            ClientError::InvalidResponsePayloadStrict(bytes, err)
        } else {
            ClientError::InvalidResponsePayload(err)
        }
    }

    /// A builder for an HTTP client to the host with this client's TLS settings and timeout, and
    /// no credential.
    pub fn http_client_builder(&self) -> ClientBuilder {
        self.client_builder_tls(ClientBuilder::new().connect_timeout(self.timeout))
    }

    fn client_builder(&self) -> Result<ClientBuilder, ClientError> {
        let mut client_builder = ClientBuilder::new().connect_timeout(self.timeout);

        let bearer_value = self
            .key
            .as_ref()
            .map(AsRef::as_ref)
            .or(self.token.as_ref().map(AsRef::as_ref));
        #[cfg(feature = "plus")]
        let bearer_value = bearer_value
            .or(self.access_token.as_ref().map(AsRef::as_ref))
            .or(self.ci_token.as_ref().map(AsRef::as_ref));
        if let Some(value) = bearer_value {
            let mut headers = reqwest::header::HeaderMap::new();
            let bearer_token =
                reqwest::header::HeaderValue::from_str(&bencher_json::bearer_header(value))
                    .map_err(ClientError::HeaderValue)?;
            headers.insert(bencher_json::AUTHORIZATION, bearer_token);
            client_builder = client_builder.default_headers(headers);
        }

        let client_builder = self.client_builder_tls(client_builder);

        Ok(client_builder)
    }

    // https://github.com/astral-sh/uv/blob/591f38c25e577d29bb4fd0dde7cdb614f3129bfc/crates/uv-client/src/base_client.rs#L264
    fn client_builder_tls(&self, mut client_builder: ClientBuilder) -> ClientBuilder {
        if self.insecure_host {
            client_builder = client_builder.danger_accept_invalid_certs(true);
        }

        // Configure mTLS.
        if let Some(ssl_client_cert) = env::var_os(SSL_CLIENT_CERT) {
            match crate::tls::read_identity(&ssl_client_cert) {
                Ok(identity) => client_builder = client_builder.identity(identity),
                Err(err) => {
                    self.log_warning(&format!("Ignoring invalid `SSL_CLIENT_CERT`: {err}"));
                },
            }
        }

        client_builder
    }

    fn log_json<T>(&self, response: &T) -> Result<(), ClientError>
    where
        T: Serialize,
    {
        let json =
            serde_json::to_string_pretty(&response).map_err(ClientError::SerializeResponse)?;
        #[expect(
            clippy::print_stdout,
            reason = "CLI logging outputs directly to stdout"
        )]
        if self.log {
            println!("{json}");
        }
        Ok(())
    }

    fn log_warning(&self, warning: &str) {
        #[expect(
            clippy::print_stderr,
            reason = "stdout is for the response, which may be a file"
        )]
        if self.log {
            eprintln!("{warning}");
        }
    }
}

impl ClientHooks for codegen::Client {
    /// Sends the request, and turns an error that is not the API's into one with its status, which
    /// the generated client drops when it cannot read the body.
    async fn exec(
        &self,
        request: reqwest::Request,
        _info: &OperationInfo,
    ) -> reqwest::Result<reqwest::Response> {
        api_answer(self.client().execute(request).await?).await
    }
}

/// The response, or an error with its status if it is an error that is not the API's.
pub async fn api_answer(response: reqwest::Response) -> reqwest::Result<reqwest::Response> {
    let Err(proxy_error) = response.error_for_status_ref() else {
        return Ok(response);
    };
    let status = response.status();
    let headers = response.headers().clone();
    let body = response.bytes().await.unwrap_or_default();
    if serde_json::from_slice::<codegen::types::Error>(&body).is_err() {
        return Err(proxy_error);
    }
    let mut api_error = http::Response::new(body);
    *api_error.status_mut() = status;
    *api_error.headers_mut() = headers;
    Ok(api_error.into())
}

#[derive(Debug)]
pub struct ErrorResponse {
    pub status: StatusCode,
    pub headers: reqwest::header::HeaderMap,
    pub request_id: String,
    pub error_code: Option<String>,
    pub message: String,
}

impl ErrorResponse {
    fn from_response(response: progenitor_client::ResponseValue<codegen::types::Error>) -> Self {
        let status = response.status();
        let headers = response.headers().clone();
        let http_error = response.into_inner();
        Self {
            status,
            headers,
            request_id: printable(&http_error.request_id),
            error_code: http_error.error_code,
            message: printable(&http_error.message),
        }
    }
}

/// The text of a server with nothing in it that a terminal acts on but its lines and its tabs.
pub fn printable(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
        .collect()
}

/// The response, without its error code, which the caller prints where it ends its error.
impl std::fmt::Display for ErrorResponse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        writeln!(f, "Status: {}", self.status)?;
        #[expect(clippy::use_debug, reason = "HeaderMap has no Display impl")]
        writeln!(f, "Headers: {:?}", self.headers)?;
        writeln!(f, "Request ID: {}", self.request_id)?;
        writeln!(f, "Message: {}", self.message)?;
        Ok(())
    }
}

/// A builder for `BencherClient`
#[derive(Debug, Clone, Default)]
pub struct BencherClientBuilder {
    host: Option<url::Url>,
    token: Option<Jwt>,
    key: Option<BencherKey>,
    #[cfg(feature = "plus")]
    access_token: Option<OAuthAccessToken>,
    #[cfg(feature = "plus")]
    ci_token: Option<CiToken>,
    insecure_host: Option<bool>,
    native_tls: Option<bool>,
    timeout: Option<Duration>,
    attempts: Option<usize>,
    retry_after: Option<u64>,
    max_retry_after: Option<u64>,
    strict: Option<bool>,
    log: Option<bool>,
    log_attempts: Option<bool>,
}

impl BencherClientBuilder {
    #[must_use]
    /// New `BencherClientBuilder`
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    /// Set the host URL
    pub fn host(mut self, host: url::Url) -> Self {
        self.host = Some(host);
        self
    }

    #[must_use]
    /// Set the JWT token
    pub fn token(mut self, token: Jwt) -> Self {
        self.token = Some(token);
        self
    }

    #[must_use]
    /// Set a Bencher API key credential. Accepts either a project-scoped key
    /// (`bencher_run_*`) or a user-scoped key (`bencher_user_*`).
    pub fn key(mut self, key: BencherKey) -> Self {
        self.key = Some(key);
        self
    }

    #[cfg(feature = "plus")]
    #[must_use]
    /// Set the Bencher CLI's OAuth access token credential.
    pub fn access_token(mut self, access_token: OAuthAccessToken) -> Self {
        self.access_token = Some(access_token);
        self
    }

    #[cfg(feature = "plus")]
    #[must_use]
    /// Set the token that a job in CI got for its project.
    pub fn ci_token(mut self, ci_token: CiToken) -> Self {
        self.ci_token = Some(ci_token);
        self
    }

    #[must_use]
    /// Set allow insecure host
    pub fn insecure_host(mut self, insecure_host: bool) -> Self {
        self.insecure_host = Some(insecure_host);
        self
    }

    #[must_use]
    /// Set the JWT token
    pub fn native_tls(mut self, native_tls: bool) -> Self {
        self.native_tls = Some(native_tls);
        self
    }

    #[must_use]
    /// Set the timeout for the request
    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = Some(timeout);
        self
    }

    #[must_use]
    /// Set the number of attempts to make before giving up
    pub fn attempts(mut self, attempts: usize) -> Self {
        self.attempts = Some(attempts);
        self
    }

    #[must_use]
    /// Set the number of initial seconds to wait between attempts (exponential backoff)
    pub fn retry_after(mut self, retry_after: u64) -> Self {
        self.retry_after = Some(retry_after);
        self
    }

    #[must_use]
    /// Set the maximum seconds to wait between attempts (caps exponential backoff)
    pub fn max_retry_after(mut self, max_retry_after: u64) -> Self {
        self.max_retry_after = Some(max_retry_after);
        self
    }

    #[must_use]
    /// Do not retry parsing the response JSON if it fails to deserialize the original client type
    pub fn strict(mut self, strict: bool) -> Self {
        self.strict = Some(strict);
        self
    }

    #[must_use]
    /// Set whether to log the response JSON to stdout
    pub fn log(mut self, log: bool) -> Self {
        self.log = Some(log);
        self
    }

    #[must_use]
    /// Set whether to log each failed attempt to stderr when the response is not logged
    pub fn log_attempts(mut self, log_attempts: bool) -> Self {
        self.log_attempts = Some(log_attempts);
        self
    }

    /// Build the `BencherClient`
    ///
    /// Default values:
    /// - `host`: `https://api.bencher.dev`
    /// - `attempts`: `35`
    /// - `retry_after`: `1`
    /// - `max_retry_after`: `30`
    pub fn build(self) -> BencherClient {
        let Self {
            host,
            token,
            key,
            #[cfg(feature = "plus")]
            access_token,
            #[cfg(feature = "plus")]
            ci_token,
            insecure_host,
            native_tls,
            timeout,
            attempts,
            retry_after,
            max_retry_after,
            strict,
            log,
            log_attempts,
        } = self;
        BencherClient {
            host: host.unwrap_or_else(|| BENCHER_API_URL.clone()),
            token,
            key,
            #[cfg(feature = "plus")]
            access_token,
            #[cfg(feature = "plus")]
            ci_token,
            insecure_host: insecure_host.unwrap_or_default(),
            native_tls: native_tls.unwrap_or_default(),
            timeout: timeout.unwrap_or(DEFAULT_TIMEOUT),
            attempts: attempts.unwrap_or(DEFAULT_ATTEMPTS),
            retry_after: retry_after.unwrap_or(DEFAULT_RETRY_AFTER),
            max_retry_after: max_retry_after.unwrap_or(DEFAULT_MAX_RETRY_AFTER),
            strict: strict.unwrap_or_default(),
            log: log.unwrap_or_default(),
            log_attempts: log_attempts.unwrap_or_default(),
        }
    }
}

/// Whether another attempt can succeed: the server failed, or the request's body did not arrive at
/// its pace.
fn is_sent_again(error: &progenitor_client::ResponseValue<codegen::types::Error>) -> bool {
    let code = error.error_code.as_deref().and_then(ErrorCode::from_code);
    error.status().is_server_error() || code == Some(ErrorCode::UploadStalled)
}

/// Whether a proxy answers with the status for a server that it got no answer from.
pub fn is_gateway_error(status: StatusCode) -> bool {
    matches!(
        status,
        StatusCode::BAD_GATEWAY | StatusCode::SERVICE_UNAVAILABLE | StatusCode::GATEWAY_TIMEOUT
    )
}

/// The error of a route that answers with a stream of bytes, whose error the generated client
/// leaves unread, with the error read as every other route's is.
async fn read_error(
    err: codegen::Error<codegen::ByteStream>,
) -> codegen::Error<codegen::types::Error> {
    match err {
        codegen::Error::ErrorResponse(response) => {
            let status = response.status();
            let headers = response.headers().clone();
            let body: Result<Vec<bytes::Bytes>, _> =
                response.into_inner_stream().try_collect().await;
            match body {
                Ok(chunks) => {
                    let bytes = bytes::Bytes::from(chunks.concat());
                    match serde_json::from_slice(&bytes) {
                        Ok(error) => codegen::Error::ErrorResponse(
                            progenitor_client::ResponseValue::new(error, status, headers),
                        ),
                        Err(e) => codegen::Error::InvalidResponsePayload(bytes, e),
                    }
                },
                Err(e) => codegen::Error::ResponseBodyError(e),
            }
        },
        codegen::Error::InvalidRequest(e) => codegen::Error::InvalidRequest(e),
        codegen::Error::CommunicationError(e) => codegen::Error::CommunicationError(e),
        codegen::Error::InvalidUpgrade(e) => codegen::Error::InvalidUpgrade(e),
        codegen::Error::ResponseBodyError(e) => codegen::Error::ResponseBodyError(e),
        codegen::Error::InvalidResponsePayload(bytes, e) => {
            codegen::Error::InvalidResponsePayload(bytes, e)
        },
        codegen::Error::UnexpectedResponse(response) => {
            codegen::Error::UnexpectedResponse(response)
        },
        codegen::Error::Custom(e) => codegen::Error::Custom(e),
    }
}

/// The response with the report warnings whose resource or action this build does not know
/// removed, and the sum of their counts, when it holds any.
fn set_aside_unread_warnings(bytes: &[u8]) -> Option<(serde_json::Value, u32)> {
    let mut json = serde_json::from_slice::<serde_json::Value>(bytes).ok()?;
    let warnings = json
        .get_mut("warnings")
        .and_then(serde_json::Value::as_array_mut)?;
    let mut unread_warnings = 0u32;
    warnings.retain(|warning| {
        let Some(count) = unread_count(warning) else {
            return true;
        };
        unread_warnings = unread_warnings.saturating_add(count);
        false
    });
    (unread_warnings > 0).then_some((json, unread_warnings))
}

/// The count of a well formed warning whose resource or action this build does not know.
fn unread_count(warning: &serde_json::Value) -> Option<u32> {
    let resource = warning.get("resource")?.as_str()?;
    let action = warning.get("action")?.as_str()?;
    let count = u32::try_from(warning.get("count")?.as_u64()?).ok()?;
    let known = serde_json::from_value::<ReportWarningResource>(resource.into()).is_ok()
        && serde_json::from_value::<ReportWarningAction>(action.into()).is_ok();
    (!known).then_some(count)
}

#[cfg(test)]
mod tests {
    use super::set_aside_unread_warnings;

    // Kills a warning this build knows that is set aside, an unknown resource or action that is
    // kept, a total of the entries rather than what they count, a malformed entry set aside
    // rather than left to fail the decode, and a decode error swallowed with nothing set aside.
    #[test]
    fn sets_aside_only_well_formed_warnings_it_cannot_read() {
        let report = serde_json::json!({
            "warnings": [
                { "resource": "threshold", "action": "skip", "count": 2 },
                { "resource": "teleport", "action": "skip", "count": 3 },
                { "resource": "benchmark", "action": "vanish", "count": 4 },
                { "resource": "teleport", "action": "skip", "count": "many" },
                { "resource": "teleport", "action": "skip" },
            ]
        });
        let set_aside = set_aside_unread_warnings(report.to_string().as_bytes());
        assert_eq!(
            set_aside,
            Some((
                serde_json::json!({
                    "warnings": [
                        { "resource": "threshold", "action": "skip", "count": 2 },
                        { "resource": "teleport", "action": "skip", "count": "many" },
                        { "resource": "teleport", "action": "skip" },
                    ]
                }),
                7
            ))
        );

        let known = serde_json::json!({
            "warnings": [{ "resource": "threshold", "action": "skip", "count": 2 }]
        });
        assert_eq!(
            set_aside_unread_warnings(known.to_string().as_bytes()),
            None,
            "nothing to set aside, so the decode error stands"
        );
    }
}

#[cfg(test)]
mod test_send {
    use std::net::Ipv4Addr;

    use bencher_json::{JsonApiVersion, ProjectResourceId, ProjectUuid, ReportUuid};
    use futures_util::TryStreamExt as _;
    use tokio::{
        io::{AsyncReadExt as _, AsyncWriteExt as _},
        net::{TcpListener, TcpSocket},
    };

    use super::{BencherClient, ClientError, codegen};

    /// A server that gives each request the next of the `answers`, at the URL it returns.
    async fn server(answers: Vec<(&'static str, &'static str)>) -> url::Url {
        let answers = answers
            .into_iter()
            .map(|(status, body)| answer(status, body, body.len()));
        raw_server(answers.collect()).await
    }

    /// An answer that declares a body of `length` bytes.
    fn answer(status: &str, body: &str, length: usize) -> String {
        format!(
            "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {length}\r\nconnection: close\r\n\r\n{body}"
        )
    }

    async fn raw_server(answers: Vec<String>) -> url::Url {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            for answer in answers {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut request = [0; 4096];
                let _read = stream.read(&mut request).await;
                let _written = stream.write_all(answer.as_bytes()).await;
            }
        });
        format!("http://{addr}").parse().unwrap()
    }

    fn client(host: url::Url) -> BencherClient {
        BencherClient::builder()
            .host(host)
            .attempts(1)
            .log(false)
            .build()
    }

    // Kills a client that turns the server's last 5xx into a send timeout, which drops the
    // API's code and the error ID in its message, and one that loses the status or the headers of
    // an error whose body it reads to tell the API's from a proxy's.
    #[tokio::test]
    async fn api_errors_keep_the_last_response() {
        for status in [
            "404 Not Found",
            "500 Internal Server Error",
            "503 Service Unavailable",
        ] {
            let host = server(vec![(
                status,
                r#"{"request_id":"request","error_code":"internal_error","message":"Internal Server Error\nError ID: 1234"}"#,
            )])
            .await;
            let err = client(host)
                .send(|client| async move { client.server_version_get().send().await })
                .await
                .unwrap_err();
            let ClientError::ErrorResponse(response) = err else {
                panic!("{err}");
            };
            assert_eq!(response.status.to_string(), status);
            assert!(response.headers.contains_key("content-type"), "{response}");
            assert_eq!(response.error_code.as_deref(), Some("internal_error"));
            assert!(
                response.to_string().contains("Error ID: 1234"),
                "{response}"
            );
        }
    }

    // Kills a client that gives up on a server that is busy or on a body that stalled, and one that
    // sends again what another attempt does not change.
    #[tokio::test]
    async fn requests_are_sent_again_when_the_server_may_take_them_later() {
        for (status, error, is_sent_again) in [
            (
                "503 Service Unavailable",
                r#"{"request_id":"request","error_code":"server_busy","message":"Busy"}"#,
                true,
            ),
            (
                "408 Request Timeout",
                r#"{"request_id":"request","error_code":"upload_stalled","message":"Stalled"}"#,
                true,
            ),
            (
                "408 Request Timeout",
                r#"{"request_id":"request","message":"Late"}"#,
                false,
            ),
            (
                "429 Too Many Requests",
                r#"{"request_id":"request","error_code":"rate_limited","message":"Often"}"#,
                false,
            ),
        ] {
            let host = server(vec![(status, error), ("200 OK", r#"{"version":"1.2.3"}"#)]).await;
            let sent = client(host)
                .into_builder()
                .attempts(2)
                .retry_after(0)
                .build()
                .send(|client| async move { client.server_version_get().send().await })
                .await;
            assert_eq!(sent.is_ok(), is_sent_again, "{error}: {sent:?}");
        }
    }

    const FORBIDDEN: &str = r#"{"message":"Forbidden"}"#;
    /// The errors of a proxy, and whether each stands for an API that did not answer.
    const PROXY_ERRORS: [(&str, &str, bool); 13] = [
        ("503 Service Unavailable", "", true),
        ("502 Bad Gateway", "<html>502 Bad Gateway</html>", true),
        (
            "504 Gateway Timeout",
            r#"{"message":"Endpoint request timed out"}"#,
            true,
        ),
        ("401 Unauthorized", FORBIDDEN, false),
        ("403 Forbidden", FORBIDDEN, false),
        ("404 Not Found", FORBIDDEN, false),
        ("404 Not Found", "<html>404 Not Found</html>", false),
        ("408 Request Timeout", "", false),
        ("429 Too Many Requests", FORBIDDEN, false),
        ("500 Internal Server Error", FORBIDDEN, false),
        ("500 Internal Server Error", "", false),
        ("501 Not Implemented", "", false),
        ("521 <unknown status code>", "error code: 521", false),
    ];

    // Kills a client that gives up when a proxy answers for an API that is away, one that sends
    // again for any other error of a proxy, and one that takes such an error for the answer.
    #[tokio::test]
    async fn requests_are_sent_again_when_a_proxy_answers_for_the_api() {
        let version = serde_json::json!({"version": "1.2.3"});
        for (status, body, is_sent_again) in PROXY_ERRORS {
            for (request, sent) in send_each(status, body, &version).await {
                let expected = if is_sent_again {
                    Ok(version.clone())
                } else {
                    Err(format!(
                        "Request failed. The answer, {status}, was not a Bencher API error."
                    ))
                };
                assert_eq!(
                    sent.map_err(|err| err.to_string()),
                    expected,
                    "{request}: {status}: {body}"
                );
            }
        }
    }

    /// What each way to send gets from a server that answers with the error, and then with `json`.
    async fn send_each(
        status: &'static str,
        body: &'static str,
        json: &serde_json::Value,
    ) -> [(&'static str, Result<serde_json::Value, ClientError>); 4] {
        let connect = async || {
            let ok = json.to_string();
            let host = raw_server(vec![
                answer(status, body, body.len()),
                answer("200 OK", &ok, ok.len()),
            ])
            .await;
            client(host)
                .into_builder()
                .attempts(2)
                .retry_after(0)
                .build()
        };
        let run: codegen::types::JsonNewRun = serde_json::from_value(serde_json::json!({
            "branch": "main",
            "testbed": "localhost",
            "start_time": "2024-01-01T00:00:00Z",
            "end_time": "2024-01-01T00:01:00Z",
            "results": [],
        }))
        .unwrap();

        let untyped = connect()
            .await
            .send(|client| async move { client.server_version_get().send().await })
            .await;
        let typed = connect()
            .await
            .send_with(|client| async move { client.server_version_get().send().await })
            .await
            .map(|version: JsonApiVersion| serde_json::json!(version));
        let new_run = connect()
            .await
            .send(|client| {
                let run = run.clone();
                async move { client.run_post().body(run).send().await }
            })
            .await;
        let download = connect()
            .await
            .send_stream(|client| async move {
                client
                    .proj_artifact_get()
                    .project(ProjectResourceId::Uuid(ProjectUuid::new()))
                    .report(ReportUuid::new())
                    .artifact(codegen::types::ArtifactUuid(uuid::Uuid::new_v4()))
                    .send()
                    .await
            })
            .await;
        let download = match download {
            Ok(stream) => {
                let chunks: Vec<_> = stream.into_inner().try_collect().await.unwrap();
                Ok(serde_json::from_slice(&chunks.concat()).unwrap())
            },
            Err(err) => Err(err),
        };
        [
            ("send", untyped),
            ("send_with", typed),
            ("run", new_run),
            ("send_stream", download),
        ]
    }

    // Kills a client that sends again for a page in place of the answer, or that takes it for one.
    #[tokio::test]
    async fn a_page_with_a_good_status_is_no_answer() {
        let host = server(vec![
            ("200 OK", "<html>Sign in</html>"),
            ("200 OK", r#"{"version":"1.2.3"}"#),
        ])
        .await;
        let err = client(host)
            .into_builder()
            .attempts(2)
            .retry_after(0)
            .build()
            .send(|client| async move { client.server_version_get().send().await })
            .await
            .unwrap_err();
        assert!(
            matches!(err, ClientError::InvalidResponsePayload(_)),
            "{err}"
        );
    }

    // Kills a client that gives up when the proxy's own body stops part way.
    #[tokio::test]
    async fn requests_are_sent_again_when_a_proxys_answer_is_cut() {
        let body = r#"{"version":"1.2.3"}"#;
        let host = raw_server(vec![
            answer("502 Bad Gateway", "<html>", 1024),
            answer("200 OK", body, body.len()),
        ])
        .await;
        client(host)
            .into_builder()
            .attempts(2)
            .retry_after(0)
            .build()
            .send(|client| async move { client.server_version_get().send().await })
            .await
            .unwrap();
    }

    // Kills a client that hides the last status, also of an answer whose body is cut, or that says
    // who sent an answer it could not read.
    #[tokio::test]
    async fn proxy_errors_are_named_when_the_attempts_run_out() {
        for (body, length) in [("", 0), (r#"{"request_id":"request","#, 1024)] {
            let host = raw_server(vec![
                answer("502 Bad Gateway", "<html>", 6),
                answer("503 Service Unavailable", body, length),
            ])
            .await;
            let err = client(host)
                .into_builder()
                .attempts(2)
                .retry_after(0)
                .build()
                .send(|client| async move { client.server_version_get().send().await })
                .await
                .unwrap_err();
            assert_eq!(
                err.to_string(),
                "Failed to send (attempts: 2). The last answer, 503 Service Unavailable, was not a Bencher API error."
            );
        }
    }

    // Kills a server that writes into the terminal of whoever prints its error, and an error that loses
    // its lines.
    #[tokio::test]
    async fn an_error_of_the_server_has_nothing_that_a_terminal_acts_on() {
        for status in ["400 Bad Request", "500 Internal Server Error"] {
            let host = server(vec![(
                status,
                r#"{"request_id":"re\u001b[2Jquest","message":"Refused:\n\tby \u001b[31mMallory\u0007\r\u009b2J\u007f."}"#,
            )])
            .await;
            let err = client(host)
                .send(|client| async move { client.server_version_get().send().await })
                .await
                .unwrap_err();
            let ClientError::ErrorResponse(response) = err else {
                panic!("{err}");
            };
            assert_eq!(response.message, "Refused:\n\tby [31mMallory2J.");
            assert_eq!(response.request_id, "re[2Jquest");
        }
    }

    // Kills a client that reports a server it never reached as anything but a send timeout.
    #[tokio::test]
    async fn unreachable_servers_time_out() {
        // The socket never listens, so it refuses the connection, and no other test gets its port.
        let socket = TcpSocket::new_v4().unwrap();
        socket.bind((Ipv4Addr::LOCALHOST, 0).into()).unwrap();
        let addr = socket.local_addr().unwrap();
        let err = client(format!("http://{addr}").parse().unwrap())
            .send(|client| async move { client.server_version_get().send().await })
            .await
            .unwrap_err();
        assert!(matches!(err, ClientError::SendTimeout(1)), "{err}");
    }
}
