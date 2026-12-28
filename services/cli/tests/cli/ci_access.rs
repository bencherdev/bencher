#![cfg(all(feature = "plus", target_os = "linux"))]
#![expect(
    clippy::expect_used,
    clippy::missing_assert_message,
    clippy::tests_outside_test_module,
    clippy::use_debug,
    reason = "integration test of the `bencher` binary"
)]
//! The sign-in of a GitHub Actions job with GitHub's OIDC token, against the API served in this
//! process. A front between the two stands in for GitHub, names the API's version, and gets wrong
//! what a test asks of it.

use std::{
    process::Output,
    sync::{Arc, Mutex},
    time::Duration,
};

use bencher_api_tests::{
    TestProject, TestServer, TestServerOptions, TestUser,
    github::{self, GitHubServer, Issuer, job_claims, key_set},
    helpers::{seed_cli_grant, set_visibility},
};
use bencher_json::{DateTime, project::Visibility};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _},
    net::TcpListener,
    process::Command,
};

use crate::run::{JOB, json_job};

const BIN: &str = env!("CARGO_BIN_EXE_bencher");
/// How long a test waits for the CLI at most.
const WAIT: Duration = Duration::from_secs(120);
/// The first version with the exchange, and the last without.
const NEW: &str = "0.6.25";
const OLD: &str = "0.6.24";
const CONSOLE_URL: &str = "https://bencher.example.com";
const CLOUD_CONSOLE_URL: &str = "https://bencher.dev";
const REPOSITORY: &str = "octo-cat/hello-world";
const REPOSITORY_ID: u64 = 1_296_269;
const OWNER_ID: u64 = 583_231;
/// The project that gives the job's repository CI access. It is private.
const GRANTED: &str = "granted";
/// A public project that a person has claimed, and that gives no access.
const CLAIMED: &str = "claimed";
/// A public project that nobody has claimed.
const UNCLAIMED: &str = "unclaimed";
const NO_PROJECT: &str = "no-such-project";
/// The credential of the request to GitHub for a token.
const REQUEST_TOKEN: &str = "request-token-marker";
const GITHUB_PATH: &str = "/github/token";
const CONSOLE_PATH: &str = "/v0/server/config/console";
/// Where a redirect of the front leads.
const MOVED_PATH: &str = "/moved";
const RESULTS: &str = r#"{"bench": [{"measures": {"latency": {"value": 1.0}}}]}"#;
const RUN: [&str; 9] = [
    "run",
    "--branch",
    "main",
    "--testbed",
    "localhost",
    "--adapter",
    "json",
    "--file",
    "results.json",
];
const LIST: [&str; 3] = ["branch", "list", GRANTED];
/// How every credential that no output may hold starts.
const SECRETS: [&str; 5] = [
    REQUEST_TOKEN,
    "bencher_ci_",
    "bencher_oauth_",
    "bencher_refresh_",
    "eyJ",
];

/// A server with a project for each kind of access, behind the front.
struct Ci {
    server: TestServer,
    front: Front,
    owner: TestUser,
    home: tempfile::TempDir,
}

impl Ci {
    async fn new() -> Self {
        Self::with(true).await
    }

    /// A server that reaches GitHub, or not.
    async fn with(reaches_github: bool) -> Self {
        let issuer = Issuer::new("key");
        let github = GitHubServer::start(vec![
            key_set(&[issuer.jwk()]),
            (404, r#"{"message": "Not Found"}"#.to_owned()),
        ])
        .await;
        let server = TestServer::new_with_options(TestServerOptions {
            console_url: Some(CONSOLE_URL.parse().expect("Invalid console URL")),
            github_actions: reaches_github.then(|| Arc::new(github::actions(github.base()))),
            ..TestServerOptions::default()
        })
        .await;
        let owner = server.signup("Ada", "ada@example.com").await;
        let org = server.create_org(&owner, "CI Org").await;
        // A private project needs a plan.
        server.license_org(&owner, &org).await;
        let granted = server.create_project(&owner, &org, GRANTED).await;
        server.create_project(&owner, &org, CLAIMED).await;
        if reaches_github {
            give_access(&server, &owner, &granted).await;
        }
        set_visibility(&server, &granted, Visibility::Private);
        let front = Front::serve(&server, issuer).await;
        let ci = Self {
            server,
            front,
            owner,
            home: tempfile::tempdir().expect("Failed to make a home"),
        };
        ci.write("results.json", RESULTS);
        ci.make_unclaimed().await;
        ci
    }

    /// A run with no credential, outside of GitHub Actions, makes the project.
    async fn make_unclaimed(&self) {
        let mut command = self.command(&RUN, UNCLAIMED);
        command.env_remove("GITHUB_ACTIONS");
        let output = command.output().await.expect("The CLI failed to run");
        assert!(output.status.success(), "{}", all(&output));
        self.front.forget();
    }

    fn write(&self, name: &str, contents: &str) {
        let path = self.home.path().join(name);
        std::fs::create_dir_all(path.parent().expect("No directory"))
            .expect("Failed to make a directory");
        std::fs::write(path, contents).expect("Failed to write a file");
    }

    /// Store a sign-in of the owner for the front, as `bencher auth login` does.
    fn sign_in(&self) {
        let now = DateTime::now();
        let scope = "user".parse().expect("Invalid scope");
        let grant = seed_cli_grant(&self.server, &self.owner, &scope, None, now);
        let sign_in = json!({
            "access_token": grant.access_token,
            "refresh_token": grant.refresh_token,
            "expires_at": now.timestamp() + 3600,
            "scope": "user",
            "user": self.owner.uuid,
        });
        let host = self.front.url.as_str();
        self.write(
            "config/bencher/auth.json",
            &json!({ host: sign_in }).to_string(),
        );
    }

    fn sign_out(&self) {
        self.write("config/bencher/auth.json", "{}");
    }

    /// `bencher` in a GitHub Actions job with `id-token: write`, one attempt for each request.
    fn command(&self, args: &[&str], project: &str) -> Command {
        self.command_of(args, project, "1")
    }

    fn command_of(&self, args: &[&str], project: &str, attempts: &str) -> Command {
        let mut command = Command::new(BIN);
        command
            .env_clear()
            .envs([crate::ROOT_CERTS])
            .current_dir(self.home.path())
            .env("HOME", self.home.path())
            .env("XDG_CONFIG_HOME", self.home.path().join("config"))
            // No keychain: the Secret Service's bus is not there.
            .env(
                "DBUS_SESSION_BUS_ADDRESS",
                format!("unix:path={}", self.home.path().join("no-bus").display()),
            )
            .env("GITHUB_ACTIONS", "true")
            .env(
                "ACTIONS_ID_TOKEN_REQUEST_URL",
                format!("{}{GITHUB_PATH}?api-version=2.0", self.front.url),
            )
            .env("ACTIONS_ID_TOKEN_REQUEST_TOKEN", REQUEST_TOKEN)
            .env("BENCHER_HOST", &self.front.url)
            .env("BENCHER_PROJECT", project)
            .args(args)
            .args(["--attempts", attempts])
            .kill_on_drop(true);
        command
    }

    async fn run(&self, args: &[&str], project: &str) -> Done {
        self.finish(self.command(args, project)).await
    }

    /// What the command printed and sent, which holds no credential of the job.
    async fn finish(&self, mut command: Command) -> Done {
        self.front.forget();
        let output = tokio::time::timeout(WAIT, command.output())
            .await
            .expect("The CLI never finished")
            .expect("The CLI failed to run");
        let done = Done {
            output,
            seen: self.front.seen(),
        };
        for secret in SECRETS {
            assert!(!done.printed().contains(secret), "{secret}: {done}");
        }
        done
    }

    async fn status_of(&self, project: &str) -> u16 {
        self.server
            .client
            .get(self.server.api_url(&format!("/v0/projects/{project}")))
            .headers(bencher_api_tests::bearer(self.owner.token.as_ref()))
            .send()
            .await
            .expect("Request failed")
            .status()
            .as_u16()
    }
}

/// The owner gives the job's repository CI access to `project`, with the IDs that GitHub gives it.
async fn give_access(server: &TestServer, owner: &TestUser, project: &TestProject) {
    let path = format!("/v0/projects/{}/ci", project.slug);
    let response = server
        .client
        .put(server.api_url(&path))
        .headers(server.fresh_session(owner))
        .json(&json!({
            "repository": REPOSITORY,
            "repository_id": REPOSITORY_ID,
            "owner_id": OWNER_ID,
        }))
        .send()
        .await
        .expect("Request failed");
    assert_eq!(response.status(), 200);
}

/// What a command printed and sent.
struct Done {
    output: Output,
    seen: Vec<Request>,
}

impl std::fmt::Display for Done {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        for request in &self.seen {
            writeln!(
                f,
                "{} {} {:?}",
                request.method,
                request.target,
                request.credential()
            )?;
        }
        write!(f, "{}", self.printed())
    }
}

impl Done {
    fn printed(&self) -> String {
        all(&self.output)
    }

    fn requests_to(&self, path: &str) -> Vec<&Request> {
        self.seen
            .iter()
            .filter(|request| request.path() == path)
            .collect()
    }

    fn asked_github(&self) -> usize {
        self.requests_to(GITHUB_PATH).len()
    }

    /// The exchanges with a token of GitHub's, and those with none.
    fn exchanges(&self) -> (usize, usize) {
        let exchanges = self
            .seen
            .iter()
            .filter(|request| request.path().ends_with("/ci/tokens"));
        let (with, without): (Vec<_>, Vec<_>) = exchanges.partition(|request| {
            serde_json::from_str::<Value>(&request.body)
                .is_ok_and(|body| body.get("token").is_some_and(Value::is_string))
        });
        (with.len(), without.len())
    }

    /// The credential of every request that the API answers for one, each once.
    fn credentials(&self) -> Vec<Credential> {
        let mut credentials = Vec::new();
        for request in &self.seen {
            let path = request.path();
            if path != GITHUB_PATH
                && path != CONSOLE_PATH
                && path != "/v0/server/version"
                && !path.ends_with("/ci/tokens")
                && !credentials.contains(&request.credential())
            {
                credentials.push(request.credential());
            }
        }
        credentials
    }

    /// The lines on stderr about the stored sign-in.
    fn sign_in_lines(&self) -> Vec<String> {
        String::from_utf8_lossy(&self.output.stderr)
            .lines()
            .filter(|line| line.contains("stored sign-in"))
            .map(ToOwned::to_owned)
            .collect()
    }

    #[track_caller]
    fn assert_sent_as(&self, credential: Credential) {
        assert!(self.output.status.success(), "{self}");
        assert_eq!(self.credentials(), [credential], "{self}");
    }

    /// The command stopped with `code`, and sent nothing that needs a credential.
    #[track_caller]
    fn assert_stopped(&self, code: &str) {
        assert!(!self.output.status.success(), "{self}");
        assert!(
            self.printed().contains(&format!("Error Code: {code}\n")),
            "{code}: {self}"
        );
        assert!(self.credentials().is_empty(), "{self}");
    }
}

/// The kind of credential that a request holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Credential {
    Key,
    Token,
    Ci,
    SignIn,
    None,
}

#[derive(Debug, Clone)]
struct Request {
    method: String,
    target: String,
    authorization: Option<String>,
    content_type: Option<String>,
    user_agent: Option<String>,
    body: String,
}

impl Request {
    fn path(&self) -> &str {
        self.target.split('?').next().unwrap_or_default()
    }

    fn credential(&self) -> Credential {
        let bearer = self
            .authorization
            .as_deref()
            .and_then(|header| header.split_once(' '))
            .map(|(_, bearer)| bearer);
        match bearer {
            None => Credential::None,
            Some(bearer) if bearer.starts_with("bencher_ci_") => Credential::Ci,
            Some(bearer) if bearer.starts_with("bencher_oauth_") => Credential::SignIn,
            Some(bearer) if bearer.starts_with("bencher_") => Credential::Key,
            Some(_) => Credential::Token,
        }
    }
}

/// What the front does in place of the API and GitHub.
#[derive(Clone)]
struct Script {
    version: &'static str,
    /// The statuses that GitHub answers with in turn, before it gives tokens.
    github: Vec<u16>,
    /// What the job's token claims in place of its own.
    claims: Vec<(&'static str, &'static str)>,
    /// What the exchange does in turn, before it leaves the rest to the API.
    exchange: Vec<Exchange>,
    /// The console that the server names, in place of its own.
    console: Option<&'static str>,
    /// Whether it refuses to name the server's console.
    console_down: bool,
    /// Whether it refuses each request with a CI token, since it needs a browser session.
    session_only: bool,
    /// How many requests with a CI token it refuses as unknown.
    refused_tokens: usize,
    /// Whether it answers for every job as one that failed, and shows none of its output.
    failed_job: bool,
}

impl Default for Script {
    fn default() -> Self {
        Self {
            version: NEW,
            github: Vec::new(),
            claims: Vec::new(),
            exchange: Vec::new(),
            console: None,
            console_down: false,
            session_only: false,
            refused_tokens: 0,
            failed_job: false,
        }
    }
}

#[derive(Clone, Copy)]
enum Exchange {
    /// It leaves this one to the API.
    Api,
    /// It answers with the status and the code, if any.
    Refuses(u16, Option<&'static str>),
    /// It answers with the status and the body, as a proxy in front of the API can.
    Answers(u16, &'static str),
}

/// An answer that never runs out.
const ALWAYS: usize = 64;

/// A server without Plus has no such path, and its framework gives that no code.
fn without_plus() -> Script {
    Script {
        exchange: vec![Exchange::Refuses(404, None); ALWAYS],
        ..Script::default()
    }
}

fn no_github_token() -> Script {
    Script {
        github: vec![403; ALWAYS],
        ..Script::default()
    }
}

fn cloud_console() -> Script {
    Script {
        console: Some(CLOUD_CONSOLE_URL),
        ..Script::default()
    }
}

fn claims(claims: &[(&'static str, &'static str)]) -> Script {
    Script {
        claims: claims.to_vec(),
        ..Script::default()
    }
}

struct Front {
    url: String,
    seen: Arc<Mutex<Vec<Request>>>,
    script: Arc<Mutex<Script>>,
}

/// What the front needs to answer.
struct Behind {
    api: String,
    client: reqwest::Client,
    issuer: Issuer,
    claims: Value,
    seen: Arc<Mutex<Vec<Request>>>,
    script: Arc<Mutex<Script>>,
}

impl Front {
    async fn serve(server: &TestServer, issuer: Issuer) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("Failed to bind");
        let url = format!("http://{}", listener.local_addr().expect("No address"));
        let seen = Arc::new(Mutex::new(Vec::new()));
        let script = Arc::new(Mutex::new(Script::default()));
        let behind = Behind {
            api: server.url.clone(),
            client: server.client.clone(),
            claims: job_claims(
                server.context().github_actions.issuer(),
                CONSOLE_URL,
                DateTime::now(),
            ),
            issuer,
            seen: Arc::clone(&seen),
            script: Arc::clone(&script),
        };
        drop(tokio::spawn(async move {
            while let Ok((stream, _addr)) = listener.accept().await {
                behind.exchange(stream).await;
            }
        }));
        Self { url, seen, script }
    }

    fn set(&self, script: Script) {
        *self.script.lock().expect("Poisoned") = script;
    }

    fn seen(&self) -> Vec<Request> {
        self.seen.lock().expect("Poisoned").clone()
    }

    fn forget(&self) {
        self.seen.lock().expect("Poisoned").clear();
    }
}

impl Behind {
    async fn exchange<S>(&self, mut stream: S)
    where
        S: AsyncRead + AsyncWrite + Unpin,
    {
        let Some(request) = read_request(&mut stream).await else {
            return;
        };
        self.seen.lock().expect("Poisoned").push(request.clone());
        let (status, body) = match self.scripted(&request) {
            Some(answer) => answer,
            None => self.forward(&request).await,
        };
        let response = format!(
            "HTTP/1.1 {status} Status\r\nLocation: {MOVED_PATH}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let _ignored = stream.write_all(response.as_bytes()).await;
        let _ignored = stream.shutdown().await;
    }

    fn scripted(&self, request: &Request) -> Option<(u16, String)> {
        let mut script = self.script.lock().expect("Poisoned");
        match request.path() {
            "/v0/server/version" => Some((200, json!({ "version": script.version }).to_string())),
            CONSOLE_PATH if script.console_down => Some(refusal(500, Some("internal_error"))),
            CONSOLE_PATH => script
                .console
                .map(|console| (200, json!({ "url": console }).to_string())),
            GITHUB_PATH => Some(if script.github.is_empty() {
                (
                    200,
                    json!({ "count": 1, "value": self.token(request, &script.claims) }).to_string(),
                )
            } else {
                (script.github.remove(0), "{}".to_owned())
            }),
            path if path.ends_with("/ci/tokens") && !script.exchange.is_empty() => {
                match script.exchange.remove(0) {
                    Exchange::Api => None,
                    Exchange::Refuses(status, code) => Some(refusal(status, code)),
                    Exchange::Answers(status, body) => Some((status, body.to_owned())),
                }
            },
            _ if request.credential() == Credential::Ci && script.session_only => {
                let body = json!({
                    "request_id": "request",
                    "error_code": "session_required",
                    "message": "Only a user session can do this.",
                });
                Some((403, body.to_string()))
            },
            _ if request.credential() == Credential::Ci && script.refused_tokens > 0 => {
                script.refused_tokens -= 1;
                Some(refusal(401, Some("invalid_credential")))
            },
            path if path.contains("/jobs/") && script.failed_job => Some(failed_job()),
            _ => None,
        }
    }

    /// The token that GitHub gives the job for the audience that the request names, once it has
    /// shown its credential. GitHub's API refuses a client without a name.
    fn token(&self, request: &Request, changes: &[(&str, &str)]) -> Value {
        assert_eq!(
            request.authorization.as_deref(),
            Some(&*format!("Bearer {REQUEST_TOKEN}"))
        );
        assert!(request.user_agent.is_some());
        let url: url::Url = format!("http://github{}", request.target)
            .parse()
            .expect("Invalid request");
        let query = |name: &str| {
            url.query_pairs()
                .find(|(key, _)| key == name)
                .map(|(_, value)| value.into_owned())
        };
        assert_eq!(query("api-version").as_deref(), Some("2.0"));
        let mut claims = self.claims.clone();
        let fields = claims.as_object_mut().expect("Invalid claims");
        fields.insert("aud".to_owned(), query("audience").into());
        for (claim, value) in changes {
            fields.insert((*claim).to_owned(), (*value).into());
        }
        json!(self.issuer.token(&claims))
    }

    async fn forward(&self, request: &Request) -> (u16, String) {
        let method: reqwest::Method = request.method.parse().expect("Invalid method");
        let mut forward = self
            .client
            .request(method, format!("{}{}", self.api, request.target))
            .body(request.body.clone());
        if let Some(authorization) = &request.authorization {
            forward = forward.header("Authorization", authorization);
        }
        if let Some(content_type) = &request.content_type {
            forward = forward.header("Content-Type", content_type);
        }
        let response = forward.send().await.expect("The API gave no answer");
        let status = response.status().as_u16();
        (status, response.text().await.expect("Invalid answer"))
    }
}

/// A job that failed, as a reader sees it who is shown none of its output.
fn failed_job() -> (u16, String) {
    let mut job = json_job(None);
    let fields = job.as_object_mut().expect("Invalid job");
    fields.insert("status".to_owned(), "failed".into());
    (200, job.to_string())
}

/// An error of the API with its code, or of its framework, which has none.
fn refusal(status: u16, code: Option<&str>) -> (u16, String) {
    let mut body = json!({ "request_id": "request", "message": "Refused by the front" });
    if let (Some(code), Some(fields)) = (code, body.as_object_mut()) {
        fields.insert("error_code".to_owned(), code.into());
    }
    (status, body.to_string())
}

async fn read_request<S: AsyncRead + Unpin>(stream: &mut S) -> Option<Request> {
    let mut head = Vec::new();
    let mut byte = [0; 1];
    while !head.ends_with(b"\r\n\r\n") {
        if stream.read(&mut byte).await.ok()? != 1 {
            return None;
        }
        head.extend_from_slice(&byte);
    }
    let head = String::from_utf8_lossy(&head).into_owned();
    let header = |name: &str| {
        head.lines().skip(1).find_map(|line| {
            let (key, value) = line.split_once(':')?;
            key.trim()
                .eq_ignore_ascii_case(name)
                .then(|| value.trim().to_owned())
        })
    };
    let mut request_line = head.lines().next()?.split(' ');
    let method = request_line.next()?.to_owned();
    // The API client joins its paths to a host that ends in `/`.
    let target = format!("/{}", request_line.next()?.trim_start_matches('/'));
    let length = header("content-length").map_or(Some(0), |length| length.parse().ok())?;
    let mut body = vec![0; length];
    stream.read_exact(&mut body).await.ok()?;
    Some(Request {
        method,
        target,
        authorization: header("authorization"),
        content_type: header("content-type"),
        user_agent: header("user-agent"),
        body: String::from_utf8_lossy(&body).into_owned(),
    })
}

fn all(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

// Kills each pair of credentials in another order, and a key or a token that still asks GitHub.
#[tokio::test]
async fn credentials_go_in_their_order() {
    let ci = Ci::new().await;
    let key = ci.owner.token.clone();
    let jwt = bencher_api_tests::helpers::seed_token(&ci.server, &ci.owner, "ci").token;
    let key = ["--key", key.as_str()];
    let token = ["--token", jwt.as_ref()];
    for (flags, in_actions, signed_in, credential) in [
        (&key[..], true, true, Credential::Key),
        (&key, true, false, Credential::Key),
        (&key, false, true, Credential::Key),
        (&token, true, true, Credential::Token),
        (&token, true, false, Credential::Token),
        (&token, false, true, Credential::Token),
        (&[], true, true, Credential::Ci),
        (&[], true, false, Credential::Ci),
        (&[], false, true, Credential::SignIn),
    ] {
        if signed_in {
            ci.sign_in();
        } else {
            ci.sign_out();
        }
        let mut command = ci.command(&[&LIST, flags].concat(), GRANTED);
        if !in_actions {
            command.env("GITHUB_ACTIONS", "false");
        }
        let done = ci.finish(command).await;
        done.assert_sent_as(credential);
        // The list alone, which another program reads.
        let stdout = serde_json::from_slice::<Value>(&done.output.stdout);
        assert!(stdout.is_ok_and(|list| list.is_array()), "{done}");
        let exchanges = usize::from(credential == Credential::Ci);
        assert_eq!(done.asked_github(), exchanges, "{done}");
        assert_eq!(done.exchanges(), (exchanges, 0), "{done}");
    }
    ci.server.close().await;
}

// Kills a job without `id-token: write`, whose GitHub sets neither variable, that asks for a token.
#[tokio::test]
async fn a_job_that_may_ask_for_no_token_asks_for_none() {
    let ci = Ci::new().await;
    for name in [
        "ACTIONS_ID_TOKEN_REQUEST_URL",
        "ACTIONS_ID_TOKEN_REQUEST_TOKEN",
    ] {
        for value in [None, Some("")] {
            let mut command = ci.command(&RUN, UNCLAIMED);
            match value {
                Some(value) => command.env(name, value),
                None => command.env_remove(name),
            };
            let done = ci.finish(command).await;
            done.assert_sent_as(Credential::None);
            assert_eq!(done.exchanges(), (0, 0), "{done}");
        }
    }
    ci.server.close().await;
}

/// How a run goes on when its first exchange gives no CI token.
#[derive(Debug, Clone, Copy)]
enum GoesOn {
    /// With the stored sign-in, and with a line on stderr that names the code, if any.
    SignIn(Option<&'static str>),
    Anonymous,
    /// It stops with the code.
    Stops(&'static str),
}

/// A run to `project` where the front does as `script` says, with a stored sign-in and with none.
/// The one with none goes first, since a sign-in claims an unclaimed project.
async fn assert_cells(ci: &Ci, script: &Script, project: &str, signed_in: GoesOn, without: GoesOn) {
    for (is_signed_in, goes_on) in [(false, without), (true, signed_in)] {
        if is_signed_in {
            ci.sign_in();
        } else {
            ci.sign_out();
        }
        ci.front.set(script.clone());
        let done = ci.run(&RUN, project).await;
        match goes_on {
            GoesOn::SignIn(says) => {
                done.assert_sent_as(Credential::SignIn);
                let lines = done.sign_in_lines();
                assert_eq!(lines.len(), usize::from(says.is_some()), "{done}");
                assert!(
                    lines
                        .iter()
                        .all(|line| line.contains(says.unwrap_or_default())),
                    "{done}"
                );
            },
            GoesOn::Anonymous => {
                done.assert_sent_as(Credential::None);
                assert!(done.sign_in_lines().is_empty(), "{done}");
            },
            GoesOn::Stops(code) => done.assert_stopped(code),
        }
    }
    ci.sign_out();
}

// The server has no exchange. Kills an old server that the CLI asks for a token, or for which it
// asks GitHub, and a server without Plus whose answer reads as a project that gives no access.
#[tokio::test]
async fn a_server_with_no_exchange_works_as_before() {
    let as_before = (GoesOn::SignIn(None), GoesOn::Anonymous);
    let ci = Ci::new().await;
    let old = Script {
        version: OLD,
        ..Script::default()
    };
    assert_cells(&ci, &old, UNCLAIMED, as_before.0, as_before.1).await;
    ci.front.set(old);
    let done = ci.run(&RUN, UNCLAIMED).await;
    assert_eq!((done.asked_github(), done.exchanges()), (0, (0, 0)));
    ci.server.close().await;

    let ci = Ci::new().await;
    assert_cells(&ci, &without_plus(), UNCLAIMED, as_before.0, as_before.1).await;
    ci.server.close().await;
}

// An unclaimed project needs no credential, also when the server cannot check the job: it asks no
// GitHub about one. A stored sign-in claims it, as before.
#[tokio::test]
async fn an_unclaimed_project_works_as_before() {
    for (reaches_github, script) in [
        (true, Script::default()),
        // No key of GitHub's reaches this server.
        (false, Script::default()),
        // It trusts another GitHub.
        (
            true,
            claims(&[("iss", "https://github.example/_services/token")]),
        ),
    ] {
        let ci = Ci::with(reaches_github).await;
        ci.front.set(script.clone());
        let done = ci.run(&RUN, UNCLAIMED).await;
        done.assert_sent_as(Credential::None);
        assert!(!done.printed().contains("ci_access_unclaimed"), "{done}");
        ci.sign_in();
        ci.front.set(script);
        let done = ci.run(&RUN, UNCLAIMED).await;
        done.assert_sent_as(Credential::SignIn);
        assert!(done.sign_in_lines().is_empty(), "{done}");
        // The run claimed it, so the next one with no credential is refused.
        ci.front.set(Script::default());
        ci.sign_out();
        let done = ci.run(&RUN, UNCLAIMED).await;
        assert!(!done.output.status.success(), "{done}");
        ci.server.close().await;
    }
}

// Kills a wrong slug that makes a public project, and an access that is missing with a stored
// sign-in that goes unused or unsaid.
#[tokio::test]
async fn a_project_that_gives_no_access_stops_a_run() {
    let ci = Ci::new().await;
    let code = "ci_access_not_found";
    let says = GoesOn::SignIn(Some(code));
    assert_cells(&ci, &Script::default(), CLAIMED, says, GoesOn::Stops(code)).await;

    let done = ci.run(&RUN, NO_PROJECT).await;
    done.assert_stopped("ci_access_not_found");
    assert!(done.printed().contains(REPOSITORY), "{done}");
    assert!(done.printed().contains("Connections"), "{done}");
    assert_eq!(ci.status_of(NO_PROJECT).await, 404);
    // With a flag that makes projects, too.
    let args = [&RUN[..], &["--ci-on-the-fly"]].concat();
    let done = ci.run(&args, NO_PROJECT).await;
    done.assert_stopped("ci_access_not_found");
    assert_eq!(ci.status_of(NO_PROJECT).await, 404);
    ci.server.close().await;
}

// Kills a server that cannot check the job and stops one with a stored sign-in, and one that lets a
// job without it go on.
#[tokio::test]
async fn a_server_that_cannot_check_the_job_takes_a_sign_in() {
    let foreign = claims(&[("iss", "https://github.example/_services/token")]);
    for (reaches_github, script, project, code) in [
        (true, foreign, GRANTED, "oidc_issuer_refused"),
        (false, Script::default(), CLAIMED, "github_unreachable"),
    ] {
        let ci = Ci::with(reaches_github).await;
        let says = GoesOn::SignIn(Some(code));
        assert_cells(&ci, &script, project, says, GoesOn::Stops(code)).await;
        ci.server.close().await;
    }
}

// GitHub gives the job no token, or the host names Bencher Cloud's console, so there is no token to
// send. Kills a host that gets one all the same, and a job that stops at a project, or at a server,
// that needs none.
#[tokio::test]
async fn a_job_with_no_token_asks_whether_it_needs_one() {
    for (script, code, asks) in [
        (no_github_token(), "github_oidc_failed", 1),
        (cloud_console(), "server_answer_invalid", 0),
    ] {
        let ci = Ci::new().await;
        let says = GoesOn::SignIn(Some(code));
        assert_cells(&ci, &script, GRANTED, says, GoesOn::Stops(code)).await;
        ci.front.set(script.clone());
        let done = ci.run(&RUN, GRANTED).await;
        assert_eq!(done.asked_github(), asks, "{done}");
        assert_eq!(done.exchanges(), (0, 1), "{done}");
        ci.front.set(script.clone());
        ci.run(&RUN, NO_PROJECT).await.assert_stopped(code);
        ci.front.set(Script {
            exchange: without_plus().exchange,
            ..script.clone()
        });
        ci.run(&RUN, UNCLAIMED)
            .await
            .assert_sent_as(Credential::None);
        ci.front.set(script.clone());
        ci.run(&RUN, UNCLAIMED)
            .await
            .assert_sent_as(Credential::None);

        // The sign-in needs no answer to the question.
        ci.sign_in();
        ci.front.set(script);
        let done = ci.run(&RUN, UNCLAIMED).await;
        done.assert_sent_as(Credential::SignIn);
        assert_eq!(done.exchanges(), (0, 0), "{done}");
        ci.server.close().await;
    }
}

// Neither refusal says anything against the person: a clock is off, or many jobs share an address.
// Kills a stored sign-in that they stop, and a job without one that goes on.
#[tokio::test]
async fn a_refusal_that_is_not_about_the_person_takes_a_sign_in() {
    let ci = Ci::new().await;
    for (script, code) in [
        (
            claims(&[("aud", "https://other.example")]),
            "oidc_token_invalid",
        ),
        (
            Script {
                exchange: vec![Exchange::Refuses(429, Some("rate_limited")); ALWAYS],
                ..Script::default()
            },
            "rate_limited",
        ),
    ] {
        let says = GoesOn::SignIn(Some(code));
        assert_cells(&ci, &script, GRANTED, says, GoesOn::Stops(code)).await;
    }
    ci.server.close().await;
}

// Kills a refusal that says something against the job, or that the CLI does not know or cannot
// read, and that a stored sign-in or a run with no credential passes over. Kills an error over an
// answer that quotes a token in it.
#[tokio::test]
async fn any_other_refusal_stops_every_job() {
    let ci = Ci::new().await;
    let exchange = |exchange| Script {
        exchange: vec![exchange; ALWAYS],
        ..Script::default()
    };
    for (script, code) in [
        (
            claims(&[("event_name", "pull_request_target")]),
            "ci_event_refused",
        ),
        (
            claims(&[("repository", "octo-cat/other")]),
            "ci_access_name_mismatch",
        ),
        (
            exchange(Exchange::Refuses(500, Some("internal_error"))),
            "internal_error",
        ),
        // Only a path that is not there has a 404 with no code.
        (exchange(Exchange::Refuses(403, None)), "api_refused"),
        (exchange(Exchange::Refuses(405, None)), "api_refused"),
        (
            exchange(Exchange::Refuses(404, Some("a_code_of_a_later_server"))),
            "api_refused",
        ),
        (
            exchange(Exchange::Answers(
                201,
                r#""bencher_ci_000000000000000000000000000001""#,
            )),
            "api_response_invalid",
        ),
        (
            exchange(Exchange::Answers(
                201,
                r#"{"token": "bencher_ci_000000000000000000000000000001"}"#,
            )),
            "api_response_invalid",
        ),
        (
            Script {
                console_down: true,
                ..Script::default()
            },
            "internal_error",
        ),
    ] {
        let stops = GoesOn::Stops(code);
        assert_cells(&ci, &script, GRANTED, stops, stops).await;
    }
    ci.server.close().await;
}

// Kills a refusal without its code, its page, or what to do.
#[tokio::test]
async fn a_refusal_says_what_to_do() {
    let ci = Ci::new().await;
    for (script, project, words) in [
        (
            Script::default(),
            CLAIMED,
            &["ci_access_not_found", REPOSITORY, "Connections"][..],
        ),
        (
            no_github_token(),
            GRANTED,
            &["github_oidc_failed", "403", "id-token: write"],
        ),
        (
            cloud_console(),
            GRANTED,
            &["server_answer_invalid", "Bencher Cloud", "API key"],
        ),
    ] {
        ci.front.set(script);
        let done = ci.run(&RUN, project).await;
        for word in words {
            assert!(done.printed().contains(word), "{word}: {done}");
        }
        let page = format!("https://bencher.dev/docs/reference/errors/{}/", words[0]);
        assert!(done.printed().contains(&page), "{done}");
        // Its address is of this job alone.
        assert!(!done.printed().contains(GITHUB_PATH), "{done}");
    }
    ci.server.close().await;
}

// Kills advice about the job's permission when GitHub is down or answers with no token, an answer that
// is told as none, and a GitHub that never answers and holds the job.
#[tokio::test]
async fn a_github_that_gives_no_token_is_no_missing_permission() {
    let ci = Ci::new().await;
    let silent = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("Failed to bind");
    let silent = silent_url(silent);
    let closed = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("Failed to bind");
    let closed = format!("http://{}", closed.local_addr().expect("No address"));
    let no_answer = "GitHub did not answer when this job asked for a token";
    let no_token = "The CLI got no token for this job from GitHub";
    for (github, statuses, why) in [
        (None, vec![503; ALWAYS], no_answer),
        (Some(closed), Vec::new(), no_answer),
        (Some(silent), Vec::new(), no_answer),
        (None, vec![200; ALWAYS], no_token),
    ] {
        ci.front.set(Script {
            github: statuses,
            ..Script::default()
        });
        let mut command = ci.command(&RUN, GRANTED);
        command.args(["--timeout", "1"]);
        if let Some(github) = github {
            command.env(
                "ACTIONS_ID_TOKEN_REQUEST_URL",
                format!("{github}{GITHUB_PATH}"),
            );
        }
        let done = ci.finish(command).await;
        done.assert_stopped("github_oidc_failed");
        for word in [why, "Run the job again", "API key"] {
            assert!(done.printed().contains(word), "{word}: {done}");
        }
        assert!(!done.printed().contains("id-token"), "{done}");
    }
    ci.server.close().await;
}

/// The URL of a server that takes each connection and never answers.
fn silent_url(listener: TcpListener) -> String {
    let url = format!("http://{}", listener.local_addr().expect("No address"));
    drop(tokio::spawn(async move {
        while let Ok((mut stream, _addr)) = listener.accept().await {
            drop(tokio::spawn(async move {
                tokio::io::copy(&mut stream, &mut tokio::io::sink()).await
            }));
        }
    }));
    url
}

// Kills an error over an answer that hides that the server is away, or that quotes the answer, and
// a proxy's page that ends the job while the server restarts.
#[tokio::test]
async fn an_answer_that_is_not_the_servers_names_its_status() {
    let ci = Ci::new().await;
    let page = "<html>page-marker</html>";
    let run = async |exchange| {
        ci.front.set(Script {
            exchange,
            ..Script::default()
        });
        ci.finish(ci.command_of(&RUN, GRANTED, "2")).await
    };
    for (status, exchanges) in [(502, 2), (503, 2), (404, 1), (201, 1)] {
        let done = run(vec![Exchange::Answers(status, page); ALWAYS]).await;
        done.assert_stopped("api_response_invalid");
        assert_eq!(done.exchanges(), (exchanges, 0), "{done}");
        assert!(done.printed().contains(&format!("({status}")), "{done}");
        assert!(!done.printed().contains("page-marker"), "{done}");
    }
    let done = run(vec![Exchange::Answers(502, page)]).await;
    done.assert_sent_as(Credential::Ci);
    assert_eq!(done.exchanges(), (2, 0), "{done}");
    ci.server.close().await;
}

// A project that gives the job no access is no reason to stop a command that makes none. Kills one
// that stops where it worked before, or that does not say why it has no credential, and one that
// also passes over a refusal of the job, or over one that says nothing of the access.
#[tokio::test]
async fn a_command_that_makes_no_project_goes_on_without_access() {
    let ci = Ci::new().await;
    let dry_run = [&RUN[..], &["--dry-run"]].concat();
    let list = ["branch", "list", CLAIMED];
    let attach = ["run", "--job", JOB];
    for (args, project) in [
        (&list[..], CLAIMED),
        (&attach, CLAIMED),
        (&dry_run, CLAIMED),
        (&dry_run, NO_PROJECT),
    ] {
        ci.front.set(Script {
            failed_job: true,
            ..Script::default()
        });
        let done = ci.run(args, project).await;
        assert_eq!(done.output.status.success(), args != attach, "{done}");
        assert_eq!(done.credentials(), [Credential::None], "{done}");
        assert_eq!(done.exchanges(), (1, 0), "{done}");
        assert!(
            done.printed().contains(&format!(
                "got no CI token for project ({project}): ci_access_not_found. Going on with no credential."
            )),
            "{done}"
        );
        for (status, code) in [
            (403, "ci_event_refused"),
            (401, "oidc_token_invalid"),
            (429, "rate_limited"),
        ] {
            ci.front.set(Script {
                exchange: vec![Exchange::Refuses(status, Some(code))],
                ..Script::default()
            });
            ci.run(args, project).await.assert_stopped(code);
        }
    }
    assert_eq!(ci.status_of(NO_PROJECT).await, 404);
    // This one needs a credential.
    ci.front.set(Script::default());
    let done = ci.run(&["archive", "--branch", "main"], CLAIMED).await;
    done.assert_stopped("ci_access_not_found");
    ci.server.close().await;
}

// With `json_v1`, the first request of a run is its report. Kills a job that spends the time of its
// benchmark before it finds that it has to stop, and a dry run that asks for a token that it does
// not need.
#[tokio::test]
async fn a_job_that_has_to_stop_runs_no_benchmark() {
    let ci = Ci::new().await;
    let ran = ci.home.path().join("ran");
    let run = async |adapter: &str, flags: &[&str], project: &str| {
        let args = ["run", "--branch", "main", "--testbed", "localhost"];
        let args = [&args[..], &["--adapter", adapter], flags].concat();
        let mut command = ci.command(&args, project);
        command.env("BENCHER_CMD", "touch ran; cat results.json");
        ci.finish(command).await
    };
    for adapter in ["json", "json_v1"] {
        let done = run(adapter, &[], CLAIMED).await;
        done.assert_stopped("ci_access_not_found");
        assert!(!ran.exists(), "{adapter}: {done}");
    }
    let done = run("json_v1", &[], GRANTED).await;
    done.assert_sent_as(Credential::Ci);
    assert_eq!(done.exchanges(), (1, 0), "{done}");
    assert!(ran.exists(), "{done}");

    std::fs::remove_file(&ran).expect("Failed to remove the file");
    let done = run("json_v1", &["--dry-run"], CLAIMED).await;
    assert!(done.output.status.success(), "{done}");
    assert!(ran.exists(), "{done}");
    assert_eq!((done.asked_github(), done.exchanges()), (0, (0, 0)));
    ci.server.close().await;
}

// Kills a hint that reads the server's console again, and retries that nobody sees.
#[tokio::test]
async fn the_exchange_reads_the_console_once_and_says_when_it_tries_again() {
    let ci = Ci::new().await;
    ci.front.set(Script {
        session_only: true,
        ..Script::default()
    });
    let done = ci.run(&LIST, GRANTED).await;
    let hint = format!("Do this in the Bencher Console at {CONSOLE_URL}");
    assert!(done.printed().contains(&hint), "{done}");
    assert_eq!(done.requests_to(CONSOLE_PATH).len(), 1, "{done}");

    ci.front.set(Script {
        exchange: vec![Exchange::Refuses(500, Some("internal_error"))],
        ..Script::default()
    });
    let done = ci.finish(ci.command_of(&LIST, GRANTED, "2")).await;
    done.assert_sent_as(Credential::Ci);
    let stderr = String::from_utf8_lossy(&done.output.stderr);
    assert!(stderr.contains("Exchange attempt #1/2"), "{done}");
    ci.server.close().await;
}

// Kills a retry of what another attempt cannot change, a job with no sign-in that GitHub's own
// restart stops, and a stored sign-in that waits for the retries.
#[tokio::test]
async fn only_a_failure_that_can_pass_is_tried_again() {
    let ci = Ci::new().await;
    let run = async |script: &Script, project: &str| {
        ci.front.set(script.clone());
        ci.finish(ci.command_of(&RUN, project, "4")).await
    };
    let from_github = |status| Script {
        github: vec![status; ALWAYS],
        ..Script::default()
    };
    for (script, project, github, exchanges) in [
        (no_github_token(), GRANTED, 1, (0, 1)),
        // An answer with no token in it, and one that leads elsewhere.
        (from_github(200), GRANTED, 1, (0, 1)),
        (from_github(302), GRANTED, 1, (0, 1)),
        (Script::default(), CLAIMED, 1, (1, 0)),
    ] {
        let done = run(&script, project).await;
        assert!(done.requests_to(MOVED_PATH).is_empty(), "{done}");
        assert!(!done.output.status.success(), "{done}");
        assert_eq!(done.asked_github(), github, "{done}");
        assert_eq!(done.exchanges(), exchanges, "{done}");
    }

    let github_restarts = Script {
        github: vec![503],
        ..Script::default()
    };
    let done = run(&github_restarts, GRANTED).await;
    done.assert_sent_as(Credential::Ci);
    assert_eq!(done.asked_github(), 2, "{done}");
    assert_eq!(done.exchanges(), (1, 1), "{done}");

    ci.sign_in();
    let github_down = Script {
        github: vec![503; ALWAYS],
        ..Script::default()
    };
    let unreachable = Script {
        exchange: vec![Exchange::Refuses(503, Some("github_unreachable")); ALWAYS],
        ..Script::default()
    };
    for (script, exchanges) in [(github_down, (0, 0)), (unreachable, (1, 0))] {
        let done = run(&script, GRANTED).await;
        done.assert_sent_as(Credential::SignIn);
        assert_eq!(done.asked_github(), 1, "{done}");
        assert_eq!(done.exchanges(), exchanges, "{done}");
    }
    ci.server.close().await;
}

// Kills a CI token that is not renewed once the server refuses it, one that is renewed without end,
// and a command that changes its credential in the middle.
#[tokio::test]
async fn a_refused_token_is_renewed_once() {
    let ci = Ci::new().await;
    ci.sign_in();
    for (refused_tokens, succeeds) in [(1, true), (ALWAYS, false)] {
        ci.front.set(Script {
            refused_tokens,
            ..Script::default()
        });
        let done = ci.run(&RUN, GRANTED).await;
        assert_eq!(done.output.status.success(), succeeds, "{done}");
        assert_eq!(done.exchanges(), (2, 0), "{done}");
        assert_eq!(done.credentials(), [Credential::Ci], "{done}");
    }
    let done = ci.run(&RUN, GRANTED).await;
    assert!(
        done.printed().contains("Error Code: invalid_credential\n"),
        "{done}"
    );

    // The access ended meanwhile, and the stored sign-in does not take its place.
    ci.front.set(Script {
        exchange: vec![
            Exchange::Api,
            Exchange::Refuses(404, Some("ci_access_not_found")),
        ],
        refused_tokens: 1,
        ..Script::default()
    });
    let done = ci.run(&RUN, GRANTED).await;
    assert!(!done.output.status.success(), "{done}");
    assert!(
        done.printed().contains("Error Code: ci_access_not_found\n"),
        "{done}"
    );
    assert_eq!(done.credentials(), [Credential::Ci], "{done}");
    ci.server.close().await;
}

// Kills a CI token that counts as no credential, so that a run which the server knows is told to sign
// in, an exchange that gave no token and counts as one, and one that takes the stored sign-in with it.
#[tokio::test]
async fn a_failed_job_asks_for_a_sign_in_only_without_a_ci_token() {
    let ci = Ci::new().await;
    for (project, credential, message) in [
        (
            GRANTED,
            Credential::Ci,
            "Remote job failed: Unknown error\n",
        ),
        (
            UNCLAIMED,
            Credential::None,
            "Remote job failed. Its output is shown only to a signed-in reader",
        ),
        // The project gives the job no access, and the stored sign-in stands in
        (
            CLAIMED,
            Credential::SignIn,
            "Remote job failed: Unknown error\n",
        ),
    ] {
        if credential == Credential::SignIn {
            ci.sign_in();
        }
        ci.front.set(Script {
            failed_job: true,
            ..Script::default()
        });
        let done = ci.run(&["run", "--job", JOB], project).await;
        assert!(!done.output.status.success(), "{done}");
        assert_eq!(done.credentials(), [credential], "{done}");
        assert!(done.printed().contains(message), "{done}");
    }
    ci.server.close().await;
}

// The whole of a job with no secret on a private project, whose report names the access. Kills a
// console URL that is read twice, or with the job's credential.
#[tokio::test]
async fn a_run_needs_no_secret() {
    let ci = Ci::new().await;
    ci.write("profile.txt", "a profile");
    let args = [&RUN[..], &["--artifact", "profile.txt"]].concat();
    let done = ci.run(&args, GRANTED).await;
    done.assert_sent_as(Credential::Ci);
    assert_eq!(done.asked_github(), 1, "{done}");
    assert_eq!(done.exchanges(), (1, 0), "{done}");
    let console = done.requests_to(CONSOLE_PATH);
    assert_eq!(console.len(), 1, "{done}");
    assert!(
        console
            .iter()
            .all(|request| request.credential() == Credential::None),
        "{done}"
    );
    assert!(
        done.printed().contains(&format!(
            "{CONSOLE_URL}/console/projects/{GRANTED}/reports/"
        )),
        "{done}"
    );

    let reports: Value = ci
        .server
        .client
        .get(
            ci.server
                .api_url(&format!("/v0/projects/{GRANTED}/reports")),
        )
        .headers(bencher_api_tests::bearer(ci.owner.token.as_ref()))
        .send()
        .await
        .expect("Request failed")
        .json()
        .await
        .expect("Invalid reports");
    let access = reports.pointer("/0/ci_access/uuid");
    assert!(access.is_some_and(Value::is_string), "{reports}");
    ci.server.close().await;
}

// Kills a run that asks the exchange for no project, or for another, when the image names it.
#[tokio::test]
async fn an_image_names_the_project_of_the_job() {
    let ci = Ci::new().await;
    let image = format!("localhost:6610/{GRANTED}/bench:v1");
    let mut command = ci.command(&["run", "--image", &image, "--detach"], GRANTED);
    command.env_remove("BENCHER_PROJECT");
    let done = ci.finish(command).await;
    let exchange = done.requests_to(&format!("/v0/projects/{GRANTED}/ci/tokens"));
    assert_eq!(exchange.len(), 1, "{done}");
    assert_eq!(done.credentials(), [Credential::Ci], "{done}");

    // The project that the run names goes first.
    let image = format!("localhost:6610/{CLAIMED}/bench:v1");
    let done = ci
        .run(&["run", "--image", &image, "--detach"], GRANTED)
        .await;
    let exchange = done.requests_to(&format!("/v0/projects/{GRANTED}/ci/tokens"));
    assert_eq!(exchange.len(), 1, "{done}");
    assert_eq!(done.exchanges(), (1, 0), "{done}");
    ci.server.close().await;
}

// Kills a run with no project in hand that asks for a token, which it could not exchange.
#[tokio::test]
async fn a_run_with_no_project_asks_for_no_token() {
    let ci = Ci::new().await;
    let mut command = ci.command(&RUN, GRANTED);
    command.env_remove("BENCHER_PROJECT");
    let done = ci.finish(command).await;
    assert_eq!(done.credentials(), [Credential::None], "{done}");
    assert_eq!(done.asked_github(), 0, "{done}");
    ci.server.close().await;
}

// `--branch` alone takes the CI token. Kills another dimension that does, `bencher unarchive` that
// does, and a command that needs a credential and goes on with none.
#[tokio::test]
async fn an_archived_branch_takes_the_ci_token() {
    let ci = Ci::new().await;
    ci.run(&RUN, GRANTED).await.assert_sent_as(Credential::Ci);
    ci.sign_in();
    let done = ci.run(&["archive", "--branch", "main"], GRANTED).await;
    done.assert_sent_as(Credential::Ci);
    for args in [
        ["unarchive", "--branch", "main"],
        ["archive", "--testbed", "localhost"],
        ["archive", "--benchmark", "bench"],
        ["archive", "--measure", "latency"],
    ] {
        let done = ci.run(&args, GRANTED).await;
        done.assert_sent_as(Credential::SignIn);
        assert_eq!(done.asked_github(), 0, "{done}");
        assert_eq!(done.exchanges(), (0, 0), "{done}");
    }

    ci.sign_out();
    ci.run(&["archive", "--branch", "main"], GRANTED)
        .await
        .assert_sent_as(Credential::Ci);
    let done = ci
        .run(&["archive", "--testbed", "localhost"], GRANTED)
        .await;
    done.assert_stopped("credential_missing");
    let old = Script {
        version: OLD,
        ..Script::default()
    };
    for script in [without_plus(), old] {
        ci.front.set(script);
        let done = ci.run(&["archive", "--branch", "main"], GRANTED).await;
        done.assert_stopped("credential_missing");
    }
    ci.server.close().await;
}

// Kills a command that the API refuses the token on and that asks for one.
#[tokio::test]
async fn any_other_command_keeps_its_credentials() {
    let ci = Ci::new().await;
    ci.sign_in();
    for args in [
        ["project", "view", GRANTED].as_slice(),
        &["report", "list", GRANTED],
        &["testbed", "list", GRANTED],
    ] {
        let done = ci.run(args, GRANTED).await;
        done.assert_sent_as(Credential::SignIn);
        assert_eq!(done.asked_github(), 0, "{done}");
    }
    ci.server.close().await;
}

// `--insecure-host` is about the API's certificate. Kills a CLI that sends the job's credential to
// whoever answers for GitHub.
#[tokio::test]
async fn an_insecure_host_is_not_an_insecure_github() {
    let ci = Ci::new().await;
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("Failed to bind");
    let address = listener.local_addr().expect("No address");
    let acceptor = crate::auth::tls_acceptor();
    let read = Arc::new(Mutex::new(Vec::new()));
    let kept = Arc::clone(&read);
    drop(tokio::spawn(async move {
        while let Ok((stream, _addr)) = listener.accept().await {
            if let Ok(mut stream) = acceptor.accept(stream).await
                && let Some(request) = read_request(&mut stream).await
            {
                kept.lock().expect("Poisoned").push(request);
            }
        }
    }));
    let mut command = ci.command(&RUN, GRANTED);
    command.arg("--insecure-host").env(
        "ACTIONS_ID_TOKEN_REQUEST_URL",
        format!("https://{address}{GITHUB_PATH}"),
    );
    let done = ci.finish(command).await;
    done.assert_stopped("github_oidc_failed");
    assert!(read.lock().expect("Poisoned").is_empty(), "{done}");
    ci.server.close().await;
}
