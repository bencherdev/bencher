//! A stand-in for GitHub, for this crate's tests and, behind `test-base-url`, for the API's.
#![expect(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::unwrap_used,
    reason = "test support, where any error fails the test"
)]

use std::{
    collections::HashMap,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use aws_lc_rs::{
    encoding::{AsDer as _, Pkcs8V1Der},
    rsa::{KeyPair, KeySize},
    signature::KeyPair as _,
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use bencher_valid::{DateTime, Jwt, Secret};
use jsonwebtoken::{Algorithm, EncodingKey, Header, jwk::Jwk};
use rustls::crypto::aws_lc_rs as rustls_aws_lc_rs;
use tokio::{
    io::{AsyncReadExt as _, AsyncWriteExt as _},
    net::{TcpListener, TcpStream},
    sync::Notify,
    task::{JoinHandle, JoinSet},
};
use url::Url;

use crate::GitHubActionsIssuer;

/// A loopback server that answers each request with the next scripted status and JSON body.
pub struct Server {
    base: Url,
    task: JoinHandle<Vec<Received>>,
    held: Arc<Notify>,
    release: Arc<Notify>,
}

/// One request as the server read it off the wire.
pub struct Received {
    head: String,
    body: Vec<u8>,
}

/// A scripted answer: its status, its headers, and its JSON body.
pub type Answer = (u16, Vec<(&'static str, String)>, String);

/// A scripted header, never sent, that holds its answer from the moment its request arrives until
/// the test calls `release`.
pub const HOLD: &str = "x-test-hold";

impl Server {
    pub async fn start(responses: Vec<(u16, String)>) -> Self {
        Unscripted::bind().await.script(responses)
    }

    /// Each response with these headers too. A redirect without a `location` points back at this
    /// server, so a client that follows it sends a request that nothing answers.
    pub async fn start_with_headers(responses: Vec<Answer>) -> Self {
        Unscripted::bind().await.script_with_headers(responses)
    }

    /// Wait until a held answer's request has arrived.
    pub async fn until_held(&self) {
        tokio::time::timeout(Duration::from_secs(10), self.held.notified())
            .await
            .expect("no request reached a held answer");
    }

    /// Send the held answer.
    pub fn release(&self) {
        self.release.notify_one();
    }

    /// The base ends in a path with no trailing slash, so a URL built with `Url::join` misses it.
    pub fn base(&self) -> Url {
        self.base.clone()
    }

    /// Every request, once the server has answered all of its scripted responses.
    pub async fn received(self) -> Vec<Received> {
        tokio::time::timeout(Duration::from_secs(10), self.task)
            .await
            .expect("the client sent fewer requests than the server scripted")
            .unwrap()
    }
}

/// A server that listens, but answers nothing until it has its script, so a test can point a
/// client at it before it knows what the server must answer.
pub struct Unscripted {
    listener: TcpListener,
    base: Url,
}

impl Unscripted {
    pub async fn bind() -> Self {
        install_crypto_provider();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/github", listener.local_addr().unwrap())
            .parse()
            .unwrap();
        Self { listener, base }
    }

    /// The base ends in a path with no trailing slash, so a URL built with `Url::join` misses it.
    pub fn base(&self) -> Url {
        self.base.clone()
    }

    /// Answer each request with the next scripted status and JSON body.
    pub fn script(self, responses: Vec<(u16, String)>) -> Server {
        self.script_with_headers(
            responses
                .into_iter()
                .map(|(status, body)| (status, Vec::new(), body))
                .collect(),
        )
    }

    fn script_with_headers(self, responses: Vec<Answer>) -> Server {
        let Self { listener, base } = self;
        let redirected = format!("{base}/redirected");
        let held = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let (task_held, task_release) = (Arc::clone(&held), Arc::clone(&release));
        let task = tokio::spawn(async move {
            let mut received = Vec::new();
            for (status, mut headers, body) in responses {
                let (mut stream, _) = listener.accept().await.unwrap();
                received.push(read_request(&mut stream).await);
                if headers.iter().any(|(name, _)| *name == HOLD) {
                    headers.retain(|(name, _)| *name != HOLD);
                    task_held.notify_one();
                    task_release.notified().await;
                }
                if (300..400).contains(&status)
                    && !headers.iter().any(|(name, _)| *name == "location")
                {
                    headers.push(("location", redirected.clone()));
                }
                let headers = headers
                    .iter()
                    .fold(String::new(), |mut lines, (name, value)| {
                        lines.push_str(name);
                        lines.push_str(": ");
                        lines.push_str(value);
                        lines.push_str("\r\n");
                        lines
                    });
                let response = format!(
                    "HTTP/1.1 {status} Status\r\ncontent-type: application/json\r\ncontent-length: {}\r\n{headers}connection: close\r\n\r\n{body}",
                    body.len()
                );
                stream.write_all(response.as_bytes()).await.unwrap();
                stream.shutdown().await.unwrap();
            }
            received
        });
        Server {
            base,
            task,
            held,
            release,
        }
    }
}

/// A loopback server that answers each request by its path, for a client that sends several at once.
/// Every path that it does not have is a 404.
pub struct ByPath {
    base: Url,
    requests: Arc<AtomicUsize>,
    _task: JoinSet<()>,
}

impl ByPath {
    /// `answers` has the status and the JSON body for each path under the base.
    pub async fn start(answers: HashMap<String, (u16, String)>) -> Self {
        let Unscripted { listener, base } = Unscripted::bind().await;
        let root = base.path().to_owned();
        let requests = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&requests);
        let mut task = JoinSet::new();
        task.spawn(async move {
            loop {
                let (mut stream, _) = listener.accept().await.unwrap();
                let received = read_request(&mut stream).await;
                counted.fetch_add(1, Ordering::SeqCst);
                let path = received.request_line().split(' ').nth(1).unwrap();
                let (status, body) = path
                    .strip_prefix(root.as_str())
                    .and_then(|path| answers.get(path).cloned())
                    .unwrap_or_else(|| (404, "{}".to_owned()));
                let response = format!(
                    "HTTP/1.1 {status} Status\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                stream.write_all(response.as_bytes()).await.unwrap();
                stream.shutdown().await.unwrap();
            }
        });
        Self {
            base,
            requests,
            _task: task,
        }
    }

    /// How many requests came in.
    pub fn requests(&self) -> usize {
        self.requests.load(Ordering::SeqCst)
    }

    /// The base ends in a path with no trailing slash, so a URL built with `Url::join` misses it.
    pub fn base(&self) -> Url {
        self.base.clone()
    }
}

/// Move tokio's clock past `timeout` at once, for a client whose request a server holds: with the
/// jump, only that request runs out of time, however long the test took to get there.
pub async fn run_out(timeout: Duration) {
    tokio::time::pause();
    tokio::time::advance(timeout).await;
    tokio::time::resume();
}

impl Received {
    pub fn request_line(&self) -> &str {
        self.head.lines().next().unwrap()
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.head.lines().skip(1).find_map(|line| {
            let (key, value) = line.split_once(':')?;
            key.eq_ignore_ascii_case(name).then(|| value.trim())
        })
    }

    pub fn json(&self) -> serde_json::Value {
        serde_json::from_slice(&self.body).unwrap()
    }

    pub fn form(&self) -> HashMap<String, String> {
        url::form_urlencoded::parse(&self.body)
            .into_owned()
            .collect()
    }
}

pub fn install_crypto_provider() {
    // Another test in this process may have installed it already.
    let _provider = rustls_aws_lc_rs::default_provider().install_default();
}

/// The RSA key of a test's GitHub App, the same one on every call: the private key as a PKCS#8 PEM,
/// and the public key as PKCS#1 DER. A test that needs two keys takes a [`fresh_key`].
pub fn app_key() -> (Secret, Vec<u8>) {
    fixed_key(include_str!(
        "../../../lib/bencher_token/src/test/oauth_signing_key.pem"
    ))
}

/// The key of a PKCS#8 PEM, in the forms of [`app_key`].
fn fixed_key(pem: &str) -> (Secret, Vec<u8>) {
    let private: String = pem.lines().filter(|line| !line.starts_with('-')).collect();
    let key_pair = KeyPair::from_pkcs8(&STANDARD.decode(private).unwrap()).unwrap();
    (
        pem.parse().unwrap(),
        key_pair.public_key().as_ref().to_vec(),
    )
}

/// A new RSA key on every call, in the forms of [`app_key`].
pub(crate) fn fresh_key() -> (Secret, Vec<u8>) {
    let key_pair = KeyPair::generate(KeySize::Rsa2048).unwrap();
    let private: Pkcs8V1Der<'static> = key_pair.as_der().unwrap();
    let pem = format!(
        "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
        STANDARD.encode(private.as_ref())
    );
    (
        pem.parse().unwrap(),
        key_pair.public_key().as_ref().to_vec(),
    )
}

/// A key that this process has not given to an issuer before, in the forms of [`app_key`]: the next
/// of a list of fixed ones, since a new key takes much of the time of a test, and a [`fresh_key`]
/// for each issuer after those.
fn issuer_key() -> (Secret, Vec<u8>) {
    const KEYS: &str = include_str!("test/issuer_keys.pem");
    const END: &str = "-----END PRIVATE KEY-----\n";
    static GIVEN: AtomicUsize = AtomicUsize::new(0);
    KEYS.split_inclusive(END)
        .nth(GIVEN.fetch_add(1, Ordering::Relaxed))
        .map_or_else(fresh_key, fixed_key)
}

/// A key of GitHub's token issuer for Actions, and the tokens that it signs.
pub struct Issuer {
    kid: &'static str,
    key: EncodingKey,
    public: Vec<u8>,
}

impl Issuer {
    /// Each issuer has a key of its own, even with the `kid` of another.
    pub fn new(kid: &'static str) -> Self {
        let (private, public) = issuer_key();
        let key = EncodingKey::from_rsa_pem(private.as_ref().as_bytes()).unwrap();
        Self { kid, key, public }
    }

    /// The public key as PKCS#1 DER.
    pub fn public(&self) -> &[u8] {
        &self.public
    }

    /// The public key as an entry of the key set.
    pub fn jwk(&self) -> serde_json::Value {
        let jwk = Jwk::from_encoding_key(&self.key, Algorithm::RS256).unwrap();
        let mut jwk = serde_json::to_value(jwk).unwrap();
        jwk["kid"] = self.kid.into();
        jwk["use"] = "sig".into();
        jwk
    }

    /// The header that GitHub gives a token.
    pub fn header(&self) -> Header {
        Header {
            kid: Some(self.kid.to_owned()),
            ..Header::new(Algorithm::RS256)
        }
    }

    pub fn token(&self, claims: &serde_json::Value) -> Jwt {
        self.token_with_header(&self.header(), claims)
    }

    pub fn token_with_header(&self, header: &Header, claims: &serde_json::Value) -> Jwt {
        jsonwebtoken::encode(header, claims, &self.key)
            .unwrap()
            .parse()
            .unwrap()
    }
}

/// The answer that publishes `keys`.
pub fn key_set(keys: &[serde_json::Value]) -> (u16, String) {
    (200, serde_json::json!({ "keys": keys }).to_string())
}

/// The claims that GitHub gives a job of `octo-cat/hello-world` on a push, issued at `now` for 5
/// minutes, for the server with the console at this origin.
pub fn job_claims(issuer: &GitHubActionsIssuer, console: &str, now: DateTime) -> serde_json::Value {
    let now = now.timestamp();
    serde_json::json!({
        "jti": "6f4dd9d1-0c5c-4f0e-9ec5-0c7ad8a2a0a1",
        "sub": "repo:octo-cat@583231/hello-world@1296269:ref:refs/heads/main",
        "aud": format!("{console}/bencher-ci"),
        "ref": "refs/heads/main",
        "sha": "7638417db6d59f3c431d3e1f261cc637155684cd",
        "repository": "octo-cat/hello-world",
        "repository_owner": "octo-cat",
        "repository_owner_id": "583231",
        "repository_visibility": "public",
        "repository_id": "1296269",
        "head_ref": "",
        "base_ref": "",
        "event_name": "push",
        "ref_type": "branch",
        "iss": issuer.as_ref(),
        "nbf": now - 600,
        "exp": now + 300,
        "iat": now,
    })
}

async fn read_request(stream: &mut TcpStream) -> Received {
    let mut buffer = Vec::new();
    let mut chunk = [0; 4096];
    let head_len = loop {
        if let Some(end) = buffer.windows(4).position(|window| window == b"\r\n\r\n") {
            break end + 4;
        }
        let read = stream.read(&mut chunk).await.unwrap();
        assert_ne!(read, 0, "the client closed before the request head ended");
        buffer.extend_from_slice(&chunk[..read]);
    };
    let body = buffer.split_off(head_len);
    let mut received = Received {
        head: String::from_utf8(buffer).unwrap(),
        body,
    };
    let length: usize = received
        .header("content-length")
        .map_or(0, |length| length.parse().unwrap());
    while received.body.len() < length {
        let read = stream.read(&mut chunk).await.unwrap();
        assert_ne!(read, 0, "the client closed before the request body ended");
        received.body.extend_from_slice(&chunk[..read]);
    }
    received
}
