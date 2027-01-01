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
//! what a test asks of it. A script on the `PATH` stands in for Docker.

use std::{
    os::unix::fs::{PermissionsExt as _, symlink},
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
pub const NEW: &str = "0.6.25";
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
const NO_PROJECT_UUID: &str = "5f1c1b9a-3f0e-4f43-9d3b-0c6f5f6a7e21";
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
/// A run whose adapter names the version of its results, so that it reads no project for it.
const RUN_V1: [&str; 9] = [
    "run",
    "--branch",
    "main",
    "--testbed",
    "localhost",
    "--adapter",
    "json_v1",
    "--file",
    "results.json",
];
/// The file with the event of a job, and the one that its benchmark leaves.
const EVENT: &str = "event.json";
const BENCHMARK_RAN: &str = "ran";
const LIST: [&str; 3] = ["branch", "list", GRANTED];
/// How the path ends that Docker's password comes from.
const CREDENTIALS_PATH: &str = "/registry/credentials";
/// The registry of the test server, whose port is its own.
const REGISTRY: &str = "localhost:6610";
/// A script that keeps what Docker gets: its arguments, a line for each, and its standard input.
const DOCKER_KEEPS: &str = r#"printf '%s\n' "$@" > "$HOME/docker.args"
/bin/cat > "$HOME/docker.stdin""#;
/// A script that prints what Docker does when it signs in.
const DOCKER_SIGNS_IN: &str = "echo 'Login Succeeded'
echo 'WARNING! Your credentials are stored unencrypted.' >&2";
const DOCKER_REFUSAL: &str =
    "Error response from daemon: Get \"http://localhost:6610/v2/\": denied";
/// Docker's config in the home, and one in another directory.
const DOCKER_CONFIG: &str = ".docker/config.json";
const OTHER_DOCKER_CONFIG: &str = "other/config.json";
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
    granted: TestProject,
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
            granted,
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

    /// A run in a job whose GitHub gives it no token, with a file that holds its event, if any. Its
    /// benchmark leaves a file, and each of its requests may have a second attempt.
    fn job_with_event(&self, args: &[&str], project: &str, event: Option<&str>) -> Command {
        let _missing = std::fs::remove_file(self.home.path().join(BENCHMARK_RAN));
        let _missing = std::fs::remove_file(self.home.path().join(EVENT));
        if let Some(event) = event {
            self.write(EVENT, event);
        }
        let mut command = self.command_of(args, project, "2");
        command
            .env_remove("ACTIONS_ID_TOKEN_REQUEST_URL")
            .env_remove("ACTIONS_ID_TOKEN_REQUEST_TOKEN")
            .env("CI", "true")
            .env("GITHUB_EVENT_PATH", self.home.path().join(EVENT))
            .env("BENCHER_CMD", format!("echo ran > {BENCHMARK_RAN}"));
        command
    }

    /// [`Self::job_with_event`] in a private repository.
    fn private_job(&self, args: &[&str], project: &str) -> Command {
        self.job_with_event(args, project, Some(&private_event()))
    }

    fn benchmark_ran(&self) -> bool {
        self.home.path().join(BENCHMARK_RAN).exists()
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

    /// Put a Docker that runs `script` on the `PATH` of [`Self::auth_docker`], or none.
    fn docker(&self, script: Option<&str>) {
        for name in ["bin/docker", "docker.args", "docker.stdin"] {
            let _missing = std::fs::remove_file(self.home.path().join(name));
        }
        if let Some(script) = script {
            self.write("bin/docker", &format!("#!/bin/sh\n{script}\n"));
            let docker = self.home.path().join("bin/docker");
            std::fs::set_permissions(docker, std::fs::Permissions::from_mode(0o755))
                .expect("Failed to make the script executable");
        }
    }

    /// What Docker got, if it ran.
    fn docker_got(&self, name: &str) -> Option<String> {
        std::fs::read_to_string(self.home.path().join(name)).ok()
    }

    /// `bencher auth docker` in a GitHub Actions job, or outside of one.
    async fn auth_docker(&self, flags: &[&str], in_actions: bool, project: &str) -> Done {
        let flags = [&["--project", project], flags].concat();
        self.finish(self.docker_command(&flags, in_actions, "1"))
            .await
    }

    /// `bencher auth docker`, for the granted project unless a flag names another.
    fn docker_command(&self, flags: &[&str], in_actions: bool, attempts: &str) -> Command {
        let args = [&["auth", "docker"], flags].concat();
        let mut command = self.command_of(&args, GRANTED, attempts);
        command.env("PATH", self.home.path().join("bin"));
        if !in_actions {
            command.env_remove("GITHUB_ACTIONS");
        }
        command
    }

    /// The status of Docker's own request for a token to push to the project with.
    async fn registry_status(&self, username: &str, password: &str) -> u16 {
        self.server
            .client
            .get(self.server.api_url("/v0/auth/oci/token"))
            .query(&[
                ("service", REGISTRY),
                ("scope", &format!("repository:{username}:pull,push")),
            ])
            .basic_auth(username, Some(password))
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

    /// How many times the command read a project.
    fn project_reads(&self) -> usize {
        let reads = self.seen.iter();
        reads
            .filter(|request| request.method == "GET" && is_project(request.path()))
            .count()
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
    /// The status and the body for a request for Docker's password, in place of the API's.
    credential: Option<(u16, String)>,
    /// The statuses that a proxy answers such a request with in turn, before the API gets one.
    registry_outages: Vec<u16>,
    /// The status and the body for a read of a project, in place of the API's.
    project: Option<(u16, String)>,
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
            credential: None,
            registry_outages: Vec::new(),
            project: None,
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
            path if path.ends_with(CREDENTIALS_PATH) && !script.registry_outages.is_empty() => {
                Some((
                    script.registry_outages.remove(0),
                    "<html></html>".to_owned(),
                ))
            },
            path if path.ends_with(CREDENTIALS_PATH) => script.credential.clone(),
            path if request.method == "GET" && is_project(path) => script.project.clone(),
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

/// Whether the path is of a project itself, and not of what it holds.
fn is_project(path: &str) -> bool {
    path.strip_prefix("/v0/projects/")
        .is_some_and(|project| !project.contains('/'))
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
    let (away, invalid) = ("api_unreachable", "api_response_invalid");
    for (status, exchanges, code) in [
        (502, 2, away),
        (503, 2, away),
        (504, 2, away),
        (500, 2, invalid),
        (404, 1, invalid),
        (201, 1, invalid),
    ] {
        let done = run(vec![Exchange::Answers(status, page); ALWAYS]).await;
        done.assert_stopped(code);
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

// Kills a server that writes into the person's terminal through the line that says of a new try, or
// through the error at the end.
#[tokio::test]
async fn a_failed_attempt_prints_nothing_that_a_terminal_acts_on() {
    const HOSTILE: &str = r#"{"request_id": "request", "error_code": "internal_error", "message": "a \u001b[31m b\r c\u0007"}"#;
    let ci = Ci::new().await;
    ci.docker(Some(DOCKER_KEEPS));
    ci.front.set(Script {
        exchange: vec![Exchange::Answers(500, HOSTILE); ALWAYS],
        ..Script::default()
    });
    let exchange = ci.finish(ci.command_of(&LIST, GRANTED, "2")).await;
    ci.front.set(Script {
        credential: Some((500, HOSTILE.to_owned())),
        ..Script::default()
    });
    let send = ci.finish(ci.docker_command(&[], true, "2")).await;
    // The last attempt of a send has a line too
    for (done, attempt, count) in [
        (exchange, "Exchange attempt #1/2", 2),
        (send, "Send attempt #1/2", 3),
    ] {
        assert!(!done.output.status.success(), "{done}");
        let printed = done.printed();
        assert!(printed.contains(attempt), "{done}");
        assert_eq!(printed.matches("a [31m b c").count(), count, "{done}");
        assert!(
            !printed.contains(|c: char| c.is_control() && c != '\n'),
            "{printed:?}"
        );
    }
    ci.server.close().await;
}

// Kills a server whose version reaches the terminal as it was sent, in the warning about another version.
#[tokio::test]
async fn the_version_of_a_server_prints_nothing_that_a_terminal_acts_on() {
    let ci = Ci::new().await;
    ci.front.set(Script {
        version: "0.6.25\u{1b}[31m\r\u{7}",
        ..Script::default()
    });
    for args in [&LIST[..], &RUN] {
        let done = ci.run(args, UNCLAIMED).await;
        let printed = done.printed();
        assert!(
            printed.contains("server version is 0.6.25[31m, but"),
            "{done}"
        );
        assert!(
            !printed.contains(|c: char| c.is_control() && c != '\n'),
            "{printed:?}"
        );
    }
    ci.server.close().await;
}

// The exchange reads the server's console first, to know whose server it is. Kills a job that goes on
// with a stored sign-in when nobody can say, one that asks GitHub all the same, and an error with no
// host or with another code.
#[tokio::test]
async fn a_console_that_cannot_be_read_stops_a_job() {
    let ci = Ci::new().await;
    for is_signed_in in [false, true] {
        if is_signed_in {
            ci.sign_in();
        }
        for (script, code) in [
            (
                Script {
                    console_down: true,
                    ..Script::default()
                },
                "internal_error",
            ),
            (
                Script {
                    console: Some("not a URL"),
                    ..Script::default()
                },
                "api_response_invalid",
            ),
        ] {
            ci.front.set(script);
            let done = ci.run(&RUN, GRANTED).await;
            done.assert_stopped(code);
            let host = ci.front.url.strip_prefix("http://").expect("Not HTTP");
            assert!(done.printed().contains(host), "{done}");
            assert_eq!(done.asked_github(), 0, "{done}");
            assert_eq!(done.exchanges(), (0, 0), "{done}");
            assert!(done.output.stdout.is_empty(), "{done}");
        }
    }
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

/// The lines that can say when a credential ends that was made between the two times.
fn signed_in_lines(before: DateTime, after: DateTime) -> Vec<String> {
    let minute = chrono::Duration::minutes(1);
    std::iter::successors(Some(before), |time| Some(*time + minute))
        .take_while(|time| time.timestamp() < after.timestamp())
        .chain([after])
        .map(|made| {
            let end = (made + chrono::Duration::minutes(30)).into_inner();
            format!(
                "Docker is signed in to {REGISTRY} for {GRANTED} until {} UTC.\n",
                end.format("%H:%M")
            )
        })
        .collect()
}

// Kills a password among the arguments, in the output, or cut on its way, a key or a sign-in handed
// to Docker in its place, a second line on stderr, such as Docker's own, a project that is named as
// it was typed, and one from the environment that is not read.
#[tokio::test]
async fn docker_gets_the_password_on_its_standard_input() {
    let ci = Ci::new().await;
    ci.docker(Some(&format!("{DOCKER_KEEPS}\n{DOCKER_SIGNS_IN}")));
    let key = ci.owner.token.clone();
    let uuid = ci.granted.uuid.to_string();
    let with_key = ["--project", GRANTED, "--key", key.as_str()];
    let by_slug = ["--project", GRANTED];
    let by_uuid = ["--project", uuid.as_str()];
    for (flags, in_actions, signed_in, credential) in [
        (&with_key[..], true, true, Credential::Key),
        (&by_slug, true, true, Credential::Ci),
        (&by_uuid, true, false, Credential::Ci),
        // `BENCHER_PROJECT` names the project.
        (&[], false, true, Credential::SignIn),
    ] {
        if signed_in {
            ci.sign_in();
        } else {
            ci.sign_out();
        }
        let before = DateTime::now();
        let done = ci.finish(ci.docker_command(flags, in_actions, "1")).await;
        let lines = signed_in_lines(before, DateTime::now());
        done.assert_sent_as(credential);
        assert!(done.output.stdout.is_empty(), "{done}");
        let stderr = String::from_utf8_lossy(&done.output.stderr).into_owned();
        assert!(lines.contains(&stderr), "{lines:?}: {done}");

        assert_eq!(
            ci.docker_got("docker.args").as_deref(),
            Some(&*format!(
                "login\n--username\n{GRANTED}\n--password-stdin\n--\n{REGISTRY}\n"
            ))
        );
        let password = ci.docker_got("docker.stdin").expect("Docker got nothing");
        assert_eq!(ci.registry_status(GRANTED, &password).await, 200);
    }
    ci.server.close().await;
}

// Kills a failure of Docker that reads as a sign-in, has no code, or hides what Docker said.
#[tokio::test]
async fn a_docker_that_does_not_sign_in_says_why() {
    let ci = Ci::new().await;
    let refusal = format!("echo '{DOCKER_REFUSAL}' >&2\nexit 1");
    for (script, says) in [
        (None, "on your `PATH`"),
        (Some(format!("{DOCKER_KEEPS}\n{refusal}")), DOCKER_REFUSAL),
        // Something ended it before it could say why.
        (Some("kill -9 $$".to_owned()), "signal: 9"),
    ] {
        ci.docker(script.as_deref());
        let done = ci.auth_docker(&[], true, GRANTED).await;
        assert!(!done.output.status.success(), "{done}");
        let printed = all(&done.output);
        assert!(
            printed.contains("Error Code: docker_login_failed\n") && printed.contains(says),
            "{script:?}: {done}"
        );
        assert!(!printed.contains("is signed in"), "{done}");
    }
    ci.server.close().await;
}

// Kills the password in an error of Docker's, in any form that a credential helper printed it, on
// its standard output, which Docker quotes, or on its standard error. Kills an error that hides why
// the helper failed.
#[tokio::test]
async fn a_docker_that_prints_the_password_shows_none() {
    let ci = Ci::new().await;
    let helper = "Docker could not store the credential";
    for (prints, says) in [
        // The helper's marker stands for a password in another form.
        (
            r#"echo "helper-marker" >&2
echo "error storing credentials - err: exit status 1, out: \`helper-marker $password
helper-marker\`" >&2"#,
            [helper, "credential: exit status 1."],
        ),
        (
            r#"echo "Error saving credentials: error storing credentials - err: exec: \"docker-credential-pass\": executable file not found in \$PATH, out: \`helper-marker\`" >&2"#,
            [helper, "executable file not found in $PATH"],
        ),
        // Docker reads from the helper too.
        (
            r#"echo "error getting credentials - err: exit status 1, out: \`helper-marker\`" >&2"#,
            [helper, "credential: exit status 1."],
        ),
        // Nothing says where Docker's own part ends.
        (
            r#"echo "error storing credentials - err: exit status 1 helper-marker" >&2"#,
            [helper, "credential. Check"],
        ),
        (
            r#"echo "Error saving credentials: helper-marker" >&2"#,
            [helper, "credHelpers"],
        ),
        (
            r#"echo "denied for $password and $password" >&2"#,
            [
                "denied for <password> and <password>",
                "`docker login` failed",
            ],
        ),
    ] {
        ci.docker(Some(&format!(
            "[ \"$1\" = login ] || exit 0\npassword=\"$(/bin/cat)\"\n{prints}\nexit 1"
        )));
        // The front checks that no output holds a password.
        let done = ci.auth_docker(&[], true, GRANTED).await;
        assert!(!done.output.status.success(), "{done}");
        let printed = done.printed();
        assert!(
            printed.contains("Error Code: docker_login_failed\n"),
            "{done}"
        );
        for says in says {
            assert!(printed.contains(says), "{says}: {done}");
        }
        assert!(!printed.contains("helper-marker"), "{done}");
    }
    ci.server.close().await;
}

/// A Docker that signs in, prints `warning` each time that it reads its config, and writes a new one
/// with nothing else in it, as Docker does after one that it cannot read.
fn docker_that_warns(warning: &str) -> String {
    format!(
        r#"echo "{warning}" >&2
[ "$1" = login ] || exit 0
echo '{{}}' > "${{DOCKER_CONFIG:-$HOME/.docker}}/config.json"
{DOCKER_KEEPS}
{DOCKER_SIGNS_IN}"#
    )
}

// Kills a sign-in over a config that Docker cannot parse, which loses every other sign-in in it. The
// warnings are those of Docker 29.1.3 and 25.0.5, and the second config is valid JSON.
#[tokio::test]
async fn a_config_that_docker_cannot_parse_is_left_alone() {
    let ci = Ci::new().await;
    for (config, warning) in [
        (
            r#"{"auths":{"ghcr.io":{"auth":"dTpw"}},}"#,
            "Error parsing config file (config.json): invalid character '}' looking for beginning of object key string",
        ),
        (
            r#"{"auths":{"ghcr.io":{"auth":"dTpw"}},"experimental":true}"#,
            "Error loading config file: config.json: json: cannot unmarshal bool into Go struct field ConfigFile.experimental of type string",
        ),
    ] {
        ci.write(DOCKER_CONFIG, config);
        ci.docker(Some(&docker_that_warns(&format!("WARNING: {warning}"))));
        let done = ci.auth_docker(&[], true, GRANTED).await;
        assert!(!done.output.status.success(), "{done}");
        let printed = done.printed();
        assert!(
            printed.contains("Error Code: docker_login_failed\n") && printed.contains(warning),
            "{done}"
        );
        assert_eq!(ci.docker_got(DOCKER_CONFIG).as_deref(), Some(config));
        assert_eq!(ci.docker_got("docker.stdin"), None, "{done}");
    }
    ci.server.close().await;
}

// Kills a sign-in over a config that cannot be read, about which Docker 25.0.5 says nothing, and a
// look at another config than Docker's. A link to itself is one that root cannot read either.
#[tokio::test]
async fn a_config_that_cannot_be_read_is_left_alone() {
    let ci = Ci::new().await;
    ci.docker(Some(&format!("{DOCKER_KEEPS}\n{DOCKER_SIGNS_IN}")));
    for (unreadable, other) in [
        (DOCKER_CONFIG, OTHER_DOCKER_CONFIG),
        (OTHER_DOCKER_CONFIG, DOCKER_CONFIG),
    ] {
        for name in [DOCKER_CONFIG, OTHER_DOCKER_CONFIG] {
            let _missing = std::fs::remove_file(ci.home.path().join(name));
        }
        ci.write(other, "{}");
        let config = ci.home.path().join(unreadable);
        let dir = config.parent().expect("No directory");
        std::fs::create_dir_all(dir).expect("Failed to make a directory");
        symlink(&config, &config).expect("Failed to make a link");
        // Docker reads an empty name as none.
        for named in [None, Some(""), Some("other")] {
            let names_other = named == Some("other");
            let _missing = std::fs::remove_file(ci.home.path().join("docker.stdin"));
            let mut command = ci.docker_command(&[], true, "1");
            if let Some(name) = named {
                let dir = names_other.then(|| ci.home.path().join(name));
                command.env("DOCKER_CONFIG", dir.unwrap_or_default());
            }
            let done = ci.finish(command).await;
            if names_other == (unreadable == OTHER_DOCKER_CONFIG) {
                assert!(!done.output.status.success(), "{done}");
                let printed = done.printed();
                assert!(
                    printed.contains("Error Code: docker_login_failed\n")
                        && printed.contains(&*config.to_string_lossy()),
                    "{done}"
                );
                assert_eq!(ci.docker_got("docker.stdin"), None, "{done}");
            } else {
                assert!(done.output.status.success(), "{done}");
                assert!(ci.docker_got("docker.stdin").is_some(), "{done}");
            }
        }
    }
    ci.server.close().await;
}

// Kills a Docker that is refused for the question about its config: Docker 20.10 has no such command,
// and answers with a usage that names a "kubeconfig file". Kills one that is refused for a warning
// about anything else, or for one about its config that is no error.
#[tokio::test]
async fn a_docker_that_cannot_say_how_its_config_is_signs_in() {
    let ci = Ci::new().await;
    ci.docker(Some(&format!(
        r#"echo 'WARNING: Error loading a plugin: docker-buildx' >&2
echo 'WARNING: The config file of Docker is readable by others' >&2
if [ "$1" != login ]; then
echo 'export      Export a context to a tar or kubeconfig file' >&2
exit 1
fi
{DOCKER_KEEPS}
{DOCKER_SIGNS_IN}"#
    )));
    let done = ci.auth_docker(&[], true, GRANTED).await;
    done.assert_sent_as(Credential::Ci);
    assert!(ci.docker_got("docker.stdin").is_some(), "{done}");
    ci.server.close().await;
}

// Kills a password in the error about an answer that the CLI cannot read, which quotes it.
#[tokio::test]
async fn an_answer_that_cannot_be_read_shows_no_password() {
    let ci = Ci::new().await;
    ci.docker(Some(DOCKER_KEEPS));
    let password = json!("eyJhIjoxfQ.eyJhIjoxfQ.c2ln").to_string();
    for (flags, status, body) in [
        (&[][..], 201, &password),
        (&["--strict"], 201, &password),
        // A proxy answers in place of the server.
        (&[], 404, &"<html>eyJ</html>".to_owned()),
    ] {
        ci.front.set(Script {
            credential: Some((status, body.clone())),
            ..Script::default()
        });
        // The front checks that no output holds a password.
        let done = ci.auth_docker(flags, true, GRANTED).await;
        assert!(!done.output.status.success(), "{done}");
        let printed = done.printed();
        assert!(
            printed.contains("Error Code: api_response_invalid\n")
                && printed.contains(GRANTED)
                && printed.contains(&format!("({status}")),
            "{done}"
        );
        assert_eq!(ci.docker_got("docker.args"), None, "{done}");
    }
    ci.server.close().await;
}

// Kills a request that fails without a word before it is sent again, as a server restarts.
#[tokio::test]
async fn a_server_that_restarts_is_asked_again_aloud() {
    let ci = Ci::new().await;
    ci.docker(Some(DOCKER_KEEPS));
    ci.front.set(Script {
        credential: Some(refusal(503, None)),
        ..Script::default()
    });
    let done = ci.finish(ci.docker_command(&[], true, "2")).await;
    assert!(!done.output.status.success(), "{done}");
    let printed = done.printed();
    for attempt in ["Send attempt #1/2: 503", "Send attempt #2/2: 503"] {
        assert!(printed.contains(attempt), "{attempt}: {done}");
    }
    assert_eq!(ci.docker_got("docker.args"), None, "{done}");
    ci.server.close().await;
}

// Kills a job that ends, and whose image is not pushed, because a proxy answers once for a server that
// restarts, and a code that blames the answer when the server does not come back.
#[tokio::test]
async fn a_proxy_that_answers_for_the_registry_is_asked_again() {
    let ci = Ci::new().await;
    ci.docker(Some(DOCKER_KEEPS));
    let run = async |outages| {
        ci.front.set(Script {
            registry_outages: outages,
            ..Script::default()
        });
        ci.finish(ci.docker_command(&[], true, "2")).await
    };
    for status in [502, 503, 504] {
        let done = run(vec![status; 2]).await;
        assert!(!done.output.status.success(), "{done}");
        let printed = done.printed();
        assert!(
            printed.contains("Error Code: api_unreachable\n")
                && printed.contains(&status.to_string())
                && printed.contains("Send attempt #2/2"),
            "{done}"
        );
        assert_eq!(ci.docker_got("docker.args"), None, "{done}");
    }
    for status in [502, 503, 504] {
        let done = run(vec![status]).await;
        done.assert_sent_as(Credential::Ci);
        assert!(ci.docker_got("docker.stdin").is_some(), "{done}");
    }
    ci.server.close().await;
}

// Kills a password that Docker never read and whose broken pipe hides what Docker said, or that a
// Docker which signs in to nothing takes as read. A pipe holds less than this password.
#[tokio::test]
async fn a_docker_that_reads_no_password_does_not_sign_in() {
    let ci = Ci::new().await;
    ci.front.set(Script {
        credential: Some((
            201,
            json!({
                "registry": REGISTRY,
                "username": GRANTED,
                "password": format!("eyJhIjoxfQ.{}.c2ln", "YWFh".repeat(1 << 16)),
                "creation": DateTime::now(),
                "expiration": DateTime::now(),
            })
            .to_string(),
        )),
        ..Script::default()
    });
    for (script, says) in [
        (
            format!("echo '{DOCKER_REFUSAL}' >&2\nexit 1"),
            DOCKER_REFUSAL,
        ),
        (DOCKER_SIGNS_IN.to_owned(), "the password"),
    ] {
        ci.docker(Some(&script));
        let done = ci.auth_docker(&[], true, GRANTED).await;
        assert!(!done.output.status.success(), "{done}");
        let printed = all(&done.output);
        assert!(
            printed.contains("Error Code: docker_login_failed\n") && printed.contains(says),
            "{done}"
        );
    }
    ci.server.close().await;
}

// Kills a project that is not there, or any refusal with no code, that reads as an older server.
#[tokio::test]
async fn a_refused_password_keeps_the_code_of_the_api() {
    let ci = Ci::new().await;
    ci.docker(Some(DOCKER_KEEPS));
    let key = ci.owner.token.clone();
    let done = ci
        .auth_docker(&["--key", key.as_str()], false, NO_PROJECT)
        .await;
    assert!(!done.output.status.success(), "{done}");
    assert!(
        done.printed().contains("Error Code: project_not_found\n"),
        "{done}"
    );
    ci.front.set(Script {
        credential: Some(refusal(400, None)),
        ..Script::default()
    });
    let done = ci.auth_docker(&[], true, GRANTED).await;
    assert!(!done.output.status.success(), "{done}");
    assert!(
        done.printed().contains("Error Code: api_refused\n"),
        "{done}"
    );
    assert_eq!(ci.docker_got("docker.args"), None, "{done}");
    ci.server.close().await;
}

// Kills an older server that is asked for a credential, or that reads as a missing key, and a server
// without Bencher Plus that reads as a missing project or key, or as one to upgrade.
#[tokio::test]
async fn an_older_server_says_so() {
    let ci = Ci::new().await;
    ci.docker(Some(DOCKER_KEEPS));
    let key = ci.owner.token.clone();
    let key = ["--key", key.as_str()];
    let old = Script {
        version: OLD,
        ..Script::default()
    };
    let without_plus = Script {
        credential: Some(refusal(404, None)),
        ..without_plus()
    };
    for (script, has_plus) in [(old, true), (without_plus, false)] {
        for (flags, in_actions, signed_in) in [
            (&key[..], false, false),
            (&[], false, true),
            (&[], true, true),
            (&[], true, false),
        ] {
            if signed_in {
                ci.sign_in();
            } else {
                ci.sign_out();
            }
            ci.front.set(script.clone());
            let done = ci.auth_docker(flags, in_actions, GRANTED).await;
            assert!(!done.output.status.success(), "{done}");
            let printed = all(&done.output);
            assert!(
                printed.contains("Error Code: registry_login_needs_newer_server\n")
                    && printed.contains(&format!("v{}", script.version))
                    && printed.contains("Upgrade the server") == has_plus
                    && printed.contains("has no Bencher Plus") != has_plus,
                "{done}"
            );
            // Without a credential there is nothing to ask with.
            let asks = usize::from(!has_plus && (signed_in || !flags.is_empty()));
            let asked = done
                .seen
                .iter()
                .filter(|request| request.path().ends_with(CREDENTIALS_PATH));
            assert_eq!(asked.count(), asks, "{done}");
            assert_eq!(ci.docker_got("docker.args"), None, "{done}");
        }
    }
    ci.server.close().await;
}

// Kills a request with no credential, and a Docker that runs with no password.
#[tokio::test]
async fn no_credential_signs_docker_in_to_nothing() {
    let ci = Ci::new().await;
    ci.docker(Some(DOCKER_KEEPS));
    for in_actions in [false, true] {
        let done = ci.auth_docker(&[], in_actions, UNCLAIMED).await;
        done.assert_stopped("credential_missing");
        assert_eq!(ci.docker_got("docker.args"), None, "{done}");
    }
    ci.server.close().await;
}

/// What GitHub says of a private repository in the event of its job.
fn private_event() -> String {
    json!({
        "ref": "refs/heads/main",
        "repository": { "full_name": REPOSITORY, "private": true, "visibility": "private" },
    })
    .to_string()
}

// Kills a run that makes its project here, one that stops only once its benchmark has run, a second
// read of the project, and an error without its page or what to do.
#[tokio::test]
async fn a_private_repository_with_no_credential_makes_no_project() {
    let ci = Ci::new().await;
    let image = format!("localhost:6610/{NO_PROJECT}/bench:v1");
    for args in [
        &RUN[..],
        &RUN_V1,
        &[&RUN_V1[..], &["--ci-on-the-fly"]].concat(),
        &["run", "--image", &image, "--detach"],
    ] {
        // A server answers for a private project as for one that is not there.
        for project in [NO_PROJECT, NO_PROJECT_UUID, GRANTED] {
            let done = ci.finish(ci.private_job(args, project)).await;
            assert_project_missing(&ci, &done, project);
        }
    }
    assert_eq!(ci.status_of(NO_PROJECT).await, 404);

    // Nor does a job whose image alone names the project, which the server takes from there.
    for flags in [&[][..], &["--ci-on-the-fly"]] {
        let args = [&["run", "--image", &image, "--detach"], flags].concat();
        let mut command = ci.private_job(&args, NO_PROJECT);
        command.env_remove("BENCHER_PROJECT");
        let done = ci.finish(command).await;
        assert_project_missing(&ci, &done, NO_PROJECT);
    }
    assert_eq!(ci.status_of(NO_PROJECT).await, 404);

    // Nor does a job that may ask GitHub for a token, on a server that takes none.
    for script in [
        without_plus(),
        Script {
            version: OLD,
            ..Script::default()
        },
    ] {
        ci.front.set(script);
        let mut command = ci.private_job(&RUN_V1, NO_PROJECT);
        command
            .env(
                "ACTIONS_ID_TOKEN_REQUEST_URL",
                format!("{}{GITHUB_PATH}?api-version=2.0", ci.front.url),
            )
            .env("ACTIONS_ID_TOKEN_REQUEST_TOKEN", REQUEST_TOKEN);
        let done = ci.finish(command).await;
        assert_project_missing(&ci, &done, NO_PROJECT);
    }
    assert_eq!(ci.status_of(NO_PROJECT).await, 404);
    ci.server.close().await;
}

#[track_caller]
fn assert_project_missing(ci: &Ci, done: &Done, project: &str) {
    assert!(!done.output.status.success(), "{done}");
    for words in [
        "Error Code: ci_project_missing\n",
        "https://bencher.dev/docs/reference/errors/ci_project_missing/",
        project,
        "`bencher init`",
        "`id-token: write`",
        "Run none of your code in that job: run the benchmarks in another one.",
        "`BENCHER_API_KEY`",
    ] {
        assert!(done.printed().contains(words), "{words}: {done}");
    }
    assert!(!ci.benchmark_ran(), "{done}");
    assert_eq!(done.project_reads(), 1, "{done}");
    assert!(done.requests_to("/v0/run").is_empty(), "{done}");
}

// Kills an event that says nothing of a private repository, or that the CLI cannot read, and that
// stops a run or costs it a request.
#[tokio::test]
async fn a_job_whose_event_names_no_private_repository_works_as_before() {
    let ci = Ci::new().await;
    for (project, event) in [
        (
            "public",
            Some(r#"{"repository": {"private": false, "visibility": "public"}}"#),
        ),
        (
            "private-head",
            Some(
                r#"{"repository": {"private": false}, "pull_request": {"head": {"repo": {"private": true}}}}"#,
            ),
        ),
        ("no-field", Some(r#"{"repository": {}}"#)),
        ("other-type", Some(r#"{"repository": {"private": "true"}}"#)),
        ("no-repository", Some("{}")),
        ("no-json", Some("{")),
        ("no-file", None),
    ] {
        let done = ci.finish(ci.job_with_event(&RUN_V1, project, event)).await;
        assert_made(&ci, &done, project, Credential::None).await;
    }

    let mut command = ci.private_job(&RUN_V1, "no-variable");
    command.env_remove("GITHUB_EVENT_PATH");
    let done = ci.finish(command).await;
    assert_made(&ci, &done, "no-variable", Credential::None).await;

    // On a person's machine, and in another CI.
    for (project, other_ci) in [("machine", None), ("gitlab", Some("GITLAB_CI"))] {
        let mut command = ci.private_job(&RUN_V1, project);
        command.env_remove("GITHUB_ACTIONS");
        if let Some(other_ci) = other_ci {
            command.env(other_ci, "true");
        } else {
            command.env_remove("CI");
        }
        let done = ci.finish(command).await;
        assert_made(&ci, &done, project, Credential::None).await;
    }
    ci.server.close().await;
}

/// The run made the project, and read none.
async fn assert_made(ci: &Ci, done: &Done, project: &str, credential: Credential) {
    done.assert_sent_as(credential);
    assert!(ci.benchmark_ran(), "{done}");
    assert_eq!(done.project_reads(), 0, "{done}");
    assert_eq!(ci.status_of(project).await, 200, "{project}");
}

// Kills a run with a credential that stops, or that costs a request more.
#[tokio::test]
async fn a_private_repository_with_a_credential_works_as_before() {
    let ci = Ci::new().await;
    let key = ci.owner.token.clone();
    let jwt = bencher_api_tests::helpers::seed_token(&ci.server, &ci.owner, "ci").token;
    for (flags, project, credential) in [
        (&["--key", key.as_str()][..], "with-key", Credential::Key),
        (&["--token", jwt.as_ref()], "with-token", Credential::Token),
    ] {
        let args = [&RUN_V1[..], flags].concat();
        let done = ci.finish(ci.private_job(&args, project)).await;
        assert_made(&ci, &done, project, credential).await;
    }

    ci.sign_in();
    let done = ci.finish(ci.private_job(&RUN_V1, "signed-in")).await;
    assert_made(&ci, &done, "signed-in", Credential::SignIn).await;
    ci.sign_out();

    let mut command = ci.private_job(&RUN_V1, GRANTED);
    command
        .env(
            "ACTIONS_ID_TOKEN_REQUEST_URL",
            format!("{}{GITHUB_PATH}?api-version=2.0", ci.front.url),
        )
        .env("ACTIONS_ID_TOKEN_REQUEST_TOKEN", REQUEST_TOKEN);
    let done = ci.finish(command).await;
    assert_made(&ci, &done, GRANTED, Credential::Ci).await;
    ci.server.close().await;
}

// Kills a private repository whose run stops for a project that is there, for one that the person
// asks for by a flag alone, or for a dry run, which makes none.
#[tokio::test]
async fn a_private_repository_runs_where_no_named_project_is_missing() {
    let ci = Ci::new().await;
    for args in [&RUN[..], &RUN_V1] {
        let done = ci.finish(ci.private_job(args, UNCLAIMED)).await;
        done.assert_sent_as(Credential::None);
        assert!(ci.benchmark_ran(), "{done}");
        assert_eq!(done.project_reads(), 1, "{done}");
    }

    // The server refuses this run later, since it has no machine for it.
    let image = format!("localhost:6610/{UNCLAIMED}/bench:v1");
    let mut command = ci.private_job(&["run", "--image", &image, "--detach"], UNCLAIMED);
    command.env_remove("BENCHER_PROJECT");
    let done = ci.finish(command).await;
    assert_eq!(done.project_reads(), 1, "{done}");
    assert_eq!(done.requests_to("/v0/run").len(), 1, "{done}");

    let args = [&RUN_V1[..], &["--ci-on-the-fly"]].concat();
    let mut command = ci.private_job(&args, NO_PROJECT);
    command.env_remove("BENCHER_PROJECT");
    let done = ci.finish(command).await;
    done.assert_sent_as(Credential::None);
    assert_eq!(done.project_reads(), 0, "{done}");

    let args = [&RUN_V1[..], &["--dry-run"]].concat();
    let done = ci.finish(ci.private_job(&args, NO_PROJECT)).await;
    assert!(done.output.status.success(), "{done}");
    assert!(ci.benchmark_ran(), "{done}");
    assert_eq!(done.project_reads(), 0, "{done}");
    assert_eq!(ci.status_of(NO_PROJECT).await, 404);
    ci.server.close().await;
}

// Kills a server's trouble that reads as a project that is not there, or that a run waits out for an
// answer that it does not need.
#[tokio::test]
async fn a_private_repository_runs_when_the_server_does_not_say_whether_the_project_is_there() {
    let ci = Ci::new().await;
    for (name, answer) in [
        ("down", refusal(500, Some("internal_error"))),
        ("limited", refusal(429, Some("rate_limited"))),
        ("proxy", (404, "<html></html>".to_owned())),
    ] {
        ci.front.set(Script {
            project: Some(answer),
            ..Script::default()
        });
        let done = ci.finish(ci.private_job(&RUN_V1, name)).await;
        done.assert_sent_as(Credential::None);
        assert!(ci.benchmark_ran(), "{done}");
        assert_eq!(done.project_reads(), 1, "{done}");
        assert_eq!(ci.status_of(name).await, 200, "{name}");
    }
    ci.server.close().await;
}
