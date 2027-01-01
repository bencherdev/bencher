use std::{string::FromUtf8Error, sync::LazyLock, time::Duration};

use bencher_egress::error_chain;
use bencher_schema::{
    context::ApiContext,
    error::{ErrorCode, api_error},
};
use dropshot::HttpError;
use http::{StatusCode, header};
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use reqwest::redirect;
use serde::{Deserialize, de::DeserializeOwned};
use slog::Logger;

use super::{DocsLanguage, DocsPage};

const USER_AGENT: &str = concat!("Bencher/", env!("CARGO_PKG_VERSION"));
const CONNECT_TIMEOUT: Duration = Duration::from_secs(4);
const TIMEOUT: Duration = Duration::from_secs(8);
/// Many times the longest page's Markdown.
const MAX_BODY_BYTES: usize = 4 * 1024 * 1024;
/// An old path reaches its page in 1 redirect, so more than 2 is a loop.
const MAX_MOVES: usize = 2;
/// The most of a query the console reads.
const MAX_QUERY_CHARS: usize = 256;
/// The steps of a setup, for a coding agent, among the files of the Bencher skill.
const SETUP_STEPS: &str = "/.well-known/agent-skills/bencher/setup.md";
const MARKDOWN: &str = "text/markdown";
const JSON: &str = "application/json";

type Client = LazyLock<Result<reqwest::Client, reqwest::Error>>;

/// Reads `console_url` as the host reaches the internet, through its proxy if it has one.
static CLIENT: Client = LazyLock::new(|| client(reqwest::Client::builder()));

/// Reads `internal_console_url`, a direct address by definition, which a proxy cannot resolve.
static DIRECT_CLIENT: Client = LazyLock::new(|| client(reqwest::Client::builder().no_proxy()));

/// A client that keeps no connection open, so it outlives any one runtime.
fn client(builder: reqwest::ClientBuilder) -> Result<reqwest::Client, reqwest::Error> {
    builder
        .user_agent(USER_AGENT)
        .redirect(redirect::Policy::none())
        .pool_max_idle_per_host(0)
        .connect_timeout(CONNECT_TIMEOUT)
        .timeout(TIMEOUT)
        .build()
}

/// The server's own console, the only host the docs are read from.
///
/// Each request is built from a path alone, so it carries nothing of the caller's.
pub struct Console<'a> {
    log: &'a Logger,
    /// The scheme, host, and port that every address in an answer starts with.
    origin: String,
    /// The scheme, host, and port that the docs are read from. Where it is not `origin`, it names a
    /// private network, so it goes to the log alone.
    internal_origin: String,
    client: &'static Client,
}

/// Why the console did not answer with its docs.
#[derive(Debug, thiserror::Error)]
pub enum ConsoleError {
    #[error("the HTTP client failed to build")]
    Client(#[source] &'static reqwest::Error),
    #[error("it did not answer")]
    Request(#[source] reqwest::Error),
    #[error("it answered {0}")]
    Status(StatusCode),
    #[error("it answered with something other than {0}")]
    ContentType(&'static str),
    #[error("it answered with more than {MAX_BODY_BYTES} bytes")]
    TooLarge,
    #[error("it answered with text that is not UTF-8")]
    Utf8(#[source] FromUtf8Error),
    #[error("it answered with a search result this server cannot read")]
    Json(#[source] serde_json::Error),
    #[error("it redirected outside its own docs, or too many times")]
    Redirect,
}

/// A page's Markdown twin, and the page it was found at.
pub struct Twin {
    pub page: DocsPage,
    pub markdown: String,
}

/// One section that a search found.
#[derive(Deserialize)]
pub struct Hit {
    /// The section's path, with its anchor.
    pub path: String,
    pub title: String,
    pub heading: Option<String>,
    pub markdown: String,
    /// The words of the query that the section does not hold.
    #[serde(default)]
    pub missing: Vec<String>,
}

#[derive(Deserialize)]
struct Hits {
    hits: Vec<Hit>,
}

enum Answer {
    Found(String),
    /// Where the console sent the reader.
    Moved(String),
    Missing,
}

impl<'a> Console<'a> {
    pub fn new(log: &'a Logger, context: &ApiContext) -> Self {
        let ApiContext {
            console_url,
            internal_console_url,
            ..
        } = context;
        let origin = console_url.origin().ascii_serialization();
        let (internal_origin, client) = internal_console_url.as_ref().map_or_else(
            || (origin.clone(), &CLIENT),
            |url| (url.origin().ascii_serialization(), &DIRECT_CLIENT),
        );
        Self {
            log,
            origin,
            internal_origin,
            client,
        }
    }

    pub fn origin(&self) -> &str {
        &self.origin
    }

    /// The best sections for a query, as `/.well-known/search` ranks them.
    pub async fn search(
        &self,
        query: &str,
        language: DocsLanguage,
    ) -> Result<Vec<Hit>, ConsoleError> {
        let query: String = query.chars().take(MAX_QUERY_CHARS).collect();
        let path = format!(
            "/.well-known/search?q={query}&lang={language}",
            query = utf8_percent_encode(&query, NON_ALPHANUMERIC),
            language = language.as_ref(),
        );
        match self.get(&path, JSON).await? {
            Answer::Found(json) => {
                let Hits { hits } = read_json(&json)?;
                Ok(hits)
            },
            Answer::Moved(_) => Err(ConsoleError::Redirect),
            Answer::Missing => Err(ConsoleError::Status(StatusCode::NOT_FOUND)),
        }
    }

    /// A page's twin, followed to where the page moved, or nothing where the docs have no such page.
    pub async fn read(&self, mut page: DocsPage) -> Result<Option<Twin>, ConsoleError> {
        for _ in 0..=MAX_MOVES {
            match self.get(&page.twin(), MARKDOWN).await? {
                Answer::Found(markdown) => return Ok(Some(Twin { page, markdown })),
                Answer::Moved(location) => {
                    // The console may name itself by either address. Only the path is used.
                    let origins = [self.internal_origin.as_str(), self.origin.as_str()];
                    let moved =
                        DocsPage::new(&location, &origins, None).ok_or(ConsoleError::Redirect)?;
                    page = page.moved_to(moved);
                },
                Answer::Missing => return Ok(None),
            }
        }
        Err(ConsoleError::Redirect)
    }

    /// Whether this console has the setup of a project: it serves the steps for a coding agent.
    pub async fn has_setup(&self) -> bool {
        match self.get(SETUP_STEPS, MARKDOWN).await {
            Ok(Answer::Found(_)) => true,
            Ok(Answer::Moved(_) | Answer::Missing) => false,
            Err(error) => {
                slog::warn!(
                    self.log,
                    "Failed to read the setup's steps";
                    "console" => &self.internal_origin,
                    "error" => error_chain(&error),
                );
                false
            },
        }
    }

    /// The tool error for a console that did not answer with its docs.
    pub fn unavailable(&self, error: &ConsoleError) -> HttpError {
        let origin = &self.origin;
        slog::warn!(
            self.log,
            "Failed to read the docs";
            "console" => &self.internal_origin,
            "error" => error_chain(error),
        );
        api_error(
            ErrorCode::DocsUnavailable,
            format!(
                "The docs at the Bencher Console ({origin}) are unavailable: {error}. The API server reads the docs from its own Console, which must be up and at the API server's version ({version}). Where the API server reaches its Console at another address, as a container does, it needs `INTERNAL_CONSOLE_URL`.",
                version = env!("CARGO_PKG_VERSION"),
            ),
        )
    }

    async fn get(
        &self,
        path_and_query: &str,
        media_type: &'static str,
    ) -> Result<Answer, ConsoleError> {
        let mut response = LazyLock::force(self.client)
            .as_ref()
            .map_err(ConsoleError::Client)?
            .get(format!("{}{path_and_query}", self.internal_origin))
            .header(header::ACCEPT, media_type)
            .send()
            .await
            .map_err(request_error)?;
        let status = response.status();
        let sent = |name: header::HeaderName| {
            response
                .headers()
                .get(name)
                .and_then(|value| value.to_str().ok())
        };
        if status == StatusCode::NOT_FOUND {
            return Ok(Answer::Missing);
        }
        if status.is_redirection() {
            return sent(header::LOCATION)
                .map(|location| Answer::Moved(location.to_owned()))
                .ok_or(ConsoleError::Redirect);
        }
        if status != StatusCode::OK {
            return Err(ConsoleError::Status(status));
        }
        let answered_in_kind =
            sent(header::CONTENT_TYPE).is_some_and(|sent| sent.starts_with(media_type));
        if !answered_in_kind {
            return Err(ConsoleError::ContentType(media_type));
        }
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(request_error)? {
            if body.len() + chunk.len() > MAX_BODY_BYTES {
                return Err(ConsoleError::TooLarge);
            }
            body.extend_from_slice(&chunk);
        }
        String::from_utf8(body)
            .map(Answer::Found)
            .map_err(ConsoleError::Utf8)
    }
}

fn request_error(error: reqwest::Error) -> ConsoleError {
    ConsoleError::Request(error.without_url())
}

fn read_json<T>(json: &str) -> Result<T, ConsoleError>
where
    T: DeserializeOwned,
{
    serde_json::from_str(json).map_err(ConsoleError::Json)
}
