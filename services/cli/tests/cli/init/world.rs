//! A server with a GitHub that shows some repositories to anyone, the machine that runs
//! `bencher init`, and the approval page, which the test plays.

use std::{
    cell::Cell,
    collections::{HashMap, VecDeque},
    ffi::OsString,
    fs,
    os::unix::fs::PermissionsExt as _,
    path::Path,
    process::Output,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicI64, Ordering},
    },
    time::Duration,
};

use bencher_api_tests::{
    TestOrg, TestProject, TestServer, TestServerOptions, TestUser,
    github::{self, GitHubByPath, Issuer, job_claims, key_set},
};
use bencher_json::{Clock, DateTime};
use bencher_schema::schema;
use diesel::{ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _};
use reqwest::{
    Method, StatusCode,
    header::{HOST, LOCATION},
};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::{
    io::{AsyncReadExt as _, AsyncWriteExt as _},
    net::{TcpListener, TcpStream},
    process::{Child, Command},
    task::JoinSet,
    time::{sleep, timeout},
};
use url::Url;

use crate::{
    auth::{BIN, Cli, NOW, WAIT, all, finish, param, spawn, stdout, string},
    ci_access::NEW,
};

pub const CONSOLE_URL: &str = "https://bencher.example.com";
pub const WIDGETS: &str = "https://github.com/acme/widgets";
pub const OTHER: &str = "https://github.com/acme/other";
/// The ID of [`WIDGETS`] on GitHub.
pub const WIDGETS_ID: u64 = 1;
/// The ID of [`OTHER`] on GitHub.
pub const OTHER_ID: u64 = 2;
/// The owner of each repository.
pub const OWNER: u64 = 9;
pub const MINUTE: i64 = 60;
/// How long the page waits between 2 looks.
const LOOK: Duration = Duration::from_millis(100);

pub struct World {
    pub server: TestServer,
    pub now: Arc<AtomicI64>,
    pub ada: TestUser,
    pub org: TestOrg,
    pub front: Front,
    #[expect(dead_code, reason = "it answers until it is dropped")]
    pub github: GitHubByPath,
    pub issuer: Issuer,
}

impl World {
    pub async fn new() -> Self {
        Self::with(TestServerOptions::default()).await
    }

    pub async fn with(options: TestServerOptions) -> Self {
        let issuer = Issuer::new("key");
        let (status, keys) = key_set(&[issuer.jwk()]);
        let answers = [("widgets", WIDGETS_ID), ("other", OTHER_ID)]
            .into_iter()
            .map(|(name, id)| {
                let repository = json!({
                    "id": id,
                    "name": name,
                    "owner": { "login": "acme", "id": OWNER },
                    "private": false,
                });
                (format!("/repos/acme/{name}"), (200, repository.to_string()))
            })
            .chain([("/.well-known/jwks".to_owned(), (status, keys))])
            .collect::<HashMap<_, _>>();
        let github = GitHubByPath::start(answers).await;
        let now = Arc::new(AtomicI64::new(NOW));
        let clock_now = Arc::clone(&now);
        let server = Box::pin(TestServer::new_with_options(TestServerOptions {
            clock: Some(Clock::Custom(Arc::new(move || {
                DateTime::try_from(clock_now.load(Ordering::SeqCst)).unwrap()
            }))),
            console_url: Some(CONSOLE_URL.parse().unwrap()),
            github_actions: options
                .github_actions
                .or_else(|| Some(Arc::new(github::actions(github.base())))),
            ..options
        }))
        .await;
        // The first user is a server admin, who may do anything
        server.signup("Admin", "admin@example.com").await;
        let ada = server.signup("Ada", "ada@example.com").await;
        let org = server.create_org(&ada, "Ada Org").await;
        let front = Front::start(&server.url).await;
        Self {
            server,
            now,
            ada,
            org,
            front,
            github,
            issuer,
        }
    }

    pub fn advance(&self, seconds: i64) {
        self.now.fetch_add(seconds, Ordering::SeqCst);
    }

    /// The server's time, some seconds from now.
    pub fn time(&self, seconds: i64) -> Value {
        let now = self.now.load(Ordering::SeqCst);
        json!(DateTime::try_from(now + seconds).unwrap())
    }

    pub async fn project(&self, name: &str) -> TestProject {
        self.server.create_project(&self.ada, &self.org, name).await
    }

    /// The slug of each project that Ada's organization has.
    pub async fn projects(&self) -> Vec<String> {
        let path = format!("/v0/organizations/{}/projects", self.org.slug);
        let projects = self
            .as_ada(Method::GET, &path)
            .send()
            .await
            .unwrap()
            .json::<Value>()
            .await
            .unwrap();
        let projects = projects.as_array().unwrap().iter();
        projects.map(|project| string(project, "slug")).collect()
    }

    /// A request of Ada's, in a session that she signed in to now.
    pub fn as_ada(&self, method: Method, path: &str) -> reqwest::RequestBuilder {
        self.as_user(&self.ada, method, path)
    }

    fn as_user(&self, user: &TestUser, method: Method, path: &str) -> reqwest::RequestBuilder {
        self.server
            .client
            .request(method, self.server.api_url(path))
            .headers(self.server.fresh_session(user))
    }

    /// The choice of a new public project.
    pub fn new_project(&self, repository: Option<&str>, name: &str) -> Value {
        let mut choice = json!({
            "organization": self.org.uuid,
            "name": name,
            "visibility": "public",
        });
        if let Some(repository) = repository {
            choice["repository"] = json!(repository);
        }
        choice
    }

    /// Where a job of [`WIDGETS`], which has this name on GitHub now, asks GitHub for the token that
    /// signs it in to this server.
    pub async fn github_of_a_job(&self, name: &str) -> GitHubByPath {
        let issuer = self.server.context().github_actions.issuer();
        let mut claims = job_claims(issuer, CONSOLE_URL, DateTime::try_from(NOW).unwrap());
        for (claim, value) in [
            ("repository", name.to_owned()),
            ("repository_id", WIDGETS_ID.to_string()),
            ("repository_owner", "acme".to_owned()),
            ("repository_owner_id", OWNER.to_string()),
        ] {
            claims[claim] = json!(value);
        }
        let answer = json!({ "value": self.issuer.token(&claims) }).to_string();
        let path = "/token?audience=https%3A%2F%2Fbencher.example.com%2Fbencher-ci".to_owned();
        GitHubByPath::start(HashMap::from([(path, (200, answer))])).await
    }

    /// Whether the server takes the access token that the machine stored.
    pub async fn takes(&self, machine: &Machine) -> bool {
        let token = string(&machine.cli.stored_at(&self.front.url), "access_token");
        let resp = self
            .server
            .client
            .get(self.server.api_url(&format!("/v0/users/{}", self.ada.slug)))
            .bearer_auth(token)
            .send()
            .await
            .unwrap();
        resp.status() == StatusCode::OK
    }
}

/// The choice of a project that is there.
pub fn existing(repository: Option<&str>, project: &TestProject) -> Value {
    let mut choice = json!({ "project": project.uuid });
    if let Some(repository) = repository {
        choice["repository"] = json!(repository);
    }
    choice
}

/// What goes wrong between the CLI and the server.
#[derive(Debug, Clone, Copy)]
pub enum Fault {
    /// The server never gets the request, and the answer is a 503.
    Unavailable,
    /// The server answers, and the answer is lost.
    Lost,
    /// The server gets the request late.
    Late(Duration),
}

/// What happens to every request to some paths.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trouble {
    /// It gets no answer until the trouble is over.
    Hangs,
    /// The answer is a 503.
    Unavailable,
    /// A proxy answers with a 502 and a page of its own.
    Proxied,
    /// The connection ends with no answer.
    Dropped,
}

/// The server as the CLI reaches it, which keeps every request.
pub struct Front {
    pub url: String,
    pub shared: Arc<Shared>,
    #[expect(dead_code, reason = "it answers until it is dropped")]
    pub task: JoinSet<()>,
}

pub struct Shared {
    server: String,
    client: reqwest::Client,
    requests: Mutex<Vec<(String, Url)>>,
    /// What happens to the next exchanges of a code.
    faults: Mutex<VecDeque<Fault>>,
    /// How long the server takes to hear that a run listens.
    hearing: Mutex<Duration>,
    /// The part of the paths that are in trouble.
    trouble: Mutex<Option<(&'static str, Trouble)>>,
    /// What the server says of a request in place of the truth.
    lie: Mutex<Option<fn(&mut Value)>>,
    /// What the server refuses: every path with this part, with the status, and the code if there is
    /// one.
    refused: Mutex<Option<(&'static str, u16, Option<&'static str>)>>,
    /// Whether the server says that it takes a setup.
    is_old: AtomicBool,
    /// Whether the server says that its answers name it.
    is_named: AtomicBool,
    /// Whether the server says that it is of the first version that gives a job a token.
    version: Mutex<&'static str>,
    /// Where the server sends the browser, if not to its console.
    location: Mutex<Option<String>>,
    /// The console that the server names, if not its own.
    console: Mutex<Option<String>>,
}

impl Front {
    async fn start(server: &str) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let shared = Arc::new(Shared {
            server: server.to_owned(),
            client: reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .unwrap(),
            requests: Mutex::default(),
            faults: Mutex::default(),
            hearing: Mutex::default(),
            trouble: Mutex::default(),
            lie: Mutex::default(),
            refused: Mutex::default(),
            is_old: AtomicBool::new(false),
            is_named: AtomicBool::new(false),
            version: Mutex::new(NEW),
            location: Mutex::default(),
            console: Mutex::default(),
        });
        let mut task = JoinSet::new();
        let answering = Arc::clone(&shared);
        task.spawn(async move {
            let mut connections = JoinSet::new();
            loop {
                let (stream, _) = listener.accept().await.unwrap();
                let shared = Arc::clone(&answering);
                connections.spawn(async move { shared.answer(stream).await });
            }
        });
        Self { url, shared, task }
    }

    pub fn fail_the_next_exchange(&self, fault: Fault) {
        self.shared.faults.lock().unwrap().push_back(fault);
    }

    /// The server hears late that a run listens.
    pub fn hear_late(&self, hearing: Duration) {
        *self.shared.hearing.lock().unwrap() = hearing;
    }

    /// Every request to a path with this part is in trouble, until [`Self::mend`].
    pub fn break_down(&self, part: &'static str, trouble: Trouble) {
        *self.shared.trouble.lock().unwrap() = Some((part, trouble));
    }

    pub fn mend(&self) {
        *self.shared.trouble.lock().unwrap() = None;
    }

    /// Change what the server says of each request.
    pub fn lie(&self, lie: fn(&mut Value)) {
        *self.shared.lie.lock().unwrap() = Some(lie);
    }

    /// Refuse every path with this part, with this status and this code.
    pub fn refuse(&self, part: &'static str, status: u16, code: Option<&'static str>) {
        *self.shared.refused.lock().unwrap() = Some((part, status, code));
    }

    /// Take away what a server from before setups does not have.
    pub fn grow_old(&self) {
        self.shared.is_old.store(true, Ordering::SeqCst);
    }

    /// Say that each answer names the server.
    pub fn name_the_issuer(&self) {
        self.shared.is_named.store(true, Ordering::SeqCst);
    }

    /// Say that the server has this version, in place of the first one that takes a setup.
    pub fn have_version(&self, version: &'static str) {
        *self.shared.version.lock().unwrap() = version;
    }

    pub fn send_the_browser_to(&self, location: &str) {
        *self.shared.location.lock().unwrap() = Some(location.to_owned());
    }

    /// Name this console as the server's, and send the browser there.
    pub fn name_the_console(&self, console: &str) {
        *self.shared.console.lock().unwrap() = Some(console.to_owned());
        let request = "8d2b6c4e-5f3a-4b1c-9e7d-0a1b2c3d4e5f";
        self.send_the_browser_to(&format!("{console}/auth/authorize?request={request}"));
    }

    /// The requests of this method to paths that start with `path`.
    pub fn requests(&self, method: &str, path: &str) -> Vec<Url> {
        let requests = self.shared.requests.lock().unwrap();
        requests
            .iter()
            .filter(|(asked, url)| asked == method && url.path().starts_with(path))
            .map(|(_, url)| url.clone())
            .collect()
    }

    /// How many setups the CLI asked for.
    pub fn asked(&self) -> usize {
        self.requests("GET", "/oauth/authorize").len()
    }

    /// How many codes the CLI sent.
    pub fn exchanges(&self) -> usize {
        self.requests("POST", "/oauth/token").len()
    }

    /// What the newest request proposes.
    pub fn proposal(&self) -> Value {
        let request = self.requests("GET", "/oauth/authorize").pop().unwrap();
        serde_json::from_str(&param(&request, "setup").unwrap()).unwrap()
    }
}

impl Shared {
    /// What the front says of the server itself, or of a path that it refuses, in its place.
    fn said_in_its_place(&self, path: &str) -> Option<(u16, Value)> {
        match path {
            "/v0/server/version" => {
                let version = *self.version.lock().unwrap();
                Some((200, json!({ "version": version })))
            },
            "/v0/server/config/console" => {
                let console = self.console.lock().unwrap().clone();
                console.map(|console| (200, json!({ "url": console })))
            },
            path => {
                let (part, status, code) = (*self.refused.lock().unwrap())?;
                if !path.contains(part) {
                    return None;
                }
                let mut body = json!({ "request_id": "x", "message": "Refused" });
                if let Some(code) = code {
                    body["error_code"] = json!(code);
                }
                Some((status, body))
            },
        }
    }

    async fn answer(&self, mut stream: TcpStream) {
        let Some((method, target, headers, body)) = read(&mut stream).await else {
            return;
        };
        // The API client sends `//` at the start of a path
        let target = format!("/{}", target.trim_start_matches('/'));
        let url: Url = format!("{}{target}", self.server).parse().unwrap();
        let is_exchange = method == "POST" && url.path() == "/oauth/token";
        self.requests
            .lock()
            .unwrap()
            .push((method.clone(), url.clone()));
        let fault = is_exchange
            .then(|| self.faults.lock().unwrap().pop_front())
            .flatten();
        let trouble = || {
            let (part, trouble) = (*self.trouble.lock().unwrap())?;
            url.path().contains(part).then_some(trouble)
        };
        while trouble() == Some(Trouble::Hangs) {
            sleep(LOOK).await;
        }
        let trouble = trouble();
        if trouble == Some(Trouble::Dropped) {
            return;
        }
        if trouble == Some(Trouble::Proxied) {
            respond(&mut stream, 502, None, b"<html></html>").await;
            return;
        }
        let is_old = self.is_old.load(Ordering::SeqCst);
        if is_old && (url.path() == "/v0/setups" || url.path().ends_with("/setup")) {
            let body = json!({ "request_id": "x", "message": "Not Found" }).to_string();
            respond(&mut stream, 404, None, body.as_bytes()).await;
            return;
        }
        if trouble.is_some() || matches!(fault, Some(Fault::Unavailable)) {
            let body = json!({
                "error": "temporarily_unavailable",
                "request_id": "x",
                "message": "Unavailable",
            })
            .to_string();
            respond(&mut stream, 503, None, body.as_bytes()).await;
            return;
        }
        if let Some((status, body)) = self.said_in_its_place(url.path()) {
            respond(&mut stream, status, None, body.to_string().as_bytes()).await;
            return;
        }
        if let Some(Fault::Late(late)) = fault {
            sleep(late).await;
        }
        if method == "PUT" {
            let hearing = *self.hearing.lock().unwrap();
            sleep(hearing).await;
        }
        let mut request = self
            .client
            .request(method.parse().unwrap(), url.clone())
            .body(body);
        for (name, value) in headers {
            request = request.header(name, value);
        }
        let resp = request.send().await.unwrap();
        if let Some(Fault::Lost) = fault {
            assert_eq!(resp.status(), StatusCode::OK);
            return;
        }
        let status = resp.status().as_u16();
        let location = resp
            .headers()
            .get(LOCATION)
            .map(|location| location.to_str().unwrap().to_owned());
        let location = self.location.lock().unwrap().clone().or(location);
        let mut body = resp.bytes().await.unwrap().to_vec();
        if url.path().starts_with("/.well-known/") && is_old {
            let mut metadata: Value = serde_json::from_slice(&body).unwrap();
            metadata
                .as_object_mut()
                .unwrap()
                .remove("bencher_setup_supported")
                .unwrap();
            body = metadata.to_string().into_bytes();
        }
        if url.path().starts_with("/.well-known/") && self.is_named.load(Ordering::SeqCst) {
            let mut metadata: Value = serde_json::from_slice(&body).unwrap();
            metadata["authorization_response_iss_parameter_supported"] = json!(true);
            body = metadata.to_string().into_bytes();
        }
        let lie = *self.lie.lock().unwrap();
        if let Some(lie) = lie
            && method == "GET"
            && url.path().starts_with("/v0/oauth/authorizations/")
        {
            let mut authorization: Value = serde_json::from_slice(&body).unwrap();
            lie(&mut authorization);
            body = authorization.to_string().into_bytes();
        }
        respond(&mut stream, status, location.as_deref(), &body).await;
    }
}

type Received = (String, String, Vec<(String, String)>, Vec<u8>);

/// The method, the target, the headers, and the body of a request.
async fn read(stream: &mut TcpStream) -> Option<Received> {
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        head.push(stream.read_u8().await.ok()?);
    }
    let head = String::from_utf8(head).unwrap();
    let mut lines = head.lines();
    let mut request = lines.next()?.split(' ');
    let (method, target) = (request.next()?, request.next()?);
    let headers = lines
        .filter_map(|line| line.split_once(": "))
        .map(|(name, value)| (name.to_ascii_lowercase(), value.to_owned()))
        .collect::<Vec<_>>();
    let length = headers
        .iter()
        .find(|(name, _)| name == "content-length")
        .map_or(0, |(_, length)| length.parse().unwrap());
    let mut body = vec![0; length];
    stream.read_exact(&mut body).await.ok()?;
    let headers = headers
        .into_iter()
        .filter(|(name, _)| {
            [HOST.as_str(), "authorization", "content-type"].contains(&name.as_str())
        })
        .collect();
    Some((method.to_owned(), target.to_owned(), headers, body))
}

async fn respond(stream: &mut TcpStream, status: u16, location: Option<&str>, body: &[u8]) {
    let location =
        location.map_or_else(String::new, |location| format!("location: {location}\r\n"));
    let head = format!(
        "HTTP/1.1 {status} Status\r\n{location}content-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
        body.len()
    );
    // The CLI can be gone by now
    let _ignored = stream.write_all(head.as_bytes()).await;
    let _ignored = stream.write_all(body).await;
    let _ignored = stream.shutdown().await;
}

/// A checkout, and the CLI on its machine.
pub struct Machine {
    pub cli: Cli,
    pub checkout: TempDir,
    pub programs: TempDir,
}

impl Machine {
    /// A machine whose `gh` says nothing.
    pub fn new(remotes: &[(&str, &str)]) -> Self {
        Self::with_browser(remotes, "")
    }

    /// The same, with a browser that then runs `then`.
    pub fn with_browser(remotes: &[(&str, &str)], then: &str) -> Self {
        let machine = Self {
            cli: Cli::with_browser(then),
            checkout: checkout(remotes),
            programs: tempfile::tempdir().unwrap(),
        };
        machine.set_gh("exit 1");
        machine
    }

    fn set_gh(&self, script: &str) {
        self.set_program("gh", script);
    }

    pub fn set_program(&self, name: &str, script: &str) {
        let program = self.programs.path().join(name);
        fs::write(&program, format!("#!/bin/sh\n{script}\n")).unwrap();
        fs::set_permissions(program, fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// `gh` knows these repositories by their ID, name, and default branch.
    pub fn gh_knows(&self, repositories: &[(u64, &str, &str)]) {
        let answers =
            repositories
                .iter()
                .fold(String::new(), |answers, (id, full_name, default_branch)| {
                    let answer = json!({
                        "id": id,
                        "full_name": full_name,
                        "owner": { "id": OWNER },
                        "private": false,
                        "default_branch": default_branch,
                        "permissions": { "push": true },
                    });
                    format!("{answers}*repos/{full_name}) echo '{answer}' ;;\n")
                });
        self.set_gh(&format!("case \"$*\" in\n{answers}*) exit 1 ;;\nesac"));
    }

    /// `gh` says this of every repository.
    pub fn gh_says(&self, id: u64, full_name: &str) {
        let answer = json!({
            "id": id,
            "full_name": full_name,
            "owner": { "id": OWNER },
            "private": true,
            "default_branch": "trunk",
            "permissions": { "push": true },
        });
        self.set_gh(&format!("echo '{answer}'"));
    }

    /// The same machine at another checkout.
    pub fn enter(&mut self, remotes: &[(&str, &str)]) -> TempDir {
        std::mem::replace(&mut self.checkout, checkout(remotes))
    }

    pub fn env(&self, world: &World, command: &mut Command) {
        let others = std::env::var_os("PATH").unwrap_or_default();
        let mut path = OsString::from(self.programs.path());
        path.push(":");
        path.push(others);
        self.cli.env(command, &world.front.url);
        command
            .env("PATH", path)
            .env_remove("BENCHER_PROJECT")
            .env_remove("DISPLAY")
            .env_remove("WAYLAND_DISPLAY")
            .current_dir(self.checkout.path());
    }

    pub fn command(&self, world: &World, args: &[&str]) -> Command {
        let mut command = self.patient(world, args);
        command.args(["--attempts", "1"]);
        command
    }

    /// The command as a person runs it, which asks a server that fails again and again.
    pub fn patient(&self, world: &World, args: &[&str]) -> Command {
        let mut command = Command::new(BIN);
        self.env(world, &mut command);
        command.arg("init").args(args);
        command
    }

    pub fn spawn(&self, world: &World, args: &[&str]) -> Child {
        spawn(self.command(world, args))
    }

    pub async fn init(&self, world: &World, args: &[&str]) -> Output {
        finish(self.spawn(world, args)).await
    }

    /// Run the command that the CLI printed.
    pub async fn follow(&self, world: &World, command: &str, wait: &str) -> Output {
        let args = command.strip_prefix("bencher init").unwrap();
        let mut args = args.split_whitespace().collect::<Vec<_>>();
        args.extend(["--wait", wait]);
        self.init(world, &args).await
    }

    /// The requests that wait, as the CLI keeps them.
    pub fn pending(&self) -> Vec<Value> {
        let file = self.cli.home.path().join("config/bencher/init.json");
        let Ok(file) = fs::read_to_string(file) else {
            return Vec::new();
        };
        let file: Value = serde_json::from_str(&file).unwrap();
        file["requests"].as_array().unwrap().clone()
    }

    /// The only request that waits.
    pub fn waiting(&self) -> Value {
        let [request] = <[Value; 1]>::try_from(self.pending()).unwrap();
        request
    }

    /// Wait until the file says that the page of the only request was opened.
    pub async fn until_opened(&self) {
        let opened = async {
            while self.waiting()["opened"] != true {
                sleep(LOOK).await;
            }
        };
        timeout(WAIT, opened).await.unwrap();
    }

    pub fn has_no_request(&self) -> bool {
        self.pending().is_empty()
    }

    pub fn is_signed_in(&self, world: &World) -> bool {
        self.cli.sign_ins().get(&world.front.url).is_some()
    }

    /// Forget every request.
    pub fn forget(&self) {
        fs::remove_file(self.cli.home.path().join("config/bencher/init.json")).unwrap();
    }

    /// How many pages the browser has written down. A run can end before the one that it opened is
    /// there: wait for that one with [`Self::page`].
    pub fn opened(&self) -> usize {
        fs::read_to_string(self.cli.home.path().join("opened"))
            .unwrap_or_default()
            .lines()
            .count()
    }

    /// The page that opens once the browser has opened `before` others.
    pub async fn page<'w>(&self, world: &'w World, before: usize) -> Page<'w> {
        let opened = async {
            while self.opened() <= before {
                sleep(LOOK).await;
            }
        };
        timeout(WAIT, opened).await.unwrap();
        Page::at(world, &self.cli.opened().unwrap())
    }

    /// Set the checkout up through the browser, and return what the CLI said.
    pub async fn set_up(&self, world: &World, args: &[&str], choice: &Value) -> Output {
        let before = self.opened();
        let args = [args, &["--wait", "60"]].concat();
        let run = self.spawn(world, &args);
        let page = self.page(world, before).await;
        page.leave(&page.press(choice).await).await;
        finish(run).await
    }
}

pub fn git(directory: &Path, args: &[&str]) {
    let status = std::process::Command::new("git")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .args(args)
        .current_dir(directory)
        .status()
        .unwrap();
    assert!(status.success(), "git {args:?}");
}

/// An empty repository with these git remotes.
pub fn checkout(remotes: &[(&str, &str)]) -> TempDir {
    let directory = tempfile::Builder::new()
        .prefix("checkout")
        .tempdir()
        .unwrap();
    git(
        directory.path(),
        &["init", "--quiet", "--initial-branch", "work"],
    );
    for (name, url) in remotes {
        git(directory.path(), &["remote", "add", name, url]);
    }
    directory
}

/// The approval page of a request, with a person in front of it.
pub struct Page<'w> {
    pub world: &'w World,
    pub person: &'w TestUser,
    pub uuid: String,
    /// The last promise of the CLI that sent the browser.
    pub used: Cell<u64>,
}

impl<'w> Page<'w> {
    pub fn at(world: &'w World, url: &Url) -> Self {
        let page = format!("{CONSOLE_URL}/auth/authorize");
        assert_eq!(url.as_str().split('?').next(), Some(page.as_str()));
        Self {
            world,
            person: &world.ada,
            uuid: param(url, "request").unwrap(),
            used: Cell::new(0),
        }
    }

    /// The page that the CLI asks somebody to open.
    pub fn of(world: &'w World, output: &Value) -> Self {
        Self::at(world, &string(output, "approve_url").parse().unwrap())
    }

    /// The same page with another person in front of it.
    pub fn by(self, person: &'w TestUser) -> Self {
        Self { person, ..self }
    }

    fn as_person(&self, method: Method, below: &str) -> reqwest::RequestBuilder {
        self.world.as_user(self.person, method, &self.path(below))
    }

    fn path(&self, below: &str) -> String {
        format!("/v0/oauth/authorizations/{}{below}", self.uuid)
    }

    pub async fn view(&self) -> Value {
        let resp = self.as_person(Method::GET, "").send().await.unwrap();
        ok(resp).await
    }

    pub async fn state(&self) -> String {
        string(&self.view().await["setup"], "state")
    }

    /// The project and the repository that the page selects.
    pub async fn selected(&self) -> Value {
        let resp = self.as_person(Method::GET, "/setup").send().await.unwrap();
        ok(resp).await["selected"].clone()
    }

    async fn answer(&self, answer: &Value) -> reqwest::Response {
        let request = self.as_person(Method::POST, "");
        request.json(answer).send().await.unwrap()
    }

    pub async fn press(&self, choice: &Value) -> Value {
        let answer = json!({ "approve": true, "setup": choice });
        ok(self.answer(&answer).await).await
    }

    pub async fn deny(&self) -> Value {
        ok(self.answer(&json!({ "approve": false })).await).await
    }

    /// The server forgets the request, as it does with each one that is long over.
    pub fn drop_request(&self) {
        let mut conn = self.world.server.db_conn();
        let setup =
            schema::oauth_setup::table.filter(schema::oauth_setup::authorization.eq(&self.uuid));
        diesel::delete(setup).execute(&mut conn).unwrap();
        let request = schema::oauth_authorization::table
            .filter(schema::oauth_authorization::uuid.eq(&self.uuid));
        assert_eq!(diesel::delete(request).execute(&mut conn).unwrap(), 1);
    }

    /// Another run says that it no longer listens.
    pub async fn unlisten(&self) {
        let request = self.as_person(Method::PUT, "/listener");
        let resp = request.json(&json!({ "seconds": 0 })).send().await;
        assert!(resp.unwrap().status().is_success());
    }

    pub async fn new_code(&self) -> Value {
        let request = self.as_person(Method::POST, "/code");
        ok(request.send().await.unwrap()).await
    }

    /// Look again and again until the setup is as the page needs it.
    pub async fn until<F>(&self, is_so: F)
    where
        F: Fn(&Value) -> bool,
    {
        let looking = async {
            while !is_so(&self.view().await["setup"]) {
                sleep(LOOK).await;
            }
        };
        let seen = timeout(WAIT, looking).await;
        assert!(seen.is_ok(), "the setup stays {}", self.view().await);
    }

    /// Wait until the CLI listens, with a promise that the page has not used.
    pub async fn until_awaited(&self) {
        let used = self.used.get();
        self.until(|setup| {
            let promise = setup["listener"]["promise"].as_u64();
            promise.is_some_and(|promise| promise > used)
        })
        .await;
    }

    /// The page in the state Held, until the CLI listens again: a new code goes to it.
    pub async fn hold(&self) {
        self.until_awaited().await;
        self.leave(&self.new_code().await).await;
    }

    /// The browser leaves for the CLI, which sends it to the setup page at once.
    pub async fn leave(&self, answer: &Value) {
        let resp = self.go(answer).await.unwrap();
        assert_eq!(resp.status(), StatusCode::SEE_OTHER);
        let setup_page = format!("{CONSOLE_URL}/console/setup?request={}", self.uuid);
        assert_eq!(resp.headers()[LOCATION], setup_page);
        assert_eq!(resp.headers()["referrer-policy"], "no-referrer");
    }

    /// The browser leaves for the CLI, which may be gone.
    pub async fn go(&self, answer: &Value) -> reqwest::Result<reqwest::Response> {
        assert!(answer["hold"].is_null(), "the page has to wait: {answer}");
        self.used.set(answer["promise"].as_u64().unwrap());
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap();
        client.get(string(answer, "url")).send().await
    }
}

async fn ok(resp: reqwest::Response) -> Value {
    let status = resp.status();
    let body = resp.json::<Value>().await.unwrap();
    assert_eq!(status, StatusCode::OK, "{body}");
    body
}

/// The code that the page shows, for a CLI that does not listen.
pub fn code_of(answer: &Value) -> String {
    param(&string(answer, "url").parse().unwrap(), "code").unwrap()
}

/// The one JSON object on standard output, with its state and its exit code.
pub fn said(output: &Output, state: &str) -> Value {
    let code = if state == "ready" { 0 } else { 3 };
    assert_eq!(output.status.code(), Some(code), "{}", all(output));
    let said: Value = serde_json::from_str(&stdout(output)).unwrap();
    assert_eq!(said["state"], state, "{said}");
    assert_no_secret(output);
    said
}

/// The command failed with this code, and said nothing on standard output.
pub fn assert_fails(output: &Output, code: &str) {
    assert_eq!(output.status.code(), Some(1), "{}", all(output));
    assert_eq!(stdout(output), "");
    let stderr = all(output);
    assert!(
        stderr.contains(&format!("Error Code: {code}\n")),
        "{stderr}"
    );
    let docs = format!("Docs: https://bencher.dev/docs/reference/errors/{code}/");
    assert!(stderr.contains(&docs), "{stderr}");
    assert_no_secret(output);
}

fn assert_no_secret(output: &Output) {
    for secret in [
        "bencher_code_",
        "bencher_oauth_",
        "bencher_refresh_",
        "bencher_ci_",
    ] {
        assert!(!all(output).contains(secret), "{}", all(output));
    }
}
