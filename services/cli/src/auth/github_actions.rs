//! The sign-in of a GitHub Actions job with no stored secret: GitHub gives the job a token that
//! names its repository, and the server exchanges it for a CI token for one project. Nothing of it
//! is printed or written to disk.

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use bencher_client::{BencherClient, ClientError};
use bencher_json::{
    BENCHER_API_URL, BENCHER_URL, BencherResource, CiToken, CliErrorCode, ErrorCode,
    JsonCiTokenCreated, JsonConsole, Jwt, PROD_BENCHER_API_URL, PROD_BENCHER_URL,
    ProjectResourceId, Secret, ValidError, github_actions_audience, project::ci::JsonNewCiToken,
};
use reqwest::StatusCode;
use serde::Deserialize;
use tokio::{
    sync::{Mutex, OnceCell},
    time::{Duration, Instant, sleep},
};
use url::Url;

use super::answer::{AnswerStatus, answer, named, post};
use crate::{
    bencher::backend::NoAccess,
    cli_eprintln,
    code::{CliCode, client_code},
};

// https://docs.github.com/en/actions/reference/security/oidc
const GITHUB_ACTIONS: &str = "GITHUB_ACTIONS";
const REQUEST_URL: &str = "ACTIONS_ID_TOKEN_REQUEST_URL";
const REQUEST_TOKEN: &str = "ACTIONS_ID_TOKEN_REQUEST_TOKEN";
/// How long a token of GitHub's lives.
const GITHUB_TOKEN_LIFE: Duration = Duration::from_mins(5);
/// A token this close to its end is replaced before it is sent.
const EXPIRY_MARGIN: Duration = Duration::from_mins(1);

/// The exchange of a job's token from GitHub for a CI token, in use by a command.
#[derive(Debug)]
pub struct CiExchange {
    project: ProjectResourceId,
    no_access: NoAccess,
    /// Where the job asks GitHub for a token, and its credential there.
    request_url: String,
    request_token: Secret,
    /// The server's Bencher Console, read once.
    console_url: OnceCell<Url>,
    state: Mutex<State>,
    /// Whether the server has refused a CI token of the command.
    was_refused: AtomicBool,
}

#[derive(Debug)]
enum State {
    /// No request has needed a credential yet.
    New,
    Held(Held),
    /// The first exchange gave no token, and the command goes on with what it has.
    Without,
    /// As [`Self::Without`], on a server that has no exchange.
    NoExchange,
    /// The command stops, also when it passes over the request that met the error.
    Stopped(Arc<CiExchangeError>),
}

#[derive(Debug, Clone)]
struct Held {
    token: CiToken,
    ends: Instant,
}

#[derive(thiserror::Error, Debug)]
pub enum CiExchangeError {
    #[error("{}", no_github_token(.0))]
    GitHub(reqwest::Error),
    #[error(
        "The server at {host} names the Bencher Console of Bencher Cloud as its own, so the CLI sent it no token of this job. Set `console.url` in the server config to the server's own Bencher Console, or use an API key with `--key` or `BENCHER_API_KEY`."
    )]
    CloudConsole { host: Url },
    #[error("Failed to find the server's Bencher Console: {0}")]
    Console(ClientError),
    #[error("Invalid console URL: {0}")]
    ConsoleUrl(ValidError),
    #[error("Failed to get a CI token for project ({project}): {err}")]
    Exchange {
        project: ProjectResourceId,
        err: ClientError,
    },
    /// Nothing of the answer is shown, as it may hold a token.
    #[error("Failed to read the CI token for project ({project}) from the server's answer{}", named(*.status))]
    Answer {
        project: ProjectResourceId,
        status: Option<StatusCode>,
    },
}

/// What an exchange that gave no token means for a command that has none yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Verdict {
    /// The server has no exchange.
    NoExchange,
    /// The project needs no credential.
    NotNeeded,
    /// Nothing speaks against the job, so a stored sign-in stands in.
    SignIn,
    Stops,
}

/// What an exchange is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Purpose {
    /// The command's first token, with a stored sign-in to go on with.
    WithSignIn,
    /// The command's first token, with nothing else to go on with.
    Alone,
    Renewal,
}

/// GitHub's answer to a job that asks for a token.
#[derive(Deserialize)]
struct GitHubAnswer {
    value: Jwt,
}

struct GitHubToken {
    token: Jwt,
    ends: Instant,
}

impl CiExchangeError {
    /// The stable code of the error.
    pub fn code(&self) -> CliCode {
        match self {
            Self::GitHub(..) => CliCode::Cli(CliErrorCode::GitHubOidcFailed),
            Self::CloudConsole { .. } => CliCode::Cli(CliErrorCode::ServerAnswerInvalid),
            Self::Console(err) | Self::Exchange { err, .. } => client_code(err),
            Self::ConsoleUrl(..) => CliCode::Cli(CliErrorCode::ConsoleUrlInvalid),
            Self::Answer { .. } => CliCode::Cli(CliErrorCode::ApiResponseInvalid),
        }
    }

    /// How a command goes on when its first exchange gives no token. This is the one place for the
    /// rule.
    fn verdict(&self) -> Verdict {
        match self {
            Self::GitHub(..) | Self::CloudConsole { .. } => Verdict::SignIn,
            Self::Exchange {
                err: ClientError::ErrorResponse(response),
                ..
            } => {
                // A server without Bencher Plus has no such path, and a path that a server does not
                // have is refused without a code.
                let Some(code) = &response.error_code else {
                    return if response.status == StatusCode::NOT_FOUND {
                        Verdict::NoExchange
                    } else {
                        Verdict::Stops
                    };
                };
                match ErrorCode::from_code(code) {
                    Some(ErrorCode::CiAccessUnclaimed) => Verdict::NotNeeded,
                    Some(
                        ErrorCode::NotFound(BencherResource::CiAccess)
                        | ErrorCode::OidcTokenInvalid
                        | ErrorCode::OidcIssuerRefused
                        | ErrorCode::GitHubUnreachable
                        | ErrorCode::RateLimited,
                    ) => Verdict::SignIn,
                    _ => Verdict::Stops,
                }
            },
            Self::Console(..)
            | Self::ConsoleUrl(..)
            | Self::Exchange { .. }
            | Self::Answer { .. } => Verdict::Stops,
        }
    }

    /// Whether another attempt can go better: only after a network error, a server error, or a request
    /// that did not arrive in time.
    fn can_pass(&self) -> bool {
        match self {
            Self::GitHub(err) => err
                .status()
                .map_or(!err.is_builder() && !err.is_decode(), |status| {
                    status.is_server_error()
                }),
            Self::Exchange {
                err: ClientError::SendTimeout(_),
                ..
            } => true,
            Self::Exchange {
                err: ClientError::ErrorResponse(response),
                ..
            } => {
                let code = response.error_code.as_deref();
                response.status.is_server_error()
                    || code.and_then(ErrorCode::from_code) == Some(ErrorCode::UploadStalled)
            },
            // A proxy answers for a server that is away.
            Self::Answer { status, .. } => status.is_some_and(|status| status.is_server_error()),
            Self::CloudConsole { .. }
            | Self::Console(..)
            | Self::ConsoleUrl(..)
            | Self::Exchange { .. } => false,
        }
    }

    /// Whether the project gives the job no CI access, or is not there.
    fn is_no_access(&self) -> bool {
        let Self::Exchange {
            err: ClientError::ErrorResponse(response),
            ..
        } = self
        else {
            return false;
        };
        let code = response.error_code.as_deref();
        code.and_then(ErrorCode::from_code) == Some(ErrorCode::NotFound(BencherResource::CiAccess))
    }

    /// Whether the CLI had no token of GitHub's to send.
    fn had_no_token(&self) -> bool {
        matches!(self, Self::GitHub(..) | Self::CloudConsole { .. })
    }
}

impl State {
    fn token(&self) -> Result<Option<CiToken>, Arc<CiExchangeError>> {
        match self {
            Self::Held(held) => Ok(Some(held.token.clone())),
            Self::New | Self::Without | Self::NoExchange => Ok(None),
            Self::Stopped(err) => Err(Arc::clone(err)),
        }
    }
}

impl From<Result<Held, CiExchangeError>> for State {
    fn from(renewed: Result<Held, CiExchangeError>) -> Self {
        match renewed {
            Ok(held) => Self::Held(held),
            Err(err) => Self::Stopped(Arc::new(err)),
        }
    }
}

impl CiExchange {
    /// The exchange for a command that sends to `project`, in a GitHub Actions job that may ask
    /// GitHub for a token, which `id-token: write` lets it.
    pub fn from_env(project: &ProjectResourceId, no_access: NoAccess) -> Option<Self> {
        let var = |name| std::env::var(name).ok();
        if var(GITHUB_ACTIONS)? != "true" {
            return None;
        }
        let request_url = var(REQUEST_URL).filter(|url| !url.is_empty())?;
        let request_token = var(REQUEST_TOKEN)?.parse().ok()?;
        Some(Self {
            project: project.clone(),
            no_access,
            request_url,
            request_token,
            console_url: OnceCell::new(),
            state: Mutex::new(State::New),
            was_refused: AtomicBool::new(false),
        })
    }

    /// The CI token to send, renewed first if it is close to its end, or none when the first
    /// exchange left the command to its stored sign-in or to no credential.
    pub async fn token(
        &self,
        client: &BencherClient,
        has_sign_in: bool,
    ) -> Result<Option<CiToken>, Arc<CiExchangeError>> {
        let mut state = self.state.lock().await;
        match &*state {
            State::New => *state = self.first(client, has_sign_in).await,
            State::Held(held) => {
                let left = held.ends.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    let renewed = self
                        .exchange(client, client.attempts, Purpose::Renewal)
                        .await;
                    *state = renewed.into();
                } else if left <= EXPIRY_MARGIN
                    // The token still works, so the next request can try again.
                    && let Ok(renewed) = self.exchange(client, 1, Purpose::Renewal).await
                {
                    *state = State::Held(renewed);
                }
            },
            State::Without | State::NoExchange | State::Stopped(..) => {},
        }
        state.token()
    }

    /// Whether the command sends a CI token.
    pub async fn has_token(&self) -> bool {
        matches!(&*self.state.lock().await, State::Held(_))
    }

    /// The CI token to send in place of `used`, which the server refused, or none when the command
    /// has done this before.
    pub async fn renew(
        &self,
        client: &BencherClient,
        used: &CiToken,
    ) -> Result<Option<CiToken>, Arc<CiExchangeError>> {
        let mut state = self.state.lock().await;
        if matches!(&*state, State::Held(held) if held.token == *used) {
            if self.was_refused.swap(true, Ordering::Relaxed) {
                return Ok(None);
            }
            let renewed = self
                .exchange(client, client.attempts, Purpose::Renewal)
                .await;
            *state = renewed.into();
        }
        state.token()
    }

    /// Whether the first exchange has found that the server has none, as one without Bencher Plus.
    pub async fn has_no_exchange(&self) -> bool {
        matches!(*self.state.lock().await, State::NoExchange)
    }

    /// The server's Bencher Console, read once and with no credential.
    pub async fn console_url(&self, client: &BencherClient) -> Result<&Url, CiExchangeError> {
        self.console_url
            .get_or_try_init(|| async {
                if client.host == *BENCHER_API_URL {
                    return Ok(BENCHER_URL.clone());
                }
                let client = client.clone().into_builder().log(false).build();
                let JsonConsole { url } = client
                    .send_with(
                        |client| async move { client.server_config_console_get().send().await },
                    )
                    .await
                    .map_err(CiExchangeError::Console)?;
                url.try_into().map_err(CiExchangeError::ConsoleUrl)
            })
            .await
    }

    /// The server's Bencher Console, if the command has read it.
    pub fn known_console_url(&self) -> Option<&Url> {
        self.console_url.get()
    }

    async fn first(&self, client: &BencherClient, has_sign_in: bool) -> State {
        let purpose = if has_sign_in {
            Purpose::WithSignIn
        } else {
            Purpose::Alone
        };
        let err = match self.exchange(client, client.attempts, purpose).await {
            Ok(held) => return State::Held(held),
            Err(err) => err,
        };
        match err.verdict() {
            Verdict::NoExchange => State::NoExchange,
            Verdict::NotNeeded => State::Without,
            Verdict::SignIn if has_sign_in => {
                self.warn(&err, "the stored sign-in");
                State::Without
            },
            Verdict::SignIn if self.no_access == NoAccess::GoesOn && err.is_no_access() => {
                self.warn(&err, "no credential");
                State::Without
            },
            Verdict::SignIn | Verdict::Stops => State::Stopped(Arc::new(err)),
        }
    }

    fn warn(&self, err: &CiExchangeError, goes_on_with: &str) {
        cli_eprintln!(
            "Warning: this GitHub Actions job got no CI token for project ({}): {}. Going on with {goes_on_with}.",
            self.project,
            err.code()
        );
    }

    /// Exchanges a token of GitHub's, in at most this many attempts.
    async fn exchange(
        &self,
        client: &BencherClient,
        attempts: usize,
        purpose: Purpose,
    ) -> Result<Held, CiExchangeError> {
        let mut github_token = None;
        let mut asks = purpose == Purpose::Alone;
        let mut retry_after = client.retry_after.min(client.max_retry_after);
        let mut attempt = 1;
        loop {
            let err = match self.attempt(client, &mut github_token).await {
                Ok(held) => return Ok(held),
                Err(err) => err,
            };
            let mut can_pass = err.can_pass();
            // The project may need no credential, so the job asks until it has an answer.
            if asks && err.had_no_token() {
                match self.send(client, None).await {
                    Ok(held) => return Ok(held),
                    Err(answer)
                        if matches!(answer.verdict(), Verdict::NoExchange | Verdict::NotNeeded) =>
                    {
                        return Err(answer);
                    },
                    Err(answer) if answer.can_pass() => can_pass = true,
                    Err(_) => asks = false,
                }
            }
            let goes_on = purpose == Purpose::WithSignIn && err.verdict() == Verdict::SignIn;
            if attempt >= attempts || !can_pass || goes_on {
                return Err(err);
            }
            if client.log || client.log_attempts {
                cli_eprintln!("\nExchange attempt #{attempt}/{attempts}: {err}");
                cli_eprintln!("Will retry after {retry_after} second(s).");
            }
            sleep(Duration::from_secs(retry_after)).await;
            retry_after = retry_after.saturating_mul(2).min(client.max_retry_after);
            attempt += 1;
        }
    }

    async fn attempt(
        &self,
        client: &BencherClient,
        github_token: &mut Option<GitHubToken>,
    ) -> Result<Held, CiExchangeError> {
        let audience = audience(&client.host, self.console_url(client).await?)?;
        if github_token.as_ref().is_none_or(|github_token| {
            github_token.ends.saturating_duration_since(Instant::now()) < EXPIRY_MARGIN
        }) {
            *github_token = Some(
                self.github_token(client, &audience)
                    .await
                    .map_err(|err| CiExchangeError::GitHub(err.without_url()))?,
            );
        }
        let token = github_token
            .as_ref()
            .map(|github_token| &github_token.token);
        self.send(client, token).await
    }

    /// Asks GitHub for a token for the audience.
    async fn github_token(
        &self,
        client: &BencherClient,
        audience: &str,
    ) -> reqwest::Result<GitHubToken> {
        // `--insecure-host` is about the API's certificate, and not GitHub's.
        let client = client.clone().into_builder().insecure_host(false).build();
        let asked = Instant::now();
        let GitHubAnswer { value } = client
            .http_client_builder()
            .timeout(client.timeout)
            .redirect(reqwest::redirect::Policy::none())
            .user_agent(concat!("bencher_cli/", env!("CARGO_PKG_VERSION")))
            .build()?
            .get(&self.request_url)
            .query(&[("audience", audience)])
            .bearer_auth(self.request_token.as_ref())
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        Ok(GitHubToken {
            token: value,
            ends: asked + GITHUB_TOKEN_LIFE,
        })
    }

    /// Sends one exchange, or asks with no token if the project needs one.
    async fn send(
        &self,
        client: &BencherClient,
        token: Option<&Jwt>,
    ) -> Result<Held, CiExchangeError> {
        // The client logs what it receives, which is a token here.
        let client = client
            .clone()
            .into_builder()
            .attempts(1)
            .log(false)
            .log_attempts(false)
            .build();
        let path = &format!("/v0/projects/{}/ci/tokens", self.project);
        let body = &JsonNewCiToken {
            token: token.cloned(),
        };
        let status = &AnswerStatus::default();
        let asked = Instant::now();
        let JsonCiTokenCreated {
            token,
            creation,
            expiration,
        } = client
            .send_with(|client| async move {
                answer::<JsonCiTokenCreated>(post(&client, path).json(body), status)
                    .await
                    .map_err(|err| *err)
            })
            .await
            .map_err(|err| self.send_error(err, status.get()))?;
        let life = (expiration.into_inner() - creation.into_inner())
            .to_std()
            .unwrap_or_default();
        Ok(Held {
            token,
            ends: asked.checked_add(life).unwrap_or(asked),
        })
    }

    fn send_error(&self, err: ClientError, status: Option<StatusCode>) -> CiExchangeError {
        let project = self.project.clone();
        if matches!(
            err,
            ClientError::ErrorResponse(_)
                | ClientError::SendTimeout(_)
                | ClientError::BuildClient(_)
        ) {
            CiExchangeError::Exchange { project, err }
        } else {
            CiExchangeError::Answer { project, status }
        }
    }
}

/// Why the job got no token from GitHub, and what to do. GitHub refuses a job that may not ask, and
/// any other failure is GitHub's own.
fn no_github_token(err: &reqwest::Error) -> String {
    let (why, fix) = if err.status().is_some_and(|status| status.is_client_error()) {
        (
            "GitHub gave this job no token",
            "Give the job the `id-token: write` permission",
        )
    } else if err.is_builder() || err.is_decode() {
        (
            "The CLI got no token for this job from GitHub",
            "Run the job again",
        )
    } else {
        (
            "GitHub did not answer when this job asked for a token",
            "Run the job again",
        )
    };
    format!("{why}: {err}. {fix}, or use an API key with `--key` or `BENCHER_API_KEY`.")
}

/// Whom a token is for: the server with this Bencher Console. Another server that names Bencher
/// Cloud's could pass the token on to it, so it gets none.
fn audience(host: &Url, console_url: &Url) -> Result<String, CiExchangeError> {
    if console_url.origin() == PROD_BENCHER_URL.origin() && *host != *PROD_BENCHER_API_URL {
        return Err(CiExchangeError::CloudConsole { host: host.clone() });
    }
    Ok(github_actions_audience(console_url))
}

#[cfg(test)]
mod tests {
    use std::{ops::Range, sync::Mutex as StdMutex};

    use bencher_json::DateTime;
    use tokio::{
        io::{AsyncReadExt as _, AsyncWriteExt as _},
        net::{TcpListener, TcpStream},
        time::advance,
    };

    use super::*;

    const NO_ACCESS: &str = "ci_access_not_found";
    const UNCLAIMED: &str = "ci_access_unclaimed";

    /// What the CLI asked of GitHub or of the server.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Asked {
        GitHub,
        /// An exchange of the nth token of GitHub's.
        Exchange(usize),
        /// An exchange with no token.
        Question,
    }
    use Asked::{Exchange, GitHub, Question};

    /// How GitHub and a server with the exchange behave, in seconds of tokio's clock from the
    /// start. While one is down, it closes each connection with no answer.
    struct Script {
        github_down: Range<u64>,
        api_down: Range<u64>,
        /// The code that refuses each exchange from this second on.
        refuses: Option<(u64, &'static str)>,
        /// The code that answers a question.
        question: &'static str,
        /// How long a CI token lives.
        life: i64,
    }

    impl Default for Script {
        fn default() -> Self {
            Self {
                github_down: 0..0,
                api_down: 0..0,
                refuses: None,
                question: "oidc_token_invalid",
                life: 900,
            }
        }
    }

    impl Script {
        /// The answer at `now` to what the CLI asked, which gives the nth token.
        fn answer(&self, asked: Asked, now: u64, nth: usize) -> Option<(u16, serde_json::Value)> {
            let down = match asked {
                GitHub => &self.github_down,
                Exchange(_) | Question => &self.api_down,
            };
            if down.contains(&now) {
                return None;
            }
            let refusal = |code| {
                let status = ErrorCode::from_code(code).unwrap().status();
                let body = serde_json::json!({
                    "request_id": "request",
                    "error_code": code,
                    "message": "Refused",
                });
                (status, body)
            };
            Some(match (asked, self.refuses) {
                (GitHub, _) => (200, serde_json::json!({ "value": github_token(nth) })),
                (Question, _) => refusal(self.question),
                (Exchange(_), Some((from, code))) if now >= from => refusal(code),
                (Exchange(_), _) => {
                    let creation = DateTime::TEST;
                    let expiration = DateTime::try_from(creation.timestamp() + self.life).unwrap();
                    let created = serde_json::json!({
                        "token": ci_token(nth),
                        "creation": creation,
                        "expiration": expiration,
                    });
                    (201, created)
                },
            })
        }
    }

    fn github_token(nth: usize) -> String {
        format!("aaaa.aaaa.{nth:04}")
    }

    fn ci_token(nth: usize) -> CiToken {
        format!("bencher_ci_{nth:030}").parse().unwrap()
    }

    /// A command in a job, against a script.
    struct Job {
        start: Instant,
        client: BencherClient,
        exchange: CiExchange,
        seen: Arc<StdMutex<Vec<(u64, Asked)>>>,
    }

    impl Job {
        /// The command knows the server's console, so every request is about a token.
        async fn new(script: Script) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let host = format!("http://{}", listener.local_addr().unwrap());
            let start = Instant::now();
            let seen = Arc::new(StdMutex::new(Vec::new()));
            let kept = Arc::clone(&seen);
            drop(tokio::spawn(async move {
                let (mut github_tokens, mut ci_tokens) = (0, 0);
                while let Ok((mut stream, _addr)) = listener.accept().await {
                    let asked = read(&mut stream).await;
                    let now = start.elapsed().as_secs();
                    kept.lock().unwrap().push((now, asked));
                    let count = if asked == GitHub {
                        &mut github_tokens
                    } else {
                        &mut ci_tokens
                    };
                    if let Some((status, body)) = script.answer(asked, now, *count + 1) {
                        *count += usize::from(status < 300);
                        write(&mut stream, status, &body).await;
                    }
                }
            }));
            let console_url = "https://bencher.example.com".parse().unwrap();
            Self {
                start,
                client: BencherClient::builder().host(host.parse().unwrap()).build(),
                exchange: CiExchange {
                    project: "project".parse().unwrap(),
                    no_access: NoAccess::Stops,
                    request_url: format!("{host}/github?api-version=2.0"),
                    request_token: "request-token".parse().unwrap(),
                    console_url: OnceCell::new_with(Some(console_url)),
                    state: Mutex::new(State::New),
                    was_refused: AtomicBool::new(false),
                },
                seen,
            }
        }

        /// The CI token that the next request sends, or the code of the error that stops it.
        async fn token(&self) -> Result<Option<CiToken>, String> {
            let token = self.exchange.token(&self.client, false).await;
            token.map_err(|err| err.code().to_string())
        }

        async fn token_beside_sign_in(&self) -> Result<Option<CiToken>, String> {
            let token = self.exchange.token(&self.client, true).await;
            token.map_err(|err| err.code().to_string())
        }

        /// The CI token that a request sends once the server has refused the nth.
        async fn renew(&self, nth: usize) -> Result<Option<CiToken>, String> {
            let token = self.exchange.renew(&self.client, &ci_token(nth)).await;
            token.map_err(|err| err.code().to_string())
        }

        async fn wait_until(&self, now: u64) {
            advance(Duration::from_secs(now).saturating_sub(self.start.elapsed())).await;
        }

        fn now(&self) -> u64 {
            self.start.elapsed().as_secs()
        }

        /// What the CLI has asked since the last call, and when.
        fn seen(&self) -> Vec<(u64, Asked)> {
            std::mem::take(&mut *self.seen.lock().unwrap())
        }

        fn asked(&self) -> Vec<Asked> {
            self.seen().into_iter().map(|(_, asked)| asked).collect()
        }
    }

    async fn read(stream: &mut TcpStream) -> Asked {
        let mut request = Vec::new();
        // An exchange ends with its body, and a request to GitHub with its head.
        while !request.ends_with(b"}") && !request.ends_with(b"\r\n\r\n") {
            assert_ne!(stream.read_buf(&mut request).await.unwrap(), 0);
        }
        let request = String::from_utf8(request).unwrap();
        if request.starts_with("GET /github?") {
            GitHub
        } else if let Some((_, nth)) = request.split_once("aaaa.aaaa.") {
            Exchange(nth.get(..4).unwrap().parse().unwrap())
        } else {
            Question
        }
    }

    async fn write(stream: &mut TcpStream, status: u16, body: &serde_json::Value) {
        let body = body.to_string();
        let response = format!(
            "HTTP/1.1 {status} Status\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        );
        stream.write_all(response.as_bytes()).await.unwrap();
        stream.shutdown().await.unwrap();
    }

    fn stopped(code: &str) -> Result<Option<CiToken>, String> {
        Err(code.to_owned())
    }

    // Kills an audience that the server does not take, such as one with the console URL's own path,
    // and a token for a server that names Bencher Cloud's console as its own.
    #[test]
    fn the_audience_is_a_path_of_the_servers_own_console() {
        let cloud = PROD_BENCHER_URL.as_str();
        for (host, console_url, expected) in [
            (
                "https://api.bencher.dev",
                cloud,
                Some("https://bencher.dev/bencher-ci"),
            ),
            (
                "https://api.example.com",
                "https://bencher.example.com:8443/console/",
                Some("https://bencher.example.com:8443/bencher-ci"),
            ),
            ("https://api.example.com", cloud, None),
            (
                "https://api.example.com",
                "https://bencher.dev:443/a?b",
                None,
            ),
            // Bencher Cloud's name with no TLS is anybody's.
            ("http://api.bencher.dev", cloud, None),
        ] {
            let audience = audience(&host.parse().unwrap(), &console_url.parse().unwrap());
            assert_eq!(audience.ok().as_deref(), expected, "{host} {console_url}");
        }
    }

    // Kills a token that is sent up to its end, one that is renewed for each request, and requests
    // at the same time that each exchange a token.
    #[tokio::test(start_paused = true)]
    async fn a_token_is_renewed_a_minute_before_its_end() {
        let job = Job::new(Script::default()).await;
        let (one, other) = tokio::join!(job.token(), job.token());
        assert_eq!((one, other), (Ok(Some(ci_token(1))), Ok(Some(ci_token(1)))));
        job.wait_until(839).await;
        assert_eq!(job.token().await, Ok(Some(ci_token(1))));
        assert_eq!(job.asked(), [GitHub, Exchange(1)]);
        job.wait_until(841).await;
        assert_eq!(job.token().await, Ok(Some(ci_token(2))));
        assert_eq!(job.token().await, Ok(Some(ci_token(2))));
        assert_eq!(job.seen(), [(841, GitHub), (841, Exchange(2))]);
    }

    // The API is down for a minute while the token still works. Kills a renewal that holds up a
    // request or stops it.
    #[tokio::test(start_paused = true)]
    async fn a_failed_renewal_waits_while_the_token_works() {
        let job = Job::new(Script {
            api_down: 830..890,
            ..Script::default()
        })
        .await;
        assert_eq!(job.token().await, Ok(Some(ci_token(1))));
        assert_eq!(job.asked(), [GitHub, Exchange(1)]);
        for now in [845, 870] {
            job.wait_until(now).await;
            assert_eq!(job.token().await, Ok(Some(ci_token(1))));
            assert_eq!(job.now(), now);
        }
        let attempts = [GitHub, Exchange(2), GitHub, Exchange(3)];
        assert_eq!(job.asked(), attempts);
        job.wait_until(895).await;
        assert_eq!(job.token().await, Ok(Some(ci_token(2))));
    }

    // The API is down for a minute at the token's end. Kills a renewal of one attempt that ends the
    // command.
    #[tokio::test(start_paused = true)]
    async fn a_renewal_after_the_end_is_tried_again() {
        let job = Job::new(Script {
            api_down: 890..950,
            ..Script::default()
        })
        .await;
        assert_eq!(job.token().await, Ok(Some(ci_token(1))));
        job.wait_until(901).await;
        assert_eq!(job.token().await, Ok(Some(ci_token(2))));
        assert!((950..985).contains(&job.now()), "{}", job.now());
    }

    // The API is down for 6 minutes, and a token of GitHub's lives for 5. Kills an exchange that
    // gives up before, and one that sends a token at its end.
    #[tokio::test(start_paused = true)]
    async fn a_long_wait_for_the_api_gets_another_token_of_github() {
        let job = Job::new(Script {
            api_down: 0..360,
            ..Script::default()
        })
        .await;
        assert_eq!(job.token().await, Ok(Some(ci_token(1))));
        assert!((360..391).contains(&job.now()), "{}", job.now());
        let seen = job.seen();
        let from_github: Vec<_> = seen
            .iter()
            .filter(|(_, asked)| *asked == GitHub)
            .map(|(now, _)| *now)
            .collect();
        let [0, second] = from_github[..] else {
            panic!("{seen:?}");
        };
        assert!((240..300).contains(&second), "{seen:?}");
        for (now, asked) in seen {
            if asked == Exchange(1) {
                assert!(now <= 240, "{now}");
            }
        }
    }

    // GitHub is down for a minute. Kills a job that gives up at once, one that asks at each attempt
    // whether it needs a token, and one that takes no answer for an answer.
    #[tokio::test(start_paused = true)]
    async fn a_job_waits_for_github_when_it_needs_a_token() {
        let job = Job::new(Script {
            github_down: 0..60,
            api_down: 0..2,
            ..Script::default()
        })
        .await;
        assert_eq!(job.token().await, Ok(Some(ci_token(1))));
        assert!((60..91).contains(&job.now()), "{}", job.now());
        let seen = job.seen();
        let asked: Vec<_> = seen
            .iter()
            .filter(|(_, asked)| *asked == Question)
            .map(|(now, _)| *now)
            .collect();
        assert_eq!(asked, [0, 1, 3], "{seen:?}");
    }

    // Kills a run to a project that needs no credential and that waits for GitHub.
    #[tokio::test(start_paused = true)]
    async fn a_job_that_needs_no_token_goes_on_at_once() {
        let job = Job::new(Script {
            github_down: 0..3600,
            question: UNCLAIMED,
            ..Script::default()
        })
        .await;
        for _ in 0..2 {
            assert_eq!(job.token().await, Ok(None));
        }
        assert_eq!(job.seen(), [(0, GitHub), (0, Question)]);
    }

    // Kills a stored sign-in that waits for the retries, and one that asks what it need not know.
    // The API's own outage is not such an answer.
    #[tokio::test(start_paused = true)]
    async fn a_stored_sign_in_stands_in_at_once() {
        for (script, seen) in [
            (
                Script {
                    github_down: 0..3600,
                    ..Script::default()
                },
                &[(0, GitHub)][..],
            ),
            (
                Script {
                    refuses: Some((0, "github_unreachable")),
                    ..Script::default()
                },
                &[(0, GitHub), (0, Exchange(1))],
            ),
        ] {
            let job = Job::new(script).await;
            for _ in 0..2 {
                assert_eq!(job.token_beside_sign_in().await, Ok(None));
            }
            assert_eq!(job.seen(), seen);
        }

        let job = Job::new(Script {
            api_down: 0..5,
            ..Script::default()
        })
        .await;
        assert_eq!(job.token_beside_sign_in().await, Ok(Some(ci_token(1))));
        assert_eq!(job.now(), 7);
    }

    // Kills attempts without end, an error that the next request of the command waits for again, and a
    // command that gives up at once after a request that was too slow.
    #[tokio::test(start_paused = true)]
    async fn a_command_stops_once_its_attempts_are_used_up() {
        for (script, code) in [
            (
                Script {
                    github_down: 0..3600,
                    ..Script::default()
                },
                "github_oidc_failed",
            ),
            (
                Script {
                    api_down: 0..3600,
                    ..Script::default()
                },
                "api_unreachable",
            ),
            (
                Script {
                    refuses: Some((0, "github_unreachable")),
                    ..Script::default()
                },
                "github_unreachable",
            ),
            (
                Script {
                    refuses: Some((0, "upload_stalled")),
                    ..Script::default()
                },
                "upload_stalled",
            ),
        ] {
            let mut job = Job::new(script).await;
            job.client.attempts = 3;
            assert_eq!(job.token().await, stopped(code));
            assert_eq!(job.now(), 3);
            let attempts = job.asked();
            assert!(attempts.len() >= 4, "{attempts:?}");
            assert_eq!(job.token().await, stopped(code));
            assert_eq!(job.asked(), []);
        }
    }

    // Kills a renewal that asks whether the project needs a token, which it has answered, and a
    // request that is not one and that is sent again and again.
    #[tokio::test(start_paused = true)]
    async fn only_the_first_exchange_asks_whether_it_needs_a_token() {
        let mut job = Job::new(Script {
            github_down: 600..3600,
            ..Script::default()
        })
        .await;
        job.client.attempts = 2;
        assert_eq!(job.token().await, Ok(Some(ci_token(1))));
        job.wait_until(901).await;
        assert_eq!(job.token().await, stopped("github_oidc_failed"));
        assert_eq!(job.asked(), [GitHub, Exchange(1), GitHub, GitHub]);

        let mut job = Job::new(Script::default()).await;
        job.exchange.request_url = "not a URL".to_owned();
        assert_eq!(job.token().await, stopped("github_oidc_failed"));
        assert_eq!((job.now(), job.seen()), (0, vec![(0, Question)]));
    }

    // Kills a refused renewal that is tried again, or that leaves the command to another credential.
    #[tokio::test(start_paused = true)]
    async fn a_refused_renewal_stops_the_command() {
        let job = Job::new(Script {
            refuses: Some((600, NO_ACCESS)),
            ..Script::default()
        })
        .await;
        assert_eq!(job.token_beside_sign_in().await, Ok(Some(ci_token(1))));
        // The token still works, so its requests go on.
        job.wait_until(850).await;
        assert_eq!(job.token_beside_sign_in().await, Ok(Some(ci_token(1))));
        assert_eq!(job.asked().len(), 4);
        job.wait_until(900).await;
        for _ in 0..2 {
            assert_eq!(job.token_beside_sign_in().await, stopped(NO_ACCESS));
        }
        assert_eq!(job.seen(), [(900, GitHub), (900, Exchange(3))]);
    }

    // Kills a second renewal after a refusal, and one for each request that the same refusal met.
    #[tokio::test(start_paused = true)]
    async fn a_refused_token_is_renewed_once() {
        let job = Job::new(Script::default()).await;
        assert_eq!(job.token().await, Ok(Some(ci_token(1))));
        let (one, other) = tokio::join!(job.renew(1), job.renew(1));
        assert_eq!((one, other), (Ok(Some(ci_token(2))), Ok(Some(ci_token(2)))));
        assert_eq!(job.asked().len(), 4);
        assert_eq!(job.renew(2).await, Ok(None));
        assert_eq!(job.asked(), []);
        // It is still renewed before its end.
        job.wait_until(850).await;
        assert_eq!(job.token().await, Ok(Some(ci_token(3))));
    }

    // Kills a clock of the server's that gives a token a life without end, or that ends the command.
    #[tokio::test(start_paused = true)]
    async fn a_token_that_ends_before_it_starts_is_sent_once() {
        let job = Job::new(Script {
            life: -60,
            ..Script::default()
        })
        .await;
        assert_eq!(job.token().await, Ok(Some(ci_token(1))));
        assert_eq!(job.token().await, Ok(Some(ci_token(2))));
    }
}
