use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use bencher_valid::{
    DateTime, GitHubOwnerId, GitHubRepositoryId, GitHubRepositoryName, Jwt, NonEmpty, Secret,
    ValidError, github_actions_audience,
};
use jsonwebtoken::{Algorithm, DecodingKey, Validation, errors::ErrorKind};
use reqwest::{
    ClientBuilder, StatusCode,
    header::{CACHE_CONTROL, HeaderMap},
    redirect,
};
use serde::{
    Deserialize, Deserializer,
    de::{Error as _, IgnoredAny},
};
use slog::Logger;
use url::{Origin, Url};
use uuid::Uuid;

use crate::{
    GitHubActionsIssuer, GitHubApi, GitHubApiError, GitHubHost,
    api::{Authorization, JsonOwner, USER_AGENT},
};
#[cfg(any(test, feature = "test-base-url"))]
use crate::{api::join_path, host::KEY_SET_PATH};

const ALGORITHM: Algorithm = Algorithm::RS256;
/// How far GitHub's clock and ours may be apart.
const LEEWAY_SECS: i64 = 60;

const KEY_SET_CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
const KEY_SET_TIMEOUT: Duration = Duration::from_secs(5);
/// GitHub's own key set is a tenth of this.
const KEY_SET_MAX_BYTES: usize = 64 * 1024;
/// How long a key set is held at least, whatever its `max-age`.
const KEY_SET_MIN_SECS: u64 = 5 * 60;
/// How long a key set is held at most, and how long its keys are used while GitHub is down.
const KEY_SET_MAX_SECS: u64 = 24 * 60 * 60;
/// How long the server waits to ask again while it holds keys: a token can name any key, so anyone
/// can make it want one it does not hold.
const KEY_SET_RETRY_SECS: u64 = 60;
const KEY_MIN_BITS: usize = 2048;

/// How long an answer about a repository is held.
const REPOSITORY_SECS: u64 = 10 * 60;
/// How long a read that failed is held, for a page that is loaded again and again meanwhile.
const FAILURE_SECS: u64 = 60;
const REPOSITORIES_MAX: usize = 1024;

/// GitHub Actions on the server's one GitHub: it checks the OIDC token that a job shows, and reads
/// the IDs of a repository.
pub struct GitHubActions {
    host: GitHubHost,
    issuer: GitHubActionsIssuer,
    http: reqwest::Client,
    key_set_url: Url,
    keys: Mutex<Arc<Keys>>,
    /// Held by the one request that asks GitHub for the key set.
    asking: tokio::sync::Mutex<()>,
    api: GitHubApi,
    client: Option<Client>,
    repositories: Mutex<Repositories>,
}

#[derive(Debug, thiserror::Error)]
pub enum GitHubActionsSetupError {
    #[error("Failed to create a reqwest client: {0}")]
    Reqwest(reqwest::Error),
    #[error("Failed to name the issuer of the tokens: {0}")]
    Issuer(ValidError),
}

/// The check that a token failed. No message holds the token.
#[derive(Debug, thiserror::Error)]
pub enum GitHubActionsError {
    #[error("Failed to read the token's header: {0}")]
    Header(jsonwebtoken::errors::Error),
    #[error("The token is not signed with RS256")]
    Algorithm,
    #[error("The token's issuer (`iss`) is not {0}")]
    Issuer(GitHubActionsIssuer),
    #[error("The token's header names no key (`kid`)")]
    KeyId,
    #[error("The token is signed with a key that GitHub does not publish")]
    UnknownKey,
    /// GitHub cannot be reached, which says nothing of the token.
    #[error("Failed to read GitHub's signing keys: {0}")]
    KeySet(Arc<GitHubKeySetError>),
    #[error("The token's signature is not valid")]
    Signature,
    #[error("Failed to read the token's claims: {0}")]
    Claims(jsonwebtoken::errors::Error),
    #[error("The token's audience (`aud`) is not {0}")]
    Audience(String),
    #[error("The token has expired (`exp`)")]
    Expired,
    #[error("The token is not valid yet (`iat` or `nbf`)")]
    NotYetValid,
}

#[derive(Debug, thiserror::Error)]
pub enum GitHubKeySetError {
    #[error("Failed to request the key set: {0}")]
    Request(reqwest::Error),
    #[error("GitHub answered {0}")]
    Status(StatusCode),
    #[error("The key set is too large")]
    TooLarge,
    #[error("Failed to parse the key set: {0}")]
    Json(serde_json::Error),
    #[error("The key set holds no key that can be used")]
    NoKey,
}

/// What a token that passed every check says of its job.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitHubActionsClaims {
    pub repository_id: GitHubRepositoryId,
    pub owner_id: GitHubOwnerId,
    /// The repository's full name when the job started.
    pub repository: GitHubRepositoryName,
    pub event_name: NonEmpty,
    /// The Git ref that started the job, `refs/pull/<number>/merge` for a pull request.
    pub git_ref: NonEmpty,
}

/// A repository as GitHub shows it to anyone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitHubRepositoryRead {
    pub id: GitHubRepositoryId,
    pub owner_id: GitHubOwnerId,
    /// The current name, which differs from the one asked for once the repository moved.
    pub full_name: GitHubRepositoryName,
    pub private: bool,
    /// The repository that this one is a fork of.
    pub parent: Option<GitHubRepositoryName>,
}

impl GitHubActions {
    pub fn new(host: GitHubHost) -> Result<Self, GitHubActionsSetupError> {
        Self::new_with_client(host, reqwest::Client::builder)
    }

    /// GitHub Actions for a stand-in for `host` that speaks plain HTTP. It reads none of the
    /// machine's root certificates, which take a debug build long. OpenSSL reads them even when it
    /// is to trust none, so a build with both backends uses rustls here.
    #[cfg(any(test, feature = "test-base-url"))]
    pub fn new_plain_http(host: GitHubHost) -> Result<Self, GitHubActionsSetupError> {
        Self::new_with_client(host, || {
            reqwest::Client::builder()
                .tls_backend_rustls()
                .tls_certs_only([])
        })
    }

    fn new_with_client(
        host: GitHubHost,
        client: fn() -> ClientBuilder,
    ) -> Result<Self, GitHubActionsSetupError> {
        Ok(Self {
            issuer: host
                .actions_issuer()
                .map_err(GitHubActionsSetupError::Issuer)?,
            http: key_set_client(client(), KEY_SET_TIMEOUT)?,
            key_set_url: host.actions_key_set(),
            keys: Mutex::default(),
            asking: tokio::sync::Mutex::default(),
            api: GitHubApi::for_host(client(), &host).map_err(GitHubActionsSetupError::Reqwest)?,
            client: None,
            repositories: Mutex::default(),
            host,
        })
    }

    /// Reads repositories as this client, whose limit at GitHub is higher than that of a request
    /// from nobody. Once GitHub refuses the client, every read is from nobody.
    #[must_use]
    pub fn with_client(self, client_id: NonEmpty, client_secret: Secret, log: Logger) -> Self {
        Self {
            client: Some(Client {
                id: client_id,
                secret: client_secret,
                refused: AtomicBool::new(false),
                log,
            }),
            ..self
        }
    }

    /// Sends every request to `base` instead of GitHub. The issuer stays the host's own.
    #[cfg(any(test, feature = "test-base-url"))]
    #[must_use]
    pub fn with_base_url(self, base: Url) -> Self {
        Self {
            key_set_url: join_path(&base, &KEY_SET_PATH),
            api: self.api.with_base_url(base),
            ..self
        }
    }

    /// Each request waits `timeout` for GitHub's answer.
    #[cfg(any(test, feature = "test-base-url"))]
    pub fn with_timeout(self, timeout: Duration) -> Result<Self, GitHubActionsSetupError> {
        Ok(Self {
            http: key_set_client(reqwest::Client::builder(), timeout)?,
            api: self
                .api
                .with_timeout(timeout)
                .map_err(GitHubActionsSetupError::Reqwest)?,
            ..self
        })
    }

    /// The GitHub instance whose jobs and repositories these are.
    pub fn host(&self) -> &GitHubHost {
        &self.host
    }

    /// Who issues the tokens that the server takes.
    pub fn issuer(&self) -> &GitHubActionsIssuer {
        &self.issuer
    }

    /// The claims of a job's OIDC token, once it passes every check. The token must be meant for the
    /// server whose console is at `console_url`.
    pub async fn verify(
        &self,
        now: DateTime,
        console_url: &Url,
        token: &Jwt,
    ) -> Result<GitHubActionsClaims, GitHubActionsError> {
        let header =
            jsonwebtoken::decode_header(token.as_ref()).map_err(GitHubActionsError::Header)?;
        if header.alg != ALGORITHM {
            return Err(GitHubActionsError::Algorithm);
        }
        // Only the server's own GitHub is asked for a key.
        let JsonIssuer { iss } = jsonwebtoken::dangerous::insecure_decode_claims(token.as_ref())
            .map_err(GitHubActionsError::Claims)?;
        if !iss.is(self.issuer.as_ref()) {
            return Err(GitHubActionsError::Issuer(self.issuer.clone()));
        }
        let kid = header.kid.ok_or(GitHubActionsError::KeyId)?;
        let keys = self.keys(now, Some(&kid)).await;
        let key = keys
            .usable(now)
            .and_then(|key_set| key_set.keys.get(&kid))
            .ok_or_else(|| keys.missing())?;
        signed_claims(token, key)?.check(now, console_url)
    }

    /// Whether GitHub's signing keys can be read, so a job's token could be checked now.
    pub async fn read_keys(&self, now: DateTime) -> Result<(), GitHubActionsError> {
        let keys = self.keys(now, None).await;
        keys.usable(now).map(|_| ()).ok_or_else(|| keys.missing())
    }

    /// The repository, or none when GitHub says that it shows no such repository: it is private, or
    /// there is none. A read that fails is an error and says neither.
    ///
    /// `reader` is the user who asks. An answer about a public repository is held for everyone, and
    /// any other for them alone, so its time tells nobody that somebody else asked.
    pub async fn read_repository(
        &self,
        now: DateTime,
        reader: Uuid,
        full_name: &GitHubRepositoryName,
    ) -> Result<Option<GitHubRepositoryRead>, GitHubApiError> {
        let held = self.repositories().get(now, reader, full_name).cloned();
        if let Some(read) = held {
            return Ok(read);
        }
        let read = match self.fetch_repository(full_name).await {
            Ok(repository) => repository
                .try_into()
                .map(Some)
                .map_err(GitHubApiError::RepositoryName),
            Err(GitHubApiError::NotFound) => Ok(None),
            Err(e) => Err(e),
        };
        let answer = read.as_ref().cloned().map_err(|_e| Failed);
        self.repositories().insert(now, reader, full_name, answer);
        read
    }

    /// Whether [`Self::read_repository`] answers without a request to GitHub.
    pub fn holds_repository(
        &self,
        now: DateTime,
        reader: Uuid,
        full_name: &GitHubRepositoryName,
    ) -> bool {
        self.repositories().get(now, reader, full_name).is_some()
    }

    /// Whether GitHub gave the reader no answer lately, and nobody one that is held for the reader,
    /// for a caller that goes on without one.
    /// [`Self::read_repository`] asks again, since somebody who presses a button again wants that.
    pub fn failed_repository(
        &self,
        now: DateTime,
        reader: Uuid,
        full_name: &GitHubRepositoryName,
    ) -> bool {
        self.repositories().failed(now, reader, full_name)
    }

    /// The repository, read as the client. When GitHub refuses the client with a 401, the request is
    /// sent again as nobody, so no read fails because of the client. GitHub can answer a read that
    /// was on its way at that moment with any other status, so that read is sent again too.
    async fn fetch_repository(
        &self,
        full_name: &GitHubRepositoryName,
    ) -> Result<JsonRepository, GitHubApiError> {
        if let Some(client) = &self.client
            && let Some(authorization) = client.authorization()
        {
            let read = self.fetch_repository_as(full_name, authorization).await;
            if matches!(
                read,
                Err(GitHubApiError::Status(StatusCode::UNAUTHORIZED, _))
            ) {
                client.refuse();
            }
            if matches!(read, Ok(_) | Err(GitHubApiError::Request(_)))
                || client.authorization().is_some()
            {
                return read;
            }
        }
        self.fetch_repository_as(full_name, Authorization::Nobody)
            .await
    }

    async fn fetch_repository_as(
        &self,
        full_name: &GitHubRepositoryName,
        authorization: Authorization<'_>,
    ) -> Result<JsonRepository, GitHubApiError> {
        self.api
            .get_following_redirect(
                &["repos", full_name.owner(), full_name.name()],
                authorization,
            )
            .await
    }

    /// The keys to check a token against that names `kid`: those held, or else what GitHub answers
    /// to one request, which every request that came meanwhile waits for.
    async fn keys(&self, now: DateTime, kid: Option<&str>) -> Arc<Keys> {
        let held = self.held_keys();
        if held.settles(now, kid) {
            return held;
        }
        let _asking = self.asking.lock().await;
        let answered = self.held_keys();
        if !Arc::ptr_eq(&held, &answered) {
            return answered;
        }
        let keys = Arc::new(match self.fetch_key_set(now).await {
            Ok(key_set) => Keys {
                key_set: Some(Arc::new(key_set)),
                asked: Some(now),
                failed: None,
            },
            Err(e) => Keys {
                key_set: held.key_set.clone(),
                asked: Some(now),
                failed: Some(Arc::new(e)),
            },
        });
        *self.keys.lock().unwrap_or_else(PoisonError::into_inner) = Arc::clone(&keys);
        keys
    }

    fn held_keys(&self) -> Arc<Keys> {
        Arc::clone(&self.keys.lock().unwrap_or_else(PoisonError::into_inner))
    }

    async fn fetch_key_set(&self, now: DateTime) -> Result<KeySet, GitHubKeySetError> {
        let mut response = self
            .http
            .get(self.key_set_url.clone())
            .send()
            .await
            .map_err(GitHubKeySetError::Request)?;
        if response.status() != StatusCode::OK {
            return Err(GitHubKeySetError::Status(response.status()));
        }
        let held_secs = max_age(response.headers()).clamp(KEY_SET_MIN_SECS, KEY_SET_MAX_SECS);
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(GitHubKeySetError::Request)? {
            if body.len() + chunk.len() > KEY_SET_MAX_BYTES {
                return Err(GitHubKeySetError::TooLarge);
            }
            body.extend_from_slice(&chunk);
        }
        let JsonKeySet { keys } = serde_json::from_slice(&body).map_err(GitHubKeySetError::Json)?;
        let keys: HashMap<_, _> = keys
            .into_iter()
            .filter_map(|key| key.expected()?.signing_key())
            .collect();
        if keys.is_empty() {
            return Err(GitHubKeySetError::NoKey);
        }
        Ok(KeySet {
            keys,
            fetched: now,
            held_secs,
        })
    }

    fn repositories(&self) -> MutexGuard<'_, Repositories> {
        self.repositories
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

/// The client that the server reads repositories as, until GitHub refuses it.
struct Client {
    id: NonEmpty,
    secret: Secret,
    refused: AtomicBool,
    log: Logger,
}

impl Client {
    /// None once GitHub has refused the client.
    fn authorization(&self) -> Option<Authorization<'_>> {
        (!self.refused.load(Ordering::Relaxed))
            .then_some(Authorization::Client(&self.id, &self.secret))
    }

    /// Reads that were on their way at once are all refused, and the first one logs it.
    fn refuse(&self) {
        if !self.refused.swap(true, Ordering::Relaxed) {
            slog::warn!(
                self.log,
                "GitHub refused the client ID and secret of `plus.github`. Until the server restarts, it reads public repositories without them, at a lower rate limit."
            );
        }
    }
}

/// No redirect is followed, so only the issuer says which keys are its own.
fn key_set_client(
    client: ClientBuilder,
    timeout: Duration,
) -> Result<reqwest::Client, GitHubActionsSetupError> {
    client
        .user_agent(USER_AGENT)
        .redirect(redirect::Policy::none())
        .retry(reqwest::retry::never())
        .connect_timeout(KEY_SET_CONNECT_TIMEOUT)
        .timeout(timeout)
        .build()
        .map_err(GitHubActionsSetupError::Reqwest)
}

/// The `max-age` in seconds, or none at all as 0.
fn max_age(headers: &HeaderMap) -> u64 {
    headers
        .get_all(CACHE_CONTROL)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .filter_map(|directive| directive.split_once('='))
        .find(|(name, _)| name.trim().eq_ignore_ascii_case("max-age"))
        .and_then(|(_, seconds)| seconds.trim().parse().ok())
        .unwrap_or_default()
}

/// How far apart 2 times are, whichever came first: requests that wait for each other do not end in
/// the order of their clocks.
fn seconds_between(left: DateTime, right: DateTime) -> u64 {
    left.timestamp().abs_diff(right.timestamp())
}

/// What GitHub's answers have left the server with.
#[derive(Default)]
struct Keys {
    /// The last key set that GitHub gave.
    key_set: Option<Arc<KeySet>>,
    /// When GitHub was last asked, and why that failed, if it did.
    asked: Option<DateTime>,
    failed: Option<Arc<GitHubKeySetError>>,
}

struct KeySet {
    keys: HashMap<String, DecodingKey>,
    fetched: DateTime,
    held_secs: u64,
}

impl Keys {
    /// Whether a token that names `kid` can be judged with no new request to GitHub.
    fn settles(&self, now: DateTime, kid: Option<&str>) -> bool {
        self.usable(now).is_some_and(|key_set| {
            let fresh = seconds_between(now, key_set.fetched) < key_set.held_secs;
            (fresh && kid.is_none_or(|kid| key_set.keys.contains_key(kid)))
                || self
                    .asked
                    .is_some_and(|asked| seconds_between(now, asked) < KEY_SET_RETRY_SECS)
        })
    }

    fn usable(&self, now: DateTime) -> Option<&KeySet> {
        self.key_set
            .as_deref()
            .filter(|key_set| seconds_between(now, key_set.fetched) < KEY_SET_MAX_SECS)
    }

    /// Why there is no key. While GitHub is down, the key may be one that it has published since.
    fn missing(&self) -> GitHubActionsError {
        self.failed
            .clone()
            .map_or(GitHubActionsError::UnknownKey, GitHubActionsError::KeySet)
    }
}

/// The claims of a token that `key` signed, which nothing has checked yet.
fn signed_claims(token: &Jwt, key: &DecodingKey) -> Result<JsonClaims, GitHubActionsError> {
    // `JsonClaims::check` has the clock of the server, which this library does not take.
    let mut validation = Validation::new(ALGORITHM);
    validation.required_spec_claims.clear();
    validation.validate_exp = false;
    validation.validate_aud = false;
    jsonwebtoken::decode(token.as_ref(), key, &validation)
        .map(|token| token.claims)
        .map_err(|e| {
            if matches!(e.kind(), ErrorKind::InvalidSignature) {
                GitHubActionsError::Signature
            } else if matches!(e.kind(), ErrorKind::Json(_)) {
                GitHubActionsError::Claims(e)
            } else {
                GitHubActionsError::Header(e)
            }
        })
}

/// The answers about the repositories that were read last.
#[derive(Default)]
struct Repositories(HashMap<RepositoryAsked, RepositoryAnswer>);

/// What an answer is held for.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct RepositoryAsked {
    /// The name in lowercase, since GitHub reads it in any case.
    full_name: String,
    /// The one user whom the answer is held for, or `None` for everyone.
    reader: Option<Uuid>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct RepositoryAnswer {
    /// None for a 404.
    read: Result<Option<GitHubRepositoryRead>, Failed>,
    at: DateTime,
}

/// GitHub gave no answer about the repository.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Failed;

impl Repositories {
    fn get(
        &self,
        now: DateTime,
        reader: Uuid,
        full_name: &GitHubRepositoryName,
    ) -> Option<&Option<GitHubRepositoryRead>> {
        [None, Some(reader)].into_iter().find_map(|reader| {
            self.0
                .get(&RepositoryAsked::new(full_name, reader))
                .filter(|answer| seconds_between(now, answer.at) < REPOSITORY_SECS)
                .and_then(|answer| answer.read.as_ref().ok())
        })
    }

    fn failed(&self, now: DateTime, reader: Uuid, full_name: &GitHubRepositoryName) -> bool {
        // An answer about a public repository is held for everyone, beside the failure
        self.get(now, reader, full_name).is_none()
            && self
                .0
                .get(&RepositoryAsked::new(full_name, Some(reader)))
                .is_some_and(|answer| {
                    answer.read.is_err() && seconds_between(now, answer.at) < FAILURE_SECS
                })
    }

    fn insert(
        &mut self,
        now: DateTime,
        reader: Uuid,
        full_name: &GitHubRepositoryName,
        read: Result<Option<GitHubRepositoryRead>, Failed>,
    ) {
        let is_public = matches!(&read, Ok(Some(read)) if !read.private);
        let key = RepositoryAsked::new(full_name, (!is_public).then_some(reader));
        if self.0.len() >= REPOSITORIES_MAX && !self.0.contains_key(&key) {
            let oldest = self
                .0
                .iter()
                .min_by_key(|(_, answer)| answer.at.timestamp());
            if let Some(oldest) = oldest.map(|(key, _)| key.clone()) {
                self.0.remove(&oldest);
            }
        }
        self.0.insert(key, RepositoryAnswer { read, at: now });
    }
}

impl RepositoryAsked {
    fn new(full_name: &GitHubRepositoryName, reader: Option<Uuid>) -> Self {
        Self {
            full_name: full_name.to_string().to_ascii_lowercase(),
            reader,
        }
    }
}

/// A value of the type expected, or any other.
#[derive(Deserialize)]
#[serde(untagged)]
enum Lenient<T> {
    Expected(T),
    Other(IgnoredAny),
}

impl<T> Lenient<T> {
    fn expected(self) -> Option<T> {
        match self {
            Self::Expected(value) => Some(value),
            Self::Other(_) => None,
        }
    }
}

impl Lenient<String> {
    fn is(&self, expected: &str) -> bool {
        matches!(self, Self::Expected(value) if value == expected)
    }
}

#[derive(Deserialize)]
struct JsonKeySet {
    keys: Vec<Lenient<JsonKey>>,
}

/// The parts of a key that say whether it signs tokens.
#[derive(Deserialize)]
struct JsonKey {
    kid: String,
    kty: String,
    alg: Option<String>,
    #[serde(rename = "use")]
    usage: Option<String>,
    n: String,
    e: String,
}

impl JsonKey {
    /// The key by its ID, if it is an RSA key for the server's one algorithm.
    fn signing_key(self) -> Option<(String, DecodingKey)> {
        let Self {
            kid,
            kty,
            alg,
            usage,
            n,
            e,
        } = self;
        let modulus = URL_SAFE_NO_PAD.decode(&n).ok()?;
        (kty == "RSA"
            && alg.is_none_or(|alg| alg == "RS256")
            && usage.is_none_or(|usage| usage == "sig")
            && bits(&modulus) >= KEY_MIN_BITS)
            .then(|| DecodingKey::from_rsa_components(&n, &e).ok())
            .flatten()
            .map(|key| (kid, key))
    }
}

/// The length of a big-endian number in bits.
fn bits(number: &[u8]) -> usize {
    let zeros = number.iter().take_while(|byte| **byte == 0).count();
    number.get(zeros).map_or(0, |first| {
        (number.len() - zeros) * 8 - usize::try_from(first.leading_zeros()).unwrap_or(0)
    })
}

#[derive(Deserialize)]
struct JsonIssuer {
    iss: Lenient<String>,
}

#[derive(Deserialize)]
struct JsonClaims {
    aud: Lenient<String>,
    exp: i64,
    iat: i64,
    nbf: Option<i64>,
    repository: GitHubRepositoryName,
    #[serde(deserialize_with = "digits")]
    repository_id: GitHubRepositoryId,
    #[serde(deserialize_with = "digits")]
    repository_owner_id: GitHubOwnerId,
    event_name: NonEmpty,
    #[serde(rename = "ref")]
    git_ref: NonEmpty,
}

impl JsonClaims {
    fn check(
        self,
        now: DateTime,
        console_url: &Url,
    ) -> Result<GitHubActionsClaims, GitHubActionsError> {
        let Self {
            aud,
            exp,
            iat,
            nbf,
            repository,
            repository_id,
            repository_owner_id,
            event_name,
            git_ref,
        } = self;
        let audience = github_actions_audience(console_url);
        // Every URL that has no origin has the same text for one.
        if matches!(console_url.origin(), Origin::Opaque(_)) || !aud.is(&audience) {
            return Err(GitHubActionsError::Audience(audience));
        }
        let now = now.timestamp();
        if exp.saturating_add(LEEWAY_SECS) <= now {
            return Err(GitHubActionsError::Expired);
        }
        if [Some(iat), nbf]
            .into_iter()
            .flatten()
            .any(|start| start > now + LEEWAY_SECS)
        {
            return Err(GitHubActionsError::NotYetValid);
        }
        Ok(GitHubActionsClaims {
            repository_id,
            owner_id: repository_owner_id,
            repository,
            event_name,
            git_ref,
        })
    }
}

/// An ID that is a string of digits, as GitHub writes each one in a token.
fn digits<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: TryFrom<u64, Error = ValidError>,
{
    let id = String::deserialize(deserializer)?;
    // The parse alone takes a leading plus sign.
    if !id.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(D::Error::custom("an ID is a string of digits"));
    }
    let id: u64 = id.parse().map_err(D::Error::custom)?;
    id.try_into().map_err(D::Error::custom)
}

#[derive(Deserialize)]
struct JsonRepository {
    id: GitHubRepositoryId,
    owner: JsonOwner,
    name: String,
    private: bool,
    parent: Option<JsonParent>,
}

#[derive(Deserialize)]
struct JsonParent {
    owner: JsonOwner,
    name: String,
}

impl TryFrom<JsonRepository> for GitHubRepositoryRead {
    type Error = ValidError;

    fn try_from(repository: JsonRepository) -> Result<Self, Self::Error> {
        let JsonRepository {
            id,
            owner,
            name,
            private,
            parent,
        } = repository;
        Ok(Self {
            id,
            owner_id: owner.id,
            full_name: GitHubRepositoryName::new(&owner.login, &name)?,
            private,
            parent: parent
                .map(|JsonParent { owner, name }| GitHubRepositoryName::new(&owner.login, &name))
                .transpose()?,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::{
        fmt::{self, Write as _},
        sync::{Arc, Mutex},
        time::Duration,
    };

    use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
    use bencher_valid::{DateTime, GitHubRepositoryName, Jwt};
    use jsonwebtoken::{Algorithm, EncodingKey, Header};
    use reqwest::StatusCode;
    use serde_json::{Value, json};
    use slog::{KV as _, Logger};
    use tokio::task::JoinSet;
    use url::Url;
    use uuid::Uuid;

    use super::{
        GitHubActions, GitHubActionsClaims, GitHubActionsError, GitHubKeySetError,
        GitHubRepositoryRead, Repositories,
    };
    use crate::{
        GitHubApiError, GitHubHost,
        test_server::{
            Answer, HOLD, Issuer, Server, install_crypto_provider, job_claims, key_set, run_out,
        },
    };

    const CONSOLE: &str = "https://bencher.dev";
    const AUDIENCE: &str = "https://bencher.dev/bencher-ci";
    const MINUTE: i64 = 60;
    const HOUR: i64 = 60 * MINUTE;
    const DAY: i64 = 24 * HOUR;
    /// Nothing listens there, so a request to it fails at once.
    const REFUSED: &str = "http://127.0.0.1:1";
    const TIMEOUT: Duration = Duration::from_secs(5);
    const CLIENT_ID: &str = "Iv1.0123456789abcdef";
    const CLIENT_SECRET: &str = "client-secret";
    /// The client as a request names it.
    const CLIENT: Option<&str> = Some("Basic SXYxLjAxMjM0NTY3ODlhYmNkZWY6Y2xpZW50LXNlY3JldA==");

    fn github_com(base: &Url) -> GitHubActions {
        install_crypto_provider();
        GitHubActions::new_plain_http(GitHubHost::default())
            .unwrap()
            .with_base_url(base.clone())
    }

    /// GitHub Actions that reads repositories as the client, with what it logs.
    fn as_client(base: &Url) -> (GitHubActions, Lines) {
        let lines = Lines::default();
        let actions = github_com(base).with_client(
            CLIENT_ID.parse().unwrap(),
            CLIENT_SECRET.parse().unwrap(),
            Logger::root(lines.clone(), slog::o!()),
        );
        (actions, lines)
    }

    /// Every line logged, with its key-value pairs.
    #[derive(Clone, Default)]
    struct Lines(Arc<Mutex<Vec<String>>>);

    impl slog::Drain for Lines {
        type Ok = ();
        type Err = slog::Never;

        fn log(
            &self,
            record: &slog::Record<'_>,
            values: &slog::OwnedKVList,
        ) -> Result<(), slog::Never> {
            self.keep(record, values);
            Ok(())
        }
    }

    impl Lines {
        async fn until_logged(&self) {
            tokio::time::timeout(Duration::from_secs(10), async {
                while self.0.lock().unwrap().is_empty() {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .expect("nothing was logged");
        }

        fn keep(&self, record: &slog::Record<'_>, values: &slog::OwnedKVList) {
            let mut line = Line(format!("{} {}", record.level(), record.msg()));
            record.kv().serialize(record, &mut line).unwrap();
            values.serialize(record, &mut line).unwrap();
            self.0.lock().unwrap().push(line.0);
        }
    }

    struct Line(String);

    impl slog::Serializer for Line {
        fn emit_arguments(&mut self, key: slog::Key, val: &fmt::Arguments<'_>) -> slog::Result {
            write!(self.0, " {key}={val}").map_err(slog::Error::Fmt)
        }
    }

    /// What `request` ends in, once its wait for an answer that `server` holds has run out.
    async fn wait_out<T>(server: &Server, held: bool, request: impl Future<Output = T>) -> T {
        /// Shorter than 2 waits.
        const GIVEN_UP: Duration = Duration::from_secs(9);
        let (outcome, ()) = tokio::join!(tokio::time::timeout(GIVEN_UP, request), async {
            if held {
                server.until_held().await;
                run_out(TIMEOUT).await;
            }
        });
        outcome.expect("The request waited on GitHub past its timeout")
    }

    fn console_url() -> Url {
        "https://bencher.dev/console?tab=1".parse().unwrap()
    }

    /// `seconds` after the test's start.
    fn at(seconds: i64) -> DateTime {
        DateTime::try_from(DateTime::TEST.timestamp() + seconds).unwrap()
    }

    /// A token's claims at `now`, with each of `changes` in place of its own claim, or without the
    /// claim for a null.
    fn claims(now: DateTime, changes: &[(&str, Value)]) -> Value {
        let mut claims = job_claims(
            &GitHubHost::default().actions_issuer().unwrap(),
            CONSOLE,
            now,
        );
        for (claim, value) in changes {
            if value.is_null() {
                claims.as_object_mut().unwrap().remove(*claim);
            } else {
                claims[claim] = value.clone();
            }
        }
        claims
    }

    async fn verify(
        actions: &GitHubActions,
        now: DateTime,
        token: &Jwt,
    ) -> Result<GitHubActionsClaims, GitHubActionsError> {
        actions.verify(now, &console_url(), token).await
    }

    /// Verify a fresh token of `issuer` at `now`.
    async fn verify_fresh(
        actions: &GitHubActions,
        now: DateTime,
        issuer: &Issuer,
    ) -> Result<GitHubActionsClaims, GitHubActionsError> {
        verify(actions, now, &issuer.token(&claims(now, &[]))).await
    }

    /// The check that refused the token, or `Ok`.
    fn check(verified: &Result<GitHubActionsClaims, GitHubActionsError>) -> &'static str {
        match verified {
            Ok(_) => "Ok",
            Err(GitHubActionsError::Header(_)) => "Header",
            Err(GitHubActionsError::Algorithm) => "Algorithm",
            Err(GitHubActionsError::Issuer(_)) => "Issuer",
            Err(GitHubActionsError::KeyId) => "KeyId",
            Err(GitHubActionsError::UnknownKey) => "UnknownKey",
            Err(GitHubActionsError::KeySet(_)) => "KeySet",
            Err(GitHubActionsError::Signature) => "Signature",
            Err(GitHubActionsError::Claims(_)) => "Claims",
            Err(GitHubActionsError::Audience(_)) => "Audience",
            Err(GitHubActionsError::Expired) => "Expired",
            Err(GitHubActionsError::NotYetValid) => "NotYetValid",
        }
    }

    /// A token with a header that no library writes, and a signature that is only there.
    fn forged(header: &Value, claims: &Value) -> Jwt {
        let part = |value: &Value| URL_SAFE_NO_PAD.encode(value.to_string());
        format!("{}.{}.c2lnbmF0dXJl", part(header), part(claims))
            .parse()
            .unwrap()
    }

    fn answer((status, body): (u16, String), headers: Vec<(&'static str, String)>) -> Answer {
        (status, headers, body)
    }

    // Kills reading any claim from another, asking for the keys anywhere but at the issuer's own
    // path, asking again for a key that is held, and needing the `sub`, which a repository can
    // change, or the `nbf`.
    #[tokio::test]
    async fn a_token_that_passes_every_check_gives_its_claims() {
        let issuer = Issuer::new("key");
        let server = Server::start(vec![key_set(&[issuer.jwk()])]).await;
        let actions = github_com(&server.base());

        let verified = verify_fresh(&actions, at(0), &issuer).await.unwrap();

        assert_eq!(
            verified,
            GitHubActionsClaims {
                repository_id: 1_296_269.try_into().unwrap(),
                owner_id: 583_231.try_into().unwrap(),
                repository: "octo-cat/hello-world".parse().unwrap(),
                event_name: "push".parse().unwrap(),
                git_ref: "refs/heads/main".parse().unwrap(),
            }
        );
        for changes in [
            [("sub", Value::Null), ("nbf", Value::Null)],
            [
                ("sub", json!("repo:custom")),
                ("ref", json!("refs/pull/2/merge")),
            ],
        ] {
            let token = issuer.token(&claims(at(0), &changes));
            verify(&actions, at(0), &token).await.unwrap();
        }
        let [request] = server.received().await.try_into().ok().unwrap();
        assert_eq!(
            request.request_line(),
            "GET /github/.well-known/jwks HTTP/1.1"
        );
    }

    // Each token breaks one rule. The key set is held, so a refusal never comes from GitHub.
    // Kills dropping any of the rules, a check of any claim before the signature, a loose match of
    // the issuer or the audience, and taking an ID that is not a string of digits.
    #[tokio::test]
    async fn a_token_that_breaks_one_rule_is_refused_for_it() {
        let issuer = Issuer::new("key");
        let forger = Issuer::new("key");
        let server = Server::start(vec![key_set(&[issuer.jwk()])]).await;
        let actions = github_com(&server.base());
        verify_fresh(&actions, at(0), &issuer).await.unwrap();
        let now = at(0).timestamp();

        for (claim, value, expected) in [
            (
                "iss",
                json!("https://token.actions.githubusercontent.com/"),
                "Issuer",
            ),
            (
                "iss",
                json!("https://token.actions.githubusercontent.com/acme"),
                "Issuer",
            ),
            (
                "iss",
                json!("http://token.actions.githubusercontent.com"),
                "Issuer",
            ),
            (
                "iss",
                json!("https://Token.actions.githubusercontent.com"),
                "Issuer",
            ),
            ("iss", json!("https://github.com/_services/token"), "Issuer"),
            (
                "iss",
                json!(["https://token.actions.githubusercontent.com"]),
                "Issuer",
            ),
            ("iss", Value::Null, "Claims"),
            ("aud", json!("https://bencher.dev"), "Audience"),
            ("aud", json!("https://bencher.dev/"), "Audience"),
            ("aud", json!("https://bencher.dev/bencher-ci/"), "Audience"),
            ("aud", json!("https://bencher.dev/other"), "Audience"),
            ("aud", json!("http://bencher.dev/bencher-ci"), "Audience"),
            ("aud", json!("https://Bencher.dev/bencher-ci"), "Audience"),
            (
                "aud",
                json!("https://bencher.dev:8443/bencher-ci"),
                "Audience",
            ),
            (
                "aud",
                json!("https://dev.bencher.dev/bencher-ci"),
                "Audience",
            ),
            ("aud", json!("https://github.com/octo-cat"), "Audience"),
            ("aud", json!([AUDIENCE]), "Audience"),
            (
                "aud",
                json!([AUDIENCE, "https://github.com/octo-cat"]),
                "Audience",
            ),
            ("aud", Value::Null, "Claims"),
            ("exp", json!(now - 59), "Ok"),
            ("exp", json!(now - 60), "Expired"),
            ("exp", json!(i64::MIN), "Expired"),
            ("exp", json!((now + 300).to_string()), "Claims"),
            ("exp", Value::Null, "Claims"),
            ("iat", json!(now + 60), "Ok"),
            ("iat", json!(now + 61), "NotYetValid"),
            ("iat", json!(i64::MAX), "NotYetValid"),
            ("iat", Value::Null, "Claims"),
            ("nbf", json!(now + 60), "Ok"),
            ("nbf", json!(now + 61), "NotYetValid"),
            ("nbf", json!("soon"), "Claims"),
            ("repository", json!("hello-world"), "Claims"),
            ("repository", Value::Null, "Claims"),
            ("repository_id", json!(1_296_269), "Claims"),
            ("repository_id", json!("0"), "Claims"),
            ("repository_id", json!("-1"), "Claims"),
            ("repository_id", json!("+1296269"), "Claims"),
            ("repository_id", Value::Null, "Claims"),
            ("repository_owner_id", json!(583_231), "Claims"),
            ("repository_owner_id", json!("octo-cat"), "Claims"),
            ("repository_owner_id", Value::Null, "Claims"),
            ("event_name", Value::Null, "Claims"),
            ("event_name", json!(""), "Claims"),
            ("ref", Value::Null, "Claims"),
        ] {
            let claims = claims(at(0), &[(claim, value.clone())]);
            let verified = verify(&actions, at(0), &issuer.token(&claims)).await;
            assert_eq!(check(&verified), expected, "{claim}: {value}");
            // The same claims under a key that GitHub does not publish: only the issuer is read
            // from a token before its signature.
            let expected = if claim == "iss" {
                expected
            } else {
                "Signature"
            };
            let verified = verify(&actions, at(0), &forger.token(&claims)).await;
            assert_eq!(check(&verified), expected, "forged {claim}: {value}");
        }
        server.received().await;
    }

    // Kills an algorithm taken from the token, so the public key read as an HMAC secret, no
    // signature at all, or another RSA signature by the same key; a key taken from the token or
    // from where it points; trying every key for a token that names none, for one that names a key
    // GitHub does not publish, or for one that names a published key and is signed with another; and
    // a header extension that nothing here understands.
    #[tokio::test]
    async fn the_header_chooses_neither_the_algorithm_nor_the_key() {
        let issuer = Issuer::new("key");
        let forger = Issuer::new("key");
        let other = Issuer::new("other");
        let server = Server::start(vec![key_set(&[issuer.jwk(), other.jwk()])]).await;
        let actions = github_com(&server.base());
        verify_fresh(&actions, at(0), &issuer).await.unwrap();
        let claims = claims(at(0), &[]);

        for alg in ["none", "None", "HS1"] {
            let token = forged(&json!({ "alg": alg, "typ": "JWT", "kid": "key" }), &claims);
            let verified = verify(&actions, at(0), &token).await;
            assert_eq!(check(&verified), "Header", "{alg}");
        }

        let jwk = issuer.jwk();
        let modulus = jwk["n"].as_str().unwrap();
        for secret in [
            issuer.public(),
            modulus.as_bytes(),
            &URL_SAFE_NO_PAD.decode(modulus).unwrap(),
        ] {
            let header = Header {
                alg: Algorithm::HS256,
                ..issuer.header()
            };
            let token =
                jsonwebtoken::encode(&header, &claims, &EncodingKey::from_secret(secret).unwrap())
                    .unwrap()
                    .parse()
                    .unwrap();
            let verified = verify(&actions, at(0), &token).await;
            assert_eq!(check(&verified), "Algorithm");
        }
        for alg in [Algorithm::RS384, Algorithm::RS512, Algorithm::PS256] {
            let header = Header {
                alg,
                ..issuer.header()
            };
            let verified =
                verify(&actions, at(0), &issuer.token_with_header(&header, &claims)).await;
            assert_eq!(check(&verified), "Algorithm", "{alg:?}");
        }

        let own_key = Header {
            jwk: Some(serde_json::from_value(forger.jwk()).unwrap()),
            jku: Some(format!("{}/elsewhere", server.base())),
            x5u: Some(format!("{}/elsewhere", server.base())),
            x5c: Some(vec!["Y2VydGlmaWNhdGU=".to_owned()]),
            ..forger.header()
        };
        let verified = verify(
            &actions,
            at(0),
            &forger.token_with_header(&own_key, &claims),
        )
        .await;
        assert_eq!(check(&verified), "Signature");
        let verified = verify(
            &actions,
            at(0),
            &issuer.token_with_header(
                &Header {
                    jwk: own_key.jwk.clone(),
                    ..issuer.header()
                },
                &claims,
            ),
        )
        .await;
        assert_eq!(check(&verified), "Ok");

        let critical = Header {
            crit: Some(vec!["exp".to_owned()]),
            ..issuer.header()
        };
        let token = issuer.token_with_header(&critical, &claims);
        assert_eq!(check(&verify(&actions, at(0), &token).await), "Header");

        for (kid, expected) in [
            (None, "KeyId"),
            (Some("KEY"), "UnknownKey"),
            (Some("other"), "Signature"),
        ] {
            let header = Header {
                kid: kid.map(ToOwned::to_owned),
                ..issuer.header()
            };
            let verified =
                verify(&actions, at(0), &issuer.token_with_header(&header, &claims)).await;
            assert_eq!(check(&verified), expected, "{kid:?}");
        }
        server.received().await;
    }

    // Kills a request to GitHub for a token of another issuer, of another algorithm, or that names
    // no key: GitHub cannot be reached here, and each is still refused for its own rule.
    #[tokio::test]
    async fn a_token_refused_before_its_key_sends_no_request() {
        let actions = github_com(&REFUSED.parse().unwrap());
        let issuer = Issuer::new("key");
        let claims_of = |issuer: &str| claims(at(0), &[("iss", json!(issuer))]);
        let genuine = claims(at(0), &[]);

        for (token, expected) in [
            (issuer.token(&claims_of("https://gitlab.com")), "Issuer"),
            (
                issuer.token_with_header(
                    &Header {
                        alg: Algorithm::RS512,
                        ..issuer.header()
                    },
                    &genuine,
                ),
                "Algorithm",
            ),
            (
                issuer.token_with_header(
                    &Header {
                        kid: None,
                        ..issuer.header()
                    },
                    &genuine,
                ),
                "KeyId",
            ),
            (issuer.token(&genuine), "KeySet"),
        ] {
            assert_eq!(check(&verify(&actions, at(0), &token).await), expected);
        }
    }

    // Kills a refusal of the audience that does not say which one the server takes, or that repeats
    // the token's own, and a refusal of the issuer that does not name the one the server trusts.
    #[tokio::test]
    async fn a_refusal_names_the_audience_and_the_issuer_of_the_server() {
        let issuer = Issuer::new("key");
        let server = Server::start(vec![key_set(&[issuer.jwk()])]).await;
        let actions = github_com(&server.base());

        for (claim, expected) in [
            ("aud", AUDIENCE),
            ("iss", "https://token.actions.githubusercontent.com"),
        ] {
            let token = issuer.token(&claims(
                at(0),
                &[(claim, json!("https://elsewhere.example"))],
            ));
            let message = verify(&actions, at(0), &token)
                .await
                .unwrap_err()
                .to_string();
            assert!(message.contains(expected), "{message}");
            assert!(!message.contains("elsewhere"), "{message}");
        }
        server.received().await;
    }

    // Kills an audience that keeps the console URL's path, drops its port, or that a console URL
    // with no origin turns into the text `null`.
    #[tokio::test]
    async fn the_audience_is_a_path_of_the_console() {
        let issuer = Issuer::new("key");
        let server = Server::start(vec![key_set(&[issuer.jwk()])]).await;
        let actions = github_com(&server.base());

        for (console_url, audience, expected) in [
            (
                "http://localhost:3000",
                "http://localhost:3000/bencher-ci",
                "Ok",
            ),
            (
                "https://Bencher.example:443/",
                "https://bencher.example/bencher-ci",
                "Ok",
            ),
            (
                "https://bencher.example:8443/a/b",
                "https://bencher.example:8443/bencher-ci",
                "Ok",
            ),
            (
                "https://bencher.example:8443",
                "https://bencher.example/bencher-ci",
                "Audience",
            ),
            ("data:text/plain,console", "null/bencher-ci", "Audience"),
        ] {
            let token = issuer.token(&claims(at(0), &[("aud", json!(audience))]));
            let verified = actions
                .verify(at(0), &console_url.parse().unwrap(), &token)
                .await;
            assert_eq!(check(&verified), expected, "{console_url}");
        }
        server.received().await;
    }

    // Kills a GitHub Enterprise Server whose keys come from anywhere but its own issuer, or that
    // takes a token of github.com.
    #[tokio::test]
    async fn github_enterprise_server_signs_for_itself() {
        let issuer = Issuer::new("key");
        let server = Server::start(vec![key_set(&[issuer.jwk()])]).await;
        install_crypto_provider();
        let actions = GitHubActions::new(GitHubHost::new(server.base())).unwrap();
        let own = format!("{}/_services/token", server.base());

        let token = issuer.token(&claims(at(0), &[("iss", json!(own))]));
        assert_eq!(check(&verify(&actions, at(0), &token).await), "Ok");
        let github_com = issuer.token(&claims(at(0), &[]));
        assert_eq!(check(&verify(&actions, at(0), &github_com).await), "Issuer");

        let [request] = server.received().await.try_into().ok().unwrap();
        assert_eq!(
            request.request_line(),
            "GET /github/_services/token/.well-known/jwks HTTP/1.1"
        );
    }

    // Each entry of the key set but the first two differs from a key that can be used in one
    // respect, and the signature is good every time.
    // Kills taking a key of another type, algorithm, or use, one of fewer than 2,048 bits by the
    // count of its bytes, and a whole set refused for one entry that cannot be read.
    #[tokio::test]
    async fn only_an_rsa_signing_key_of_2048_bits_is_used() {
        let issuer = Issuer::new("key");
        let other = Issuer::new("other").jwk();
        let modulus = URL_SAFE_NO_PAD
            .decode(issuer.jwk()["n"].as_str().unwrap())
            .unwrap();
        assert_eq!(modulus.len(), 256);
        let mut short = modulus.clone();
        short[0] = 0x7f;
        let mut padded = vec![0];
        padded.extend(&short);

        for (field, value, expected) in [
            ("alg", Value::Null, "Ok"),
            ("use", Value::Null, "Ok"),
            ("kty", json!("EC"), "UnknownKey"),
            ("kty", Value::Null, "UnknownKey"),
            ("alg", json!("RS512"), "UnknownKey"),
            ("alg", json!("PS256"), "UnknownKey"),
            ("use", json!("enc"), "UnknownKey"),
            ("kid", Value::Null, "UnknownKey"),
            ("kid", json!(1), "UnknownKey"),
            ("n", json!(URL_SAFE_NO_PAD.encode(&short)), "UnknownKey"),
            ("n", json!(URL_SAFE_NO_PAD.encode(&padded)), "UnknownKey"),
            ("n", json!("not base64"), "UnknownKey"),
            ("n", Value::Null, "UnknownKey"),
            ("e", Value::Null, "UnknownKey"),
        ] {
            let mut jwk = issuer.jwk();
            if value.is_null() {
                jwk.as_object_mut().unwrap().remove(field);
            } else {
                jwk[field] = value.clone();
            }
            let server = Server::start(vec![key_set(&[json!("entry"), jwk, other.clone()])]).await;
            let actions = github_com(&server.base());

            let verified = verify_fresh(&actions, at(0), &issuer).await;

            assert_eq!(check(&verified), expected, "{field}: {value}");
            server.received().await;
        }
    }

    // Kills a new key that is never fetched, one that every token fetches again, so anyone could
    // make the server send requests to GitHub, and a minute that starts at any but the last fetch.
    #[tokio::test]
    async fn an_unknown_key_is_asked_for_once_a_minute() {
        let old = Issuer::new("old");
        let new = Issuer::new("new");
        let server = Server::start(vec![
            key_set(&[old.jwk()]),
            key_set(&[old.jwk()]),
            key_set(&[old.jwk(), new.jwk()]),
        ])
        .await;
        let actions = github_com(&server.base());

        for (seconds, issuer, expected) in [
            (0, &old, "Ok"),
            (1, &new, "UnknownKey"),
            (59, &new, "UnknownKey"),
            // The second request.
            (60, &new, "UnknownKey"),
            (119, &new, "UnknownKey"),
            (119, &old, "Ok"),
            // The third.
            (120, &new, "Ok"),
            (120, &old, "Ok"),
        ] {
            let verified = verify_fresh(&actions, at(seconds), issuer).await;
            assert_eq!(check(&verified), expected, "{seconds}");
        }
        server.received().await;
    }

    // Kills a fetch for each request that finds no key: one waits for GitHub, and its answer, good
    // or bad, serves every request that came meanwhile.
    #[tokio::test]
    async fn requests_at_once_share_one_fetch() {
        const REQUESTS: usize = 50;
        let issuer = Issuer::new("key");
        for (status, expected) in [(200, "Ok"), (500, "KeySet")] {
            let (_, body) = key_set(&[issuer.jwk()]);
            let server =
                Server::start_with_headers(vec![(status, vec![(HOLD, String::new())], body)]).await;
            let actions = Arc::new(github_com(&server.base()));
            let token = issuer.token(&claims(at(0), &[]));
            let mut requests = JoinSet::new();
            for _ in 0..REQUESTS {
                let (actions, token) = (Arc::clone(&actions), token.clone());
                requests.spawn(async move { verify(&actions, at(0), &token).await });
            }

            server.until_held().await;
            server.release();
            let verified = requests.join_all().await;

            assert_eq!(verified.len(), REQUESTS);
            for verified in &verified {
                assert_eq!(check(verified), expected);
                // A second fetch would find nothing that listens, and fail another way.
                if let Err(GitHubActionsError::KeySet(error)) = verified {
                    assert!(matches!(**error, GitHubKeySetError::Status(_)), "{error}");
                }
            }
            server.received().await;
        }
    }

    // Kills old keys that stop at their `max-age` while GitHub is down, or that never stop.
    #[tokio::test]
    async fn keys_outlive_an_outage_for_a_day() {
        let issuer = Issuer::new("key");
        let mut answers = vec![key_set(&[issuer.jwk()])];
        // One for each time below, since the keys are never fresh.
        answers.extend(vec![(503, String::new()); 6]);
        let server = Server::start(answers).await;
        let actions = github_com(&server.base());
        verify_fresh(&actions, at(0), &issuer).await.unwrap();

        for (seconds, expected) in [
            (HOUR, "Ok"),
            (23 * HOUR, "Ok"),
            (DAY - 1, "Ok"),
            (DAY, "KeySet"),
            (25 * HOUR, "KeySet"),
        ] {
            let verified = verify_fresh(&actions, at(seconds), &issuer).await;
            assert_eq!(check(&verified), expected, "{seconds}");
        }
        // Whether the token's key is a new one or no key at all, only GitHub can say.
        let unknown = Issuer::new("unknown");
        let verified = verify_fresh(&actions, at(23 * HOUR + MINUTE), &unknown).await;
        assert_eq!(check(&verified), "KeySet");
        server.received().await;
    }

    // Kills a server that says it can check tokens while it holds no key, that says it cannot while
    // the keys it holds still work, or that asks GitHub for keys it holds.
    #[tokio::test]
    async fn the_keys_can_be_read_while_a_token_could_be_checked() {
        let issuer = Issuer::new("key");
        let server = Server::start(vec![
            (503, String::new()),
            key_set(&[issuer.jwk()]),
            (503, String::new()),
            (503, String::new()),
        ])
        .await;
        let actions = github_com(&server.base());

        let error = actions.read_keys(at(0)).await.unwrap_err();
        assert!(matches!(error, GitHubActionsError::KeySet(_)), "{error}");
        actions.read_keys(at(1)).await.unwrap();
        assert_eq!(check(&verify_fresh(&actions, at(2), &issuer).await), "Ok");
        actions.read_keys(at(3)).await.unwrap();
        actions.read_keys(at(HOUR)).await.unwrap();
        let error = actions.read_keys(at(1 + DAY)).await.unwrap_err();
        assert!(matches!(error, GitHubActionsError::KeySet(_)), "{error}");
        server.received().await;
    }

    // Kills an outage that sends a request for every token while the old keys still work, one that
    // is over only after the old keys are, and a first fetch that is not tried again at once.
    #[tokio::test]
    async fn an_outage_ends_with_the_next_fetch() {
        let old = Issuer::new("old");
        let new = Issuer::new("new");
        let down = || (503, String::new());
        let server = Server::start(vec![
            down(),
            key_set(&[old.jwk()]),
            down(),
            key_set(&[new.jwk()]),
        ])
        .await;
        let actions = github_com(&server.base());

        for (seconds, issuer, expected) in [
            // The first 2 requests.
            (0, &old, "KeySet"),
            (1, &old, "Ok"),
            // The third.
            (HOUR, &old, "Ok"),
            (HOUR + 59, &old, "Ok"),
            // The fourth.
            (HOUR + 60, &new, "Ok"),
            (HOUR + 60, &old, "UnknownKey"),
        ] {
            let verified = verify_fresh(&actions, at(seconds), issuer).await;
            assert_eq!(check(&verified), expected, "{seconds}");
        }
        server.received().await;
    }

    // Kills keys held for any time but their `max-age`, or for less than 5 minutes or more than a
    // day, and an `s-maxage` read as the `max-age`.
    #[tokio::test]
    async fn keys_are_held_for_their_max_age() {
        let issuer = Issuer::new("key");
        let gone = Issuer::new("gone");
        for (cache_control, held) in [
            (None, 5 * MINUTE),
            (Some("no-cache"), 5 * MINUTE),
            (Some("max-age=1"), 5 * MINUTE),
            (Some("max-age=soon"), 5 * MINUTE),
            (Some("max-age=3600"), HOUR),
            (Some("public, s-maxage=900, Max-Age=600"), 10 * MINUTE),
            (Some("max-age=604800"), DAY),
        ] {
            let headers = cache_control
                .map(|value| ("cache-control", value.to_owned()))
                .into_iter()
                .collect();
            let server = Server::start_with_headers(vec![
                answer(key_set(&[issuer.jwk()]), headers),
                answer(key_set(&[gone.jwk()]), Vec::new()),
            ])
            .await;
            let actions = github_com(&server.base());

            for (seconds, expected) in [(0, "Ok"), (held - 1, "Ok"), (held, "UnknownKey")] {
                let verified = verify_fresh(&actions, at(seconds), &issuer).await;
                assert_eq!(check(&verified), expected, "{cache_control:?} at {seconds}");
            }
            server.received().await;
        }
    }

    // Kills an old key that is kept when GitHub publishes another under its ID.
    #[tokio::test]
    async fn a_new_key_replaces_the_one_held_under_its_id() {
        let old = Issuer::new("key");
        let new = Issuer::new("key");
        let server = Server::start(vec![key_set(&[old.jwk()]), key_set(&[new.jwk()])]).await;
        let actions = github_com(&server.base());

        for (seconds, issuer, expected) in [
            (0, &old, "Ok"),
            (HOUR, &new, "Ok"),
            (HOUR, &old, "Signature"),
        ] {
            let verified = verify_fresh(&actions, at(seconds), issuer).await;
            assert_eq!(check(&verified), expected, "{seconds}");
        }
        server.received().await;
    }

    // Kills following a redirect, reading a body of any size, waiting without an end, and taking an
    // answer that is no key set, or that holds no key, in place of keys.
    #[tokio::test]
    async fn an_answer_that_is_no_key_set_is_an_outage() {
        const BODY_MAX: usize = 64 * 1024;
        let issuer = Issuer::new("key");
        let good = key_set(&[issuer.jwk()]);
        let padded = |len: usize| {
            let (status, mut body) = good.clone();
            body.push_str(&" ".repeat(len - body.len()));
            (status, body)
        };
        let mut encryption = issuer.jwk();
        encryption["use"] = "enc".into();
        for (first, expected) in [
            (answer(padded(BODY_MAX), Vec::new()), "Ok"),
            (answer(padded(BODY_MAX + 1), Vec::new()), "TooLarge"),
            // Without a location, the answer leads to this server's next answer.
            (answer((302, String::new()), Vec::new()), "Status"),
            (answer((404, good.1.clone()), Vec::new()), "Status"),
            (answer((200, "<html>".to_owned()), Vec::new()), "Json"),
            (answer((200, "{}".to_owned()), Vec::new()), "Json"),
            (answer(key_set(&[]), Vec::new()), "NoKey"),
            (answer(key_set(&[encryption]), Vec::new()), "NoKey"),
            (answer(good.clone(), vec![(HOLD, String::new())]), "Request"),
        ] {
            let (status, headers, body) = &first;
            let case = format!("{expected}: {status} {headers:?} {}", body.len());
            let held = !headers.is_empty();
            let server =
                Server::start_with_headers(vec![first, answer(good.clone(), Vec::new())]).await;
            let actions = github_com(&server.base()).with_timeout(TIMEOUT).unwrap();

            let verified = wait_out(&server, held, verify_fresh(&actions, at(0), &issuer)).await;
            let outcome = match verified {
                Ok(_) => "Ok",
                Err(GitHubActionsError::KeySet(error)) => match &*error {
                    GitHubKeySetError::Request(_) => "Request",
                    GitHubKeySetError::Status(_) => "Status",
                    GitHubKeySetError::TooLarge => "TooLarge",
                    GitHubKeySetError::Json(_) => "Json",
                    GitHubKeySetError::NoKey => "NoKey",
                },
                other => check(&other),
            };

            assert_eq!(outcome, expected, "{case}");
        }
    }

    /// Who asks for the repositories.
    const READER: Uuid = Uuid::from_u128(1);

    fn hello_world() -> GitHubRepositoryName {
        "octo-cat/hello-world".parse().unwrap()
    }

    /// GitHub's answer for `octo-cat/{name}`.
    fn repository(id: u64, name: &str, parent: &Value) -> (u16, String) {
        let body = json!({
            "id": id,
            "node_id": "R_1",
            "name": name,
            "full_name": format!("octo-cat/{name}"),
            "private": false,
            "owner": { "login": "octo-cat", "id": 583_231, "type": "User" },
            "fork": !parent.is_null(),
            "parent": parent,
        });
        (200, body.to_string())
    }

    fn read(id: u64, name: &str) -> GitHubRepositoryRead {
        GitHubRepositoryRead {
            id: id.try_into().unwrap(),
            owner_id: 583_231.try_into().unwrap(),
            full_name: format!("octo-cat/{name}").parse().unwrap(),
            private: false,
            parent: None,
        }
    }

    // Kills an ID, an owner, a name, or a parent read from anywhere else, asking any other path, a
    // client's secret that is not sent, and a header that names a client where there is none.
    #[tokio::test]
    async fn a_public_repository_gives_both_ids() {
        let parent = json!({ "id": 1, "name": "upstream", "owner": { "login": "acme", "id": 2 } });
        let server = Server::start(vec![
            repository(1_296_269, "hello-world", &Value::Null),
            repository(1_296_270, "hello-world", &parent),
        ])
        .await;

        let anonymous = github_com(&server.base())
            .read_repository(at(0), READER, &hello_world())
            .await
            .unwrap();
        let (as_client, _) = as_client(&server.base());
        let fork = as_client
            .read_repository(at(0), READER, &hello_world())
            .await
            .unwrap();

        assert_eq!(anonymous, Some(read(1_296_269, "hello-world")));
        assert_eq!(
            fork,
            Some(GitHubRepositoryRead {
                parent: Some("acme/upstream".parse().unwrap()),
                ..read(1_296_270, "hello-world")
            })
        );
        let [anonymous, client] = server.received().await.try_into().ok().unwrap();
        for request in [&anonymous, &client] {
            assert_eq!(
                request.request_line(),
                "GET /github/repos/octo-cat/hello-world HTTP/1.1"
            );
        }
        assert_eq!(anonymous.header("authorization"), None);
        assert_eq!(client.header("authorization"), CLIENT);
    }

    /// Who sent each request that `server` was scripted for.
    async fn senders(server: Server) -> Vec<Option<String>> {
        let requests = server.received().await;
        requests
            .iter()
            .map(|request| request.header("authorization").map(ToOwned::to_owned))
            .collect()
    }

    fn client() -> Option<String> {
        CLIENT.map(ToOwned::to_owned)
    }

    // Kills a read that fails because GitHub refuses the client, at the name asked for or where a
    // renamed repository is.
    #[tokio::test]
    async fn a_read_with_a_refused_client_is_sent_again_as_nobody() {
        let refused = || (401, "{}".to_owned());
        let moved = || (301, String::new());
        let found = || repository(1_296_269, "hello-world", &Value::Null);
        for (script, expected) in [
            (vec![refused(), found()], vec![client(), None]),
            (
                vec![moved(), refused(), moved(), found()],
                vec![client(), client(), None, None],
            ),
        ] {
            let server = Server::start(script).await;
            let (actions, _) = as_client(&server.base());

            let found = actions.read_repository(at(0), READER, &hello_world()).await;

            assert_eq!(found.unwrap(), Some(read(1_296_269, "hello-world")));
            assert_eq!(senders(server).await, expected);
        }
    }

    // The first 2 reads are both on their way when GitHub refuses the client.
    // Kills a refused client that is sent again, a line for each read that it was refused for, and
    // a line with the client's ID or secret.
    #[tokio::test]
    async fn a_refused_client_is_logged_once_and_never_sent_again() {
        let server = Server::start(vec![
            (401, "{}".to_owned()),
            (401, "{}".to_owned()),
            repository(1, "hello-world", &Value::Null),
            repository(2, "hello-world", &Value::Null),
            repository(3, "hello-world", &Value::Null),
        ])
        .await;
        let (actions, lines) = as_client(&server.base());
        let read = async |name: &str| {
            let read = actions
                .read_repository(at(0), READER, &name.parse().unwrap())
                .await;
            assert!(read.unwrap().is_some(), "{name}");
        };

        tokio::join!(read("octo-cat/first"), read("octo-cat/second"));
        read("octo-cat/third").await;

        assert_eq!(
            senders(server).await,
            [client(), client(), None, None, None]
        );
        let lines = lines.0.lock().unwrap().clone();
        let [line] = lines.try_into().unwrap();
        assert!(line.starts_with("WARN "), "{line}");
        for part in [CLIENT_ID, CLIENT_SECRET] {
            assert!(!line.contains(part), "{line}");
        }
    }

    // The second read's answer comes once the server knows that GitHub refuses the client.
    // Kills a read that fails because the client was refused while it was on its way, whatever GitHub
    // answered it, a read that got no answer sent again, and a second line in the log.
    #[tokio::test]
    async fn a_read_on_its_way_while_the_client_is_refused_is_sent_again_as_nobody() {
        const NO_ANSWER: u16 = 0;
        for (status, body) in [
            (403, "{}"),
            (
                403,
                r#"{"message": "You have exceeded a secondary rate limit"}"#,
            ),
            (404, "{}"),
            (429, "{}"),
            (500, "{}"),
            (200, "{}"),
            (NO_ANSWER, "{}"),
        ] {
            let case = format!("{status} {body}");
            let found = answer(
                repository(1_296_269, "hello-world", &Value::Null),
                Vec::new(),
            );
            let server = Server::start_with_headers(vec![
                (401, Vec::new(), "{}".to_owned()),
                (status, vec![(HOLD, String::new())], body.to_owned()),
                found.clone(),
                found,
            ])
            .await;
            let (actions, lines) = as_client(&server.base());
            let [first, second, third] = ["octo-cat/first", "octo-cat/second", "octo-cat/third"]
                .map(|name| name.parse().unwrap());

            let (first, second, ()) = tokio::join!(
                actions.read_repository(at(0), READER, &first),
                actions.read_repository(at(0), READER, &second),
                async {
                    server.until_held().await;
                    lines.until_logged().await;
                    server.release();
                }
            );

            let found = [first, second]
                .into_iter()
                .filter(|read| matches!(read, Ok(Some(_))))
                .count();
            if status == NO_ANSWER {
                assert_eq!(found, 1, "{case}");
                // Takes the answer that a second read sent again would have taken
                let third = actions.read_repository(at(0), READER, &third).await;
                assert!(third.unwrap().is_some(), "{case}");
            } else {
                assert_eq!(found, 2, "{case}");
            }
            assert_eq!(
                senders(server).await,
                [client(), client(), None, None],
                "{case}"
            );
            assert_eq!(lines.0.lock().unwrap().len(), 1, "{case}");
        }
    }

    // Kills a third request, and a refusal of nobody read as an answer about the repository.
    #[tokio::test]
    async fn a_read_that_github_refuses_from_nobody_too_fails() {
        let server = Server::start(vec![
            (401, "{}".to_owned()),
            (401, "{}".to_owned()),
            repository(1_296_269, "hello-world", &Value::Null),
        ])
        .await;
        let (actions, _) = as_client(&server.base());

        let error = actions
            .read_repository(at(0), READER, &hello_world())
            .await
            .unwrap_err();
        let again = actions.read_repository(at(0), READER, &hello_world()).await;

        assert!(
            matches!(error, GitHubApiError::Status(StatusCode::UNAUTHORIZED, _)),
            "{error}"
        );
        assert!(again.unwrap().is_some());
        assert_eq!(senders(server).await, [client(), None, None]);
    }

    // Kills any other answer taken for a refusal of the client: each is the end of its read, and the
    // next read is the client's again.
    #[tokio::test]
    async fn only_a_401_refuses_the_client() {
        for (status, headers) in [
            (403, Vec::new()),
            (403, vec![("x-ratelimit-remaining", "0".to_owned())]),
            (404, Vec::new()),
            (429, Vec::new()),
            (500, Vec::new()),
            (200, Vec::new()),
            (200, vec![(HOLD, String::new())]),
        ] {
            let case = format!("{status} {headers:?}");
            let held = headers.iter().any(|(name, _)| *name == HOLD);
            let server = Server::start_with_headers(vec![
                (status, headers, "{}".to_owned()),
                answer(repository(1, "other", &Value::Null), Vec::new()),
            ])
            .await;
            let (actions, lines) = as_client(&server.base());
            let actions = actions.with_timeout(TIMEOUT).unwrap();

            let hello_world = hello_world();
            let first = actions.read_repository(at(0), READER, &hello_world);
            let first = wait_out(&server, held, first).await;
            if held {
                server.release();
            }
            let other = "octo-cat/other".parse().unwrap();
            let next = actions.read_repository(at(0), READER, &other).await;

            if status == 404 {
                assert_eq!(first.unwrap(), None);
            } else {
                assert!(first.is_err(), "{case}");
            }
            assert!(next.unwrap().is_some(), "{case}");
            assert_eq!(senders(server).await, [client(), client()], "{case}");
            assert_eq!(*lines.0.lock().unwrap(), Vec::<String>::new(), "{case}");
        }
    }

    // Kills a renamed repository that is not found, or that keeps its old name.
    #[tokio::test]
    async fn a_renamed_repository_is_read_under_its_new_name() {
        let server = Server::start(vec![
            (301, String::new()),
            repository(1_296_269, "renamed", &Value::Null),
        ])
        .await;

        let renamed = github_com(&server.base())
            .read_repository(at(0), READER, &hello_world())
            .await
            .unwrap();

        assert_eq!(renamed, Some(read(1_296_269, "renamed")));
        let [_, redirected] = server.received().await.try_into().ok().unwrap();
        assert_eq!(redirected.request_line(), "GET /github/redirected HTTP/1.1");
    }

    // A 404 is an answer: GitHub shows no such repository. Every other answer, and none, is a read
    // that failed, and says nothing of the repository.
    // Kills either read as the other, a redirect that leaves GitHub, and a failed read that is held.
    #[tokio::test]
    async fn only_a_404_says_that_there_is_no_such_repository() {
        for (status, headers) in [
            (404, Vec::new()),
            (401, Vec::new()),
            (403, vec![("x-ratelimit-remaining", "0".to_owned())]),
            (429, Vec::new()),
            (451, Vec::new()),
            (500, Vec::new()),
            (503, Vec::new()),
            (
                301,
                vec![(
                    "location",
                    "https://elsewhere.example/repositories/1".to_owned(),
                )],
            ),
            (200, Vec::new()),
            (200, vec![(HOLD, String::new())]),
        ] {
            let body = r#"{"message": "Not Found"}"#.to_owned();
            let case = format!("{status} {headers:?}");
            let held = headers.iter().any(|(name, _)| *name == HOLD);
            let server = Server::start_with_headers(vec![
                (status, headers, body),
                answer(
                    repository(1_296_269, "hello-world", &Value::Null),
                    Vec::new(),
                ),
            ])
            .await;
            let actions = github_com(&server.base()).with_timeout(TIMEOUT).unwrap();

            let hello_world = hello_world();
            let first = actions.read_repository(at(0), READER, &hello_world);
            let first = wait_out(&server, held, first).await;
            if held {
                server.release();
            }

            if status == 404 {
                assert_eq!(first.unwrap(), None);
            } else {
                let error = first.unwrap_err();
                assert!(!matches!(error, GitHubApiError::NotFound), "{case}");
                let again = actions.read_repository(at(0), READER, &hello_world).await;
                assert!(again.unwrap().is_some(), "{case}");
                server.received().await;
            }
        }
    }

    // Kills an answer that is not held, held for longer or for less than 10 minutes, or held for
    // another repository, a 404 that is asked for again, and a name whose letters' case makes it
    // another repository's.
    #[tokio::test]
    async fn a_read_is_held_for_ten_minutes() {
        let server = Server::start(vec![
            repository(1, "hello-world", &Value::Null),
            (404, "{}".to_owned()),
            repository(2, "hello-world", &Value::Null),
            repository(3, "other", &Value::Null),
        ])
        .await;
        let actions = github_com(&server.base());

        for (seconds, name, expected) in [
            (0, "octo-cat/hello-world", Some(1)),
            (0, "octo-cat/other", None),
            (599, "Octo-Cat/Hello-World", Some(1)),
            (599, "octo-cat/other", None),
            (600, "octo-cat/hello-world", Some(2)),
            (600, "octo-cat/other", Some(3)),
        ] {
            let found = actions
                .read_repository(at(seconds), READER, &name.parse().unwrap())
                .await
                .unwrap();
            assert_eq!(
                found.map(|found| u64::from(found.id)),
                expected,
                "{name} at {seconds}"
            );
        }
        server.received().await;
    }

    // Kills an answer about a repository that is not public that is held for anybody but the user
    // who asked, and one about a public one that is not held for everyone.
    #[tokio::test]
    async fn only_a_public_repository_is_held_for_everyone() {
        let (status, private) = repository(2, "private", &Value::Null);
        let private = private.replace("\"private\":false", "\"private\":true");
        let server = Server::start(vec![
            repository(1, "public", &Value::Null),
            (status, private.clone()),
            (status, private),
            (404, "{}".to_owned()),
            (404, "{}".to_owned()),
        ])
        .await;
        let actions = github_com(&server.base());
        let other = Uuid::from_u128(2);

        for (name, for_other) in [("public", true), ("private", false), ("missing", false)] {
            let name = format!("octo-cat/{name}").parse().unwrap();
            assert!(!actions.holds_repository(at(0), READER, &name), "{name}");
            let first = actions.read_repository(at(0), READER, &name).await.unwrap();
            assert!(actions.holds_repository(at(0), READER, &name), "{name}");
            assert_eq!(
                actions.holds_repository(at(0), other, &name),
                for_other,
                "{name}"
            );
            let second = actions.read_repository(at(0), other, &name).await.unwrap();
            assert_eq!(first, second, "{name}");
        }
        server.received().await;
    }

    // Kills a failure that is held for good, for somebody else, or in the place of an answer, one that
    // keeps the next read from GitHub, and one that outlives a read that worked.
    #[tokio::test]
    async fn a_failure_is_held_for_a_minute_for_its_reader() {
        let server = Server::start(vec![
            (500, "{}".to_owned()),
            (500, "{}".to_owned()),
            repository(1, "hello-world", &Value::Null),
        ])
        .await;
        let actions = github_com(&server.base());
        let name = "octo-cat/hello-world".parse().unwrap();
        let failed = |seconds, reader| actions.failed_repository(at(seconds), reader, &name);
        assert!(!failed(0, READER));
        for seconds in [0, 30] {
            let read = actions.read_repository(at(seconds), READER, &name).await;
            assert!(read.is_err(), "{read:?}");
            assert!(failed(seconds + 59, READER));
            assert!(!failed(seconds + 60, READER));
            assert!(!failed(seconds, Uuid::from_u128(2)));
            assert!(!actions.holds_repository(at(seconds), READER, &name));
        }
        let read = actions.read_repository(at(31), READER, &name).await;
        assert_eq!(read.unwrap().map(|read| u64::from(read.id)), Some(1));
        assert!(actions.holds_repository(at(31), READER, &name));
        assert!(!failed(31, READER));
        server.received().await;
    }

    // Kills a cache that grows without an end, or that makes room with anything but the oldest
    // answer.
    #[test]
    fn at_most_1024_reads_are_held() {
        let mut repositories = Repositories::default();
        let name = |i: i64| -> GitHubRepositoryName { format!("octo-cat/{i}").parse().unwrap() };

        for age in 0..512 {
            for i in [2 * age, 2 * age + 1] {
                repositories.insert(at(age), READER, &name(i), Ok(None));
            }
        }
        assert_eq!(repositories.0.len(), 1_024);
        // The first 2 are as old as each other, and both leave before any other.
        for i in 1_024..1_026 {
            repositories.insert(at(512), READER, &name(i), Ok(None));
            assert_eq!(repositories.0.len(), 1_024);
        }

        assert_eq!(repositories.get(at(512), READER, &name(0)), None);
        assert_eq!(repositories.get(at(512), READER, &name(1)), None);
        for i in [2, 3, 1_023, 1_024, 1_025] {
            let held = repositories.get(at(512), READER, &name(i));
            assert_eq!(held, Some(&None), "{i}");
        }
        // Reading a repository again replaces its answer and takes no room.
        repositories.insert(at(512), READER, &name(2), Ok(Some(read(1, "2"))));
        assert_eq!(repositories.0.len(), 1_024);
        let held = repositories.get(at(512), READER, &name(2));
        assert_eq!(held, Some(&Some(read(1, "2"))));
    }
}
