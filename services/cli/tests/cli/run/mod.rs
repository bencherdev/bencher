#![cfg(feature = "plus")]
#![expect(
    clippy::tests_outside_test_module,
    reason = "integration test of the `bencher` binary"
)]
//! `bencher run` against a stand-in that answers as the API server and as the GitHub API, and records every request.

mod bmf_version;
mod origin;
mod pr_comment;

use std::{
    io::{BufRead as _, BufReader, Read as _, Write as _},
    net::{SocketAddr, TcpListener, TcpStream},
    path::Path,
    process::{Command, Output},
    thread,
    time::Duration,
};

pub const JOB: &str = "8d2b6c4e-5f3a-4b1c-9e7d-0a1b2c3d4e5f";
const UUID: &str = "4f6d1b2a-3c5e-4d7f-8a9b-0c1d2e3f4a5b";
const TIME: &str = "2026-01-01T00:00:00Z";
const URL: &str =
    "https://user-marker:pass-marker@receiver.example:8443/path-marker/hooks?query=query-marker";
const MARKERS: [&str; 6] = [
    "user-marker",
    "pass-marker",
    "path-marker",
    "query-marker",
    "token-marker",
    "key-marker",
];
const CALLBACK: [&str; 6] = [
    "--callback-url",
    URL,
    "--callback-header",
    "Authorization: Bearer token-marker",
    "--callback-header",
    "X-Key: key-marker",
];
const ECHO: &str = "Bencher New Report:\n";
const SKIPPED: &str =
    "callback skipped: claim this project and upgrade to Bencher Plus to send callbacks";
const SUBMITTED: &str = "Remote job submitted successfully";
const JOB_PATH: &str = "/v0/projects/project/jobs/8d2b6c4e-5f3a-4b1c-9e7d-0a1b2c3d4e5f";
const REPORT_PATH: &str = "/v0/projects/project/reports/4f6d1b2a-3c5e-4d7f-8a9b-0c1d2e3f4a5b";
const CONSOLE_PATH: &str = "/v0/server/config/console";
const VERSION_PATH: &str = "/v0/server/version";
// One attempt per request, unless a test is about retries.
const ATTEMPTS: [&str; 2] = ["--attempts", "1"];
const PROJECT: [&str; 2] = ["--project", "project"];
const DETACH: [&str; 3] = ["--image", "alpine:3.18", "--detach"];
const STOP: &str = "STOP";
/// A well-formed token of a user.
const USER_TOKEN: &str = "eyJ0eXAiOiJKV1QiLCJhbGciOiJIUzI1NiJ9.eyJhdWQiOiJhdXRoIiwiZXhwIjoxNjY5Mjk5NjExLCJpYXQiOjE2NjkyOTc4MTEsImlzcyI6ImJlbmNoZXIuZGV2Iiwic3ViIjoiYUBhLmNvIiwib3JnIjpudWxsfQ.jJmb_nCVJYLD5InaIxsQfS7x87fUsnCYpQK9SrWrKTc";
// Clap's exit status for a usage error.
const USAGE_ERROR: i32 = 2;

// The pull request's head, which the check belongs on.
const HEAD_SHA: &str = "f1e2d3c4b5a697887766554433221100ffeeddcc";
// `GITHUB_SHA`: a push's commit, or the default branch's head on a `repository_dispatch`.
const GITHUB_SHA: &str = "0011223344556677889900aabbccddeeff001122";
// The check a detached run started, which its `repository_dispatch` names.
const CHECK: u64 = 4242;
// The app whose token the run has, as `GITHUB_TOKEN` does.
const GITHUB_APP: u64 = 15368;
// The ID of every check the stand-in creates.
const NEW_CHECK: u64 = 5151;
const CHECK_RUNS: &str = "/repos/owner/repo/check-runs";
const CHECK_LIST: &str =
    "/repos/owner/repo/commits/f1e2d3c4b5a697887766554433221100ffeeddcc/check-runs";
const PULL: &str = "/repos/owner/repo/pulls/7";
const COMMENTS: &str = "/repos/owner/repo/issues/7/comments";
/// The first group write to pull request 7: the guard, the lists, the create and its race check,
/// then, after the wait, the read back and the list again.
const GROUP_WRITE: [(&str, &str); 7] = [
    ("GET", PULL),
    ("GET", CHECK_LIST),
    ("GET", COMMENTS),
    ("POST", COMMENTS),
    ("GET", COMMENTS),
    ("GET", "/repos/owner/repo/issues/comments/1"),
    ("GET", CHECK_LIST),
];
const GITHUB_TOKEN: &str = "github-token-marker";
// The ID of the repository the workflow runs in.
const REPOSITORY_ID: u64 = 987_654;

/// How the stand-in answers.
#[derive(Clone, Copy)]
struct StandIn {
    job_read: JobRead,
    version: VersionRead,
    check_runs: CheckRuns,
}

/// How the stand-in answers a new check run.
#[derive(Clone, Copy)]
enum CheckRuns {
    Create,
    /// GitHub's validation error, which `octocrab` does not retry.
    Unprocessable,
    /// The validation error for the in-progress check only.
    StartFails,
}

/// How the stand-in answers the API version check.
#[derive(Clone, Copy)]
enum VersionRead {
    Current,
    Version(&'static str),
    ServerError,
}

/// The GitHub Actions environment of a run.
struct GitHub {
    event_name: &'static str,
    event: serde_json::Value,
    api: GitHubApi,
}

/// Where the run finds the GitHub API.
#[derive(Clone, Copy)]
enum GitHubApi {
    /// The stand-in, over `http`, which records every GitHub request.
    StandIn,
    /// No `GITHUB_API_URL`, so the run uses github.com's API: only a run that reaches no GitHub API.
    Unset,
    /// A GitHub Enterprise Server's API, which no run reaches: only a run that reaches no GitHub API.
    Enterprise,
}

/// How the stand-in answers a read of the job.
#[derive(Clone, Copy)]
enum JobRead {
    Callback(&'static str),
    /// A job without a callback in the given state.
    Status(&'static str),
    /// A job with the given post of its GitHub check and comment, as JSON.
    GitHub(&'static str),
    /// A failed job whose output records the given error.
    Failed(&'static str),
    /// A failed job with the given error code, whose output, if the run sees it, records the error.
    Coded(&'static str, Option<&'static str>),
    /// A canceled job with the given error code, which has no output.
    CanceledWith(&'static str),
    /// A processed job without the profile it asked for, since its project is not claimed.
    ProfileUnclaimed,
    NotFound,
}

struct Request {
    method: String,
    path: String,
    query: String,
    body: String,
}

/// The pull request's state on GitHub, and the reports that other sections name.
struct Scene {
    /// The pull request's head SHA, or `None` when the number names an issue.
    pull_head: Option<&'static str>,
    /// The comments on the pull request, in ID order.
    comments: Vec<(u64, String)>,
    /// The ID of the next comment the run creates.
    next_comment: u64,
    /// A comment that another job creates while the run creates its own.
    race: Option<(u64, String)>,
    /// The comments the run's token cannot delete.
    undeletable: Vec<u64>,
    /// The comments that a person wrote, rather than the bot of the run's app.
    by_person: Vec<u64>,
    /// The status every comment delete answers with, else the usual.
    delete_status: Option<&'static str>,
    /// The comments that are gone when the run updates them.
    vanish_on_update: Vec<u64>,
    /// The comment lists that succeed before a server error answers every list.
    lists_before_failure: Option<usize>,
    /// The app that check run responses name, else the app of `GITHUB_TOKEN`.
    check_app: Option<serde_json::Value>,
    /// The comment writes allowed before a secondary rate limit answers every write.
    writes_before_limit: Option<usize>,
    /// The body another job writes to a comment just before its first read.
    overwrite_on_read: Option<String>,
    /// On the first read of a single comment, it is gone and this comment is there instead.
    replace_on_read: Option<(u64, String)>,
    /// The status the pull request read answers with, else the usual.
    pull_status: Option<&'static str>,
    /// After this many reads of the pull request, its head moves to this SHA.
    moved_head: Option<(usize, &'static str)>,
    pull_reads: usize,
    /// The answers to each list of the check runs on the head SHA in turn. The last repeats.
    check_lists: Vec<CheckList>,
    /// The check runs of the list being paged.
    listing: Option<CheckList>,
    /// The reports of other sections, by their `uuid`.
    reports: Vec<serde_json::Value>,
    /// The reports whose first fetch answers a server error, which a client may retry.
    report_failures: Vec<&'static str>,
    /// A report whose fetches succeed this many times, then fail.
    report_ok_then_fail: Option<(&'static str, usize)>,
    /// Whether a rate limit refuses the first read of the run's own report.
    report_rate_limited: bool,
    /// The name GitHub answers a check completion with, as if it normalized the request's.
    completed_name: Option<&'static str>,
    /// What the report that answers the run says about its organization's license.
    run_license: Option<serde_json::Value>,
    /// The warnings of the report a run creates.
    warnings: Option<serde_json::Value>,
    /// Whether the CLI has a stored sign-in for the host.
    signed_in: bool,
    /// How every read of a project answers, after `project_failures` server errors.
    project: ProjectRead,
    project_failures: usize,
}

/// How the stand-in answers a read of a project.
#[derive(Clone, Copy)]
enum ProjectRead {
    Version(u8),
    /// A server older than the project's `bmf_version`.
    NoVersion,
    NotFound,
    Forbidden,
}

/// An answer to a list of the check runs on the head SHA.
#[derive(Clone)]
enum CheckList {
    Runs(Vec<serde_json::Value>),
    Forbidden,
}

impl Default for Scene {
    fn default() -> Self {
        Self {
            pull_head: Some(HEAD_SHA),
            comments: Vec::new(),
            next_comment: 1,
            race: None,
            undeletable: Vec::new(),
            by_person: Vec::new(),
            delete_status: None,
            vanish_on_update: Vec::new(),
            lists_before_failure: None,
            check_app: None,
            writes_before_limit: None,
            overwrite_on_read: None,
            replace_on_read: None,
            pull_status: None,
            moved_head: None,
            pull_reads: 0,
            check_lists: Vec::new(),
            listing: None,
            reports: Vec::new(),
            report_failures: Vec::new(),
            report_ok_then_fail: None,
            report_rate_limited: false,
            completed_name: None,
            signed_in: false,
            run_license: None,
            warnings: None,
            project: ProjectRead::Version(0),
            project_failures: 0,
        }
    }
}

struct Run {
    output: Output,
    requests: Vec<Request>,
    /// The pull request's state after the run.
    scene: Scene,
    /// What the run wrote to `GITHUB_STEP_SUMMARY`.
    step_summary: Option<String>,
}

impl Run {
    fn stdout(&self) -> String {
        String::from_utf8_lossy(&self.output.stdout).into_owned()
    }

    fn stderr(&self) -> String {
        String::from_utf8_lossy(&self.output.stderr).into_owned()
    }

    fn stderr_lines(&self) -> Vec<String> {
        self.stderr().lines().map(ToOwned::to_owned).collect()
    }

    fn requests_to(&self, method: &str, path: &str) -> Vec<&Request> {
        self.requests
            .iter()
            .filter(|request| request.method == method && request.path == path)
            .collect()
    }

    fn job_reads(&self) -> usize {
        self.requests_to("GET", JOB_PATH).len()
    }

    fn position(&self, method: &str, path: &str) -> Option<usize> {
        self.requests
            .iter()
            .position(|request| request.method == method && request.path == path)
    }

    fn assert_success(&self) {
        assert!(self.output.status.success(), "{}", self.stderr());
    }

    fn assert_no_marker(&self) {
        for printed in [self.stdout(), self.stderr()] {
            for marker in MARKERS {
                assert!(!printed.contains(marker), "{marker} in {printed}");
            }
        }
    }

    /// The echo prints `callback` through `sanitize_json`, which the test shares with the binary's build,
    /// so a debug build prints it in full and a release build sanitizes it. Nothing else prints a marker.
    #[expect(clippy::expect_used, reason = "test helper")]
    fn assert_echo(&self, callback: &bencher_json::JsonNewCallback) {
        let stdout = self.stdout();
        let (before, after) = stdout.split_once(ECHO).expect("The run printed no echo");
        let mut values = serde_json::Deserializer::from_str(after).into_iter::<serde_json::Value>();
        let mut echo = values
            .next()
            .expect("The run printed no echo")
            .expect("The echo is not JSON");
        let rest = after
            .get(values.byte_offset()..)
            .expect("The echo ends inside stdout");
        let printed = echo
            .pointer_mut("/job/callback")
            .map(serde_json::Value::take)
            .expect("The echo has no callback");
        assert_eq!(printed, bencher_json::sanitize_json(callback), "{stdout}");
        for printed in [before, &echo.to_string(), rest, &self.stderr()] {
            for marker in MARKERS.iter().chain(&[GITHUB_TOKEN]) {
                assert!(!printed.contains(marker), "{marker} in {printed}");
            }
        }
    }

    /// The requests to the GitHub API.
    fn github(&self) -> Vec<(&str, &str)> {
        self.requests
            .iter()
            .filter(|request| request.path.starts_with("/repos/"))
            .map(|request| (request.method.as_str(), request.path.as_str()))
            .collect()
    }

    #[expect(clippy::expect_used, reason = "test helper")]
    fn body(&self, method: &str, path: &str) -> serde_json::Value {
        let requests = self.requests_to(method, path);
        assert_eq!(requests.len(), 1, "one {method} {path}");
        let request = requests.first().expect("one request");
        serde_json::from_str(&request.body).expect("Failed to parse a request body")
    }

    #[expect(clippy::expect_used, reason = "test helper")]
    fn bodies(&self, method: &str, path: &str) -> Vec<serde_json::Value> {
        self.requests_to(method, path)
            .iter()
            .map(|request| {
                serde_json::from_str(&request.body).expect("Failed to parse a request body")
            })
            .collect()
    }

    /// The method and path of every request, to either API.
    fn calls(&self) -> Vec<(&str, &str)> {
        self.requests
            .iter()
            .map(|request| (request.method.as_str(), request.path.as_str()))
            .collect()
    }

    /// The lines of stderr from the one that says the job was submitted.
    fn stderr_from_submit(&self) -> Vec<String> {
        self.stderr_lines()
            .into_iter()
            .skip_while(|line| !line.starts_with(SUBMITTED))
            .collect()
    }

    /// The `github` of the job the run submitted.
    #[expect(clippy::expect_used, reason = "test helper")]
    fn sent_github(&self) -> serde_json::Value {
        self.body("POST", "/v0/run")
            .pointer("/job/github")
            .cloned()
            .expect("The run carries no `github`")
    }
}

/// The callback that `CALLBACK` and `body` describe.
#[expect(clippy::expect_used, reason = "test helper")]
fn callback(body: Option<serde_json::Value>) -> bencher_json::JsonNewCallback {
    bencher_json::JsonNewCallback::new(
        URL,
        [
            ("Authorization", "Bearer token-marker"),
            ("X-Key", "key-marker"),
        ]
        .map(|(name, value)| (name.to_owned(), value.to_owned())),
        body,
    )
    .expect("The callback is valid")
}

/// Run `bencher run` with `args` against the stand-in.
fn bencher_run(job_read: JobRead, args: &[&str]) -> Run {
    bencher_run_with(
        StandIn {
            job_read,
            version: VersionRead::Current,
            check_runs: CheckRuns::Create,
        },
        None,
        args,
    )
}

/// Run `bencher run` with `args` against the stand-in, in the GitHub Actions environment if given.
fn bencher_run_with(stand_in: StandIn, github: Option<&GitHub>, args: &[&str]) -> Run {
    bencher_run_in(stand_in, github, &[], args)
}

/// Run `bencher run` with `args` against the stand-in, with `env` and in the GitHub Actions environment if given.
fn bencher_run_in(
    stand_in: StandIn,
    github: Option<&GitHub>,
    env: &[(&str, &str)],
    args: &[&str],
) -> Run {
    bencher_run_in_scene(stand_in, Scene::default(), github, env, args)
}

/// Run `bencher run` with `args` against the stand-in set to `scene`, with `env` and in the GitHub Actions environment if given.
fn bencher_run_in_scene(
    stand_in: StandIn,
    scene: Scene,
    github: Option<&GitHub>,
    env: &[(&str, &str)],
    args: &[&str],
) -> Run {
    bencher_in_scene(stand_in, scene, github, env, &["run"], args)
}

/// Run the `bencher` subcommand with `args` against the stand-in set to `scene`, with `env` and in the GitHub Actions environment if given.
#[expect(clippy::expect_used, reason = "test helper")]
fn bencher_in_scene(
    stand_in: StandIn,
    mut scene: Scene,
    github: Option<&GitHub>,
    env: &[(&str, &str)],
    subcommand: &[&str],
    args: &[&str],
) -> Run {
    let listener = TcpListener::bind("127.0.0.1:0").expect("Failed to bind a free port");
    let addr = listener
        .local_addr()
        .expect("Failed to read the bound address");
    // Each test runs in its own process, and the port is unique while it is bound.
    let tmp = Path::new(env!("CARGO_TARGET_TMPDIR"));
    let event_path = tmp.join(format!("event-{}-{}.json", std::process::id(), addr.port()));
    let summary_path = tmp.join(format!("summary-{}-{}.md", std::process::id(), addr.port()));
    let config_dir = tmp.join(format!("config-{}-{}", std::process::id(), addr.port()));
    if scene.signed_in {
        std::fs::create_dir_all(config_dir.join("bencher")).expect("Failed to make a directory");
        let sign_in = serde_json::json!({
            format!("http://{addr}"): {
                "access_token": "bencher_oauth_aB3xY9mN2pQ7rS4tU8vW1zK5jL0fGh",
                "refresh_token": "bencher_refresh_aB3xY9mN2pQ7rS4tU8vW1zK5jL0fGh",
                "expires_at": i64::MAX,
                "scope": "user",
                "user": UUID,
            }
        });
        std::fs::write(config_dir.join("bencher/auth.json"), sign_in.to_string())
            .expect("Failed to write the sign-in");
    }
    let mut command = Command::new(env!("CARGO_BIN_EXE_bencher"));
    command
        .env_clear()
        .envs([crate::ROOT_CERTS])
        .env("XDG_CONFIG_HOME", &config_dir)
        // No keychain: the Secret Service's bus is not there.
        .env(
            "DBUS_SESSION_BUS_ADDRESS",
            format!("unix:path={}", config_dir.join("no-bus").display()),
        )
        .envs(env.iter().copied())
        .args(subcommand)
        .args(["--host", &format!("http://{addr}")])
        .args(args);
    if let Some(github) = github {
        std::fs::write(&event_path, github.event.to_string()).expect("Failed to write the event");
        command
            .env("GITHUB_ACTIONS", "true")
            .env("GITHUB_EVENT_NAME", github.event_name)
            .env("GITHUB_EVENT_PATH", &event_path)
            .env("GITHUB_SHA", GITHUB_SHA)
            .env("GITHUB_STEP_SUMMARY", &summary_path);
        let api_url = match github.api {
            GitHubApi::StandIn => Some(format!("http://{addr}")),
            GitHubApi::Unset => None,
            GitHubApi::Enterprise => Some(ENTERPRISE_API_URL.to_owned()),
        };
        if let Some(api_url) = api_url {
            command.env("GITHUB_API_URL", api_url);
        }
    }
    thread::scope(|scope| {
        let server = scope.spawn(move || {
            let requests = serve(&listener, stand_in, &mut scene);
            (requests, scene)
        });
        let output = command.output();
        stop(addr);
        let (requests, scene) = server.join().expect("The stand-in server panicked");
        let step_summary = std::fs::read_to_string(&summary_path).ok();
        for path in [&event_path, &summary_path] {
            // A run that writes no summary leaves no file to remove.
            drop(std::fs::remove_file(path));
        }
        drop(std::fs::remove_dir_all(&config_dir));
        Run {
            output: output.expect("Failed to run `bencher`"),
            requests,
            scene,
            step_summary,
        }
    })
}

/// A run of `--project project` on GitHub Actions against the stand-in, one attempt per request.
fn github_run(job_read: JobRead, github: &GitHub, args: &[&str]) -> Run {
    github_run_with(
        StandIn {
            job_read,
            version: VersionRead::Current,
            check_runs: CheckRuns::Create,
        },
        github,
        args,
    )
}

fn github_run_with(stand_in: StandIn, github: &GitHub, args: &[&str]) -> Run {
    bencher_run_with(
        stand_in,
        Some(github),
        &[
            &ATTEMPTS[..],
            &PROJECT,
            &["--github-actions", GITHUB_TOKEN],
            args,
        ]
        .concat(),
    )
}

/// Workflow 1: a pull request.
fn pull_request(api: GitHubApi) -> GitHub {
    GitHub {
        event_name: "pull_request",
        event: serde_json::json!({
            "number": 7,
            "pull_request": {
                "head": { "sha": HEAD_SHA, "repo": { "full_name": "owner/repo" } }
            },
            "repository": { "id": REPOSITORY_ID, "full_name": "owner/repo" }
        }),
        api,
    }
}

/// Workflow 1: a push, where `GITHUB_SHA` is the commit.
fn push(api: GitHubApi) -> GitHub {
    GitHub {
        event_name: "push",
        event: serde_json::json!({
            "ref": "refs/heads/main",
            "repository": { "id": REPOSITORY_ID, "full_name": "owner/repo" }
        }),
        api,
    }
}

/// Workflow 1 of a pull request from a fork: a `workflow_run` that names the pull request's head
/// but not its number.
fn workflow_run(api: GitHubApi) -> GitHub {
    GitHub {
        event_name: "workflow_run",
        event: serde_json::json!({
            "action": "completed",
            "workflow_run": { "event": "pull_request", "head_sha": HEAD_SHA },
            "repository": { "id": REPOSITORY_ID, "full_name": "owner/repo" }
        }),
        api,
    }
}

/// Workflow 2: the `repository_dispatch` a detached run's callback sends.
fn dispatch(client_payload: &serde_json::Value) -> GitHub {
    GitHub {
        event_name: "repository_dispatch",
        event: serde_json::json!({
            "action": "bencher_run",
            "branch": "main",
            "client_payload": client_payload,
            "repository": { "full_name": "owner/repo" }
        }),
        api: GitHubApi::StandIn,
    }
}

/// A detached run of `--project project`, one attempt per request.
fn detach(job_read: JobRead, args: &[&str]) -> Run {
    bencher_run(job_read, &[&ATTEMPTS[..], &PROJECT, &DETACH, args].concat())
}

fn submitted() -> String {
    format!("{SUBMITTED}: {JOB}")
}

/// Answer each request in turn until the test sends `STOP`.
fn serve(listener: &TcpListener, stand_in: StandIn, scene: &mut Scene) -> Vec<Request> {
    let mut requests = Vec::new();
    for stream in listener.incoming() {
        let Ok(mut stream) = stream else {
            continue;
        };
        let Some(request) = read_request(&stream) else {
            continue;
        };
        if request.method == STOP {
            break;
        }
        let (status, body) = respond(&request, stand_in, scene);
        let response = format!(
            "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        );
        if stream.write_all(response.as_bytes()).is_err() {
            continue;
        }
        requests.push(request);
    }
    requests
}

fn read_request(stream: &TcpStream) -> Option<Request> {
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .ok()?;
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader.read_line(&mut line).ok()?;
    let mut request_line = line.split_whitespace();
    let method = request_line.next()?.to_owned();
    // The API client joins the host URL, which ends in a slash, to a path that starts with one.
    // The GitHub client pages its comment list with a query.
    let target = request_line.next().unwrap_or_default();
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let path = format!("/{}", path.trim_start_matches('/'));
    let mut content_length = 0;
    loop {
        let mut header = String::new();
        reader.read_line(&mut header).ok()?;
        let header = header.trim_end();
        if header.is_empty() {
            break;
        }
        if let Some((name, value)) = header.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            content_length = value.trim().parse().ok()?;
        }
    }
    let mut body = vec![0; content_length];
    reader.read_exact(&mut body).ok()?;
    Some(Request {
        method,
        path,
        query: query.to_owned(),
        body: String::from_utf8(body).ok()?,
    })
}

#[expect(clippy::expect_used, reason = "test helper")]
fn stop(addr: SocketAddr) {
    TcpStream::connect(addr)
        .and_then(|mut stream| stream.write_all(format!("{STOP}\r\n\r\n").as_bytes()))
        .expect("Failed to stop the stand-in server");
}

fn respond(request: &Request, stand_in: StandIn, scene: &mut Scene) -> (&'static str, String) {
    const OK: &str = "200 OK";
    const CREATED: &str = "201 Created";
    const NOT_FOUND: &str = "404 Not Found";
    const SERVER_ERROR: &str = "500 Internal Server Error";
    // The API's error shape, so the client sees an error response rather than an odd payload.
    let error = |status, message| {
        (
            status,
            serde_json::json!({ "request_id": "request", "message": message }).to_string(),
        )
    };
    let not_found = || error(NOT_FOUND, "Not Found");
    let StandIn {
        job_read,
        version,
        check_runs,
    } = stand_in;
    let (method, path) = (request.method.as_str(), request.path.as_str());
    if path.starts_with("/repos/owner/repo/") {
        return respond_github(request, check_runs, scene).unwrap_or_else(not_found);
    }
    if method == "GET"
        && let Some(uuid) = path.strip_prefix("/v0/projects/project/reports/")
        && let Some(position) = scene.report_failures.iter().position(|fail| *fail == uuid)
    {
        scene.report_failures.remove(position);
        return error(SERVER_ERROR, "Internal Server Error");
    }
    if method == "GET"
        && let Some(uuid) = path.strip_prefix("/v0/projects/project/reports/")
        && let Some((fail, left)) = scene.report_ok_then_fail.as_mut()
        && *fail == uuid
    {
        if *left == 0 {
            return error(SERVER_ERROR, "Internal Server Error");
        }
        *left -= 1;
    }
    if method == "GET"
        && let Some(report) = path
            .strip_prefix("/v0/projects/project/reports/")
            .and_then(|uuid| {
                scene
                    .reports
                    .iter()
                    .find(|report| report["uuid"].as_str() == Some(uuid))
            })
    {
        return (OK, report.to_string());
    }
    if method == "GET"
        && path
            .strip_prefix("/v0/projects/")
            .is_some_and(|project| !project.contains('/'))
    {
        return respond_project(scene);
    }
    match (method, path) {
        ("GET", VERSION_PATH) => match version {
            VersionRead::Current => (
                OK,
                serde_json::json!({ "version": env!("CARGO_PKG_VERSION") }).to_string(),
            ),
            VersionRead::Version(version) => {
                (OK, serde_json::json!({ "version": version }).to_string())
            },
            VersionRead::ServerError => error(SERVER_ERROR, "Internal Server Error"),
        },
        ("GET", REPORT_PATH) if std::mem::take(&mut scene.report_rate_limited) => {
            error("429 Too Many Requests", "Too many requests")
        },
        ("GET", REPORT_PATH) => (OK, json_report().to_string()),
        ("GET", CONSOLE_PATH) => (
            OK,
            serde_json::json!({ "url": "http://localhost:3000" }).to_string(),
        ),
        ("POST", "/v0/run" | "/v0/projects/project/reports") => {
            let mut report = json_report();
            if let Some(report) = report.as_object_mut() {
                if let Some(license) = &scene.run_license {
                    report.insert("license".to_owned(), license.clone());
                }
                if let Some(warnings) = &scene.warnings {
                    report.insert("warnings".to_owned(), warnings.clone());
                }
            }
            (CREATED, report.to_string())
        },
        ("GET", JOB_PATH) => respond_job(job_read).unwrap_or_else(not_found),
        _ => not_found(),
    }
}

const OK: &str = "200 OK";
const CREATED: &str = "201 Created";
const FORBIDDEN: &str = "403 Forbidden";

/// The job, as `job_read` has it.
#[expect(clippy::expect_used, reason = "test helper")]
fn respond_job(job_read: JobRead) -> Option<(&'static str, String)> {
    Some(match job_read {
        JobRead::Callback(state) => (
            OK,
            json_job(Some(serde_json::json!({ "state": state, "status": null }))).to_string(),
        ),
        JobRead::Status(status) => {
            let mut json_job = json_job(None);
            if let Some(json_job) = json_job.as_object_mut() {
                json_job.insert("status".to_owned(), serde_json::json!(status));
            }
            (OK, json_job.to_string())
        },
        JobRead::GitHub(github) => {
            let mut json_job = json_job(None);
            let github: serde_json::Value =
                serde_json::from_str(github).expect("The job's `github` must be JSON");
            if let Some(json_job) = json_job.as_object_mut() {
                json_job.insert("github".to_owned(), github);
            }
            (OK, json_job.to_string())
        },
        JobRead::Failed(error) => {
            let mut json_job = json_job(None);
            if let Some(json_job) = json_job.as_object_mut() {
                json_job.insert("status".to_owned(), serde_json::json!("failed"));
                json_job.insert(
                    "output".to_owned(),
                    serde_json::json!({ "results": [], "error": error }),
                );
            }
            (OK, json_job.to_string())
        },
        JobRead::CanceledWith(error_code) => {
            let mut json_job = json_job(None);
            if let Some(json_job) = json_job.as_object_mut() {
                json_job.insert("status".to_owned(), serde_json::json!("canceled"));
                json_job.insert("error_code".to_owned(), serde_json::json!(error_code));
            }
            ("200 OK", json_job.to_string())
        },
        JobRead::Coded(error_code, error) => {
            let mut json_job = json_job(None);
            if let Some(json_job) = json_job.as_object_mut() {
                json_job.insert("status".to_owned(), serde_json::json!("failed"));
                json_job.insert("error_code".to_owned(), serde_json::json!(error_code));
                if let Some(error) = error {
                    json_job.insert(
                        "output".to_owned(),
                        serde_json::json!({ "results": [], "error": error }),
                    );
                }
            }
            (OK, json_job.to_string())
        },
        JobRead::ProfileUnclaimed => {
            let mut json_job = json_job(None);
            if let Some(json_job) = json_job.as_object_mut() {
                json_job.insert(
                    "output".to_owned(),
                    serde_json::json!({ "results": [], "missing_profile": { "reason": "unclaimed" } }),
                );
            }
            (OK, json_job.to_string())
        },
        JobRead::NotFound => return None,
    })
}

/// A project, read once `project_failures` server errors are spent.
fn respond_project(scene: &mut Scene) -> (&'static str, String) {
    let error = |status, message| {
        (
            status,
            serde_json::json!({ "request_id": "request", "message": message }).to_string(),
        )
    };
    if scene.project_failures > 0 {
        scene.project_failures -= 1;
        return error("500 Internal Server Error", "Internal Server Error");
    }
    let mut project = json_report().get("project").cloned().unwrap_or_default();
    let fields = project.as_object_mut();
    match (scene.project, fields) {
        (ProjectRead::Version(version), Some(fields)) => {
            fields.insert("bmf_version".to_owned(), version.into());
            (OK, project.to_string())
        },
        (ProjectRead::NoVersion, Some(fields)) => {
            fields.remove("bmf_version");
            (OK, project.to_string())
        },
        (ProjectRead::NotFound | ProjectRead::Version(_) | ProjectRead::NoVersion, _) => {
            error("404 Not Found", "Not Found")
        },
        (ProjectRead::Forbidden, _) => error(FORBIDDEN, "Forbidden"),
    }
}

/// The GitHub API: check runs, the pull request, and its comments.
fn respond_github(
    request: &Request,
    check_runs: CheckRuns,
    scene: &mut Scene,
) -> Option<(&'static str, String)> {
    let (method, path) = (request.method.as_str(), request.path.as_str());
    let path = path.strip_prefix("/repos/owner/repo/")?;
    if let Some(id) = path.strip_prefix("check-runs") {
        return Some(match (method, id) {
            ("POST", "") => {
                if matches!(check_runs, CheckRuns::Unprocessable)
                    || (matches!(check_runs, CheckRuns::StartFails)
                        && request.body.contains("in_progress"))
                {
                    github_error("422 Unprocessable Entity", "Validation Failed")
                } else {
                    (CREATED, scene.check_run(NEW_CHECK, request).to_string())
                }
            },
            ("PATCH", id) => (
                OK,
                scene
                    .check_run(id.trim_start_matches('/').parse().ok()?, request)
                    .to_string(),
            ),
            _ => return None,
        });
    }
    if method == "GET" && path.starts_with("commits/") && path.ends_with("/check-runs") {
        return Some(list_check_runs(&request.query, scene));
    }
    if let Some(number) = path.strip_prefix("pulls/")
        && method == "GET"
    {
        scene.pull_reads += 1;
        if let Some((after, sha)) = scene.moved_head
            && scene.pull_reads > after
        {
            scene.pull_head = Some(sha);
        }
        if let Some(status) = scene.pull_status {
            return Some(github_error(
                status,
                "Resource not accessible by integration",
            ));
        }
        return Some(match scene.pull_head {
            Some(sha) => (
                OK,
                serde_json::json!({ "number": number.parse::<u64>().ok()?, "head": { "sha": sha } })
                    .to_string(),
            ),
            None => github_error("404 Not Found", "Not Found"),
        });
    }
    if let Some(id) = path.strip_prefix("issues/comments/") {
        return respond_comment(request, id.parse().ok()?, scene);
    }
    path.strip_prefix("issues/")?.strip_suffix("/comments")?;
    Some(match method {
        "GET" if scene.lists_before_failure.is_some_and(|left| left == 0) => {
            github_error("500 Internal Server Error", "Server Error")
        },
        "GET" => {
            if let Some(left) = scene.lists_before_failure.as_mut() {
                *left -= 1;
            }
            (
                OK,
                serde_json::Value::from(
                    scene
                        .comments
                        .iter()
                        .map(|(id, body)| scene.comment(*id, body))
                        .collect::<Vec<_>>(),
                )
                .to_string(),
            )
        },
        "POST" => {
            if let Some(limited) = scene.rate_limited() {
                return Some(limited);
            }
            let id = scene.next_comment;
            scene.next_comment += 1;
            let body = comment_body(request)?;
            let created = scene.comment(id, &body).to_string();
            scene.comments.push((id, body));
            if let Some(race) = scene.race.take() {
                scene.comments.push(race);
            }
            scene.comments.sort_by_key(|(id, _)| *id);
            (CREATED, created)
        },
        _ => return None,
    })
}

/// The next answer the scene scripts for a list of the check runs on the head SHA,
/// one page of it at a time.
fn list_check_runs(query: &str, scene: &mut Scene) -> (&'static str, String) {
    let page = query_value(query, "page").unwrap_or(1);
    let per_page = query_value(query, "per_page").unwrap_or(30);
    if page == 1 || scene.listing.is_none() {
        let answer = if scene.check_lists.len() > 1 {
            scene.check_lists.remove(0)
        } else {
            scene
                .check_lists
                .first()
                .cloned()
                .unwrap_or(CheckList::Runs(Vec::new()))
        };
        scene.listing = Some(answer);
    }
    match &scene.listing {
        Some(CheckList::Runs(check_runs)) => {
            let page = check_runs
                .iter()
                .skip((page - 1) * per_page)
                .take(per_page)
                .collect::<Vec<_>>();
            (
                OK,
                serde_json::json!({ "total_count": check_runs.len(), "check_runs": page })
                    .to_string(),
            )
        },
        Some(CheckList::Forbidden) | None => {
            github_error(FORBIDDEN, "Resource not accessible by integration")
        },
    }
}

fn query_value(query: &str, name: &str) -> Option<usize> {
    query
        .split('&')
        .find_map(|pair| pair.strip_prefix(name)?.strip_prefix('='))?
        .parse()
        .ok()
}

/// A read, an update, or a delete of one pull request comment.
fn respond_comment(
    request: &Request,
    id: u64,
    scene: &mut Scene,
) -> Option<(&'static str, String)> {
    let position = scene
        .comments
        .iter()
        .position(|(comment, _)| *comment == id)?;
    Some(match request.method.as_str() {
        "GET" => {
            if let Some(replaced) = scene.replace_on_read.take() {
                scene.comments.remove(position);
                scene.comments.push(replaced);
                scene.comments.sort_by_key(|(id, _)| *id);
                return Some(github_error("404 Not Found", "Not Found"));
            }
            if let Some(body) = scene.overwrite_on_read.take() {
                scene.comments.get_mut(position)?.1 = body;
            }
            (
                OK,
                scene
                    .comment(id, &scene.comments.get(position)?.1)
                    .to_string(),
            )
        },
        "POST" | "PATCH" => {
            if let Some(limited) = scene.rate_limited() {
                return Some(limited);
            }
            if scene.vanish_on_update.contains(&id) {
                scene.vanish_on_update.retain(|vanish| *vanish != id);
                scene.comments.remove(position);
                return Some(github_error("404 Not Found", "Not Found"));
            }
            let body = comment_body(request)?;
            let updated = scene.comment(id, &body).to_string();
            scene.comments.get_mut(position)?.1 = body;
            (OK, updated)
        },
        "DELETE" => {
            if let Some(status) = scene.delete_status {
                github_error(status, "Server Error")
            } else if scene.undeletable.contains(&id) {
                github_error(FORBIDDEN, "Resource not accessible by integration")
            } else {
                scene.comments.remove(position);
                ("204 No Content", String::new())
            }
        },
        _ => return None,
    })
}

impl Scene {
    /// A check run as GitHub returns it after a create or an update: with the fields the request set.
    #[expect(clippy::indexing_slicing, reason = "test helper")]
    fn check_run(&self, id: u64, request: &Request) -> serde_json::Value {
        let mut check_run = check_run(id);
        if let Ok(serde_json::Value::Object(fields)) = serde_json::from_str(&request.body) {
            for field in ["name", "status", "conclusion", "external_id"] {
                if let Some(value) = fields.get(field) {
                    check_run[field] = value.clone();
                }
            }
        }
        if let Some(app) = &self.check_app {
            check_run["app"] = app.clone();
        }
        if let Some(name) = self.completed_name
            && request.body.contains("conclusion")
        {
            check_run["name"] = name.into();
        }
        check_run
    }

    /// A comment, written by the bot of the run's app unless a person wrote it.
    #[expect(clippy::indexing_slicing, reason = "test helper")]
    fn comment(&self, id: u64, body: &str) -> serde_json::Value {
        let mut comment = comment(id, body);
        if self.by_person.contains(&id) {
            comment["user"]["login"] = "octocat".into();
            comment["user"]["type"] = "User".into();
        }
        comment
    }

    /// GitHub's secondary rate limit, once the scene's writes run out.
    fn rate_limited(&mut self) -> Option<(&'static str, String)> {
        let left = self.writes_before_limit.as_mut()?;
        if *left == 0 {
            return Some(github_error(
                FORBIDDEN,
                "You have exceeded a secondary rate limit",
            ));
        }
        *left -= 1;
        None
    }
}

/// GitHub's error shape.
fn github_error(status: &'static str, message: &str) -> (&'static str, String) {
    (
        status,
        serde_json::json!({ "message": message, "documentation_url": "https://docs.github.com/rest" })
            .to_string(),
    )
}

fn comment_body(request: &Request) -> Option<String> {
    serde_json::from_str::<serde_json::Value>(&request.body)
        .ok()?
        .get("body")?
        .as_str()
        .map(ToOwned::to_owned)
}

// Every field `octocrab` requires of a check run.
fn check_run(id: u64) -> serde_json::Value {
    serde_json::json!({
        "id": id,
        "node_id": "CR_kwDOAAAAAA",
        "details_url": null,
        "head_sha": HEAD_SHA,
        "url": format!("https://api.github.com/repos/owner/repo/check-runs/{id}"),
        "html_url": null,
        "conclusion": null,
        "output": {
            "title": null,
            "summary": null,
            "text": null,
            "annotations_count": 0,
            "annotations_url": format!("https://api.github.com/repos/owner/repo/check-runs/{id}/annotations")
        },
        "started_at": null,
        "completed_at": null,
        "name": "Bencher Report",
        "pull_requests": [],
        "app": { "id": GITHUB_APP, "slug": "github-actions" }
    })
}

// Every field `octocrab` requires of an issue comment.
fn comment(id: u64, body: &str) -> serde_json::Value {
    let user = "https://api.github.com/users/github-actions";
    serde_json::json!({
        "id": id,
        "node_id": "IC_kwDOAAAAAA",
        "url": format!("https://api.github.com/repos/owner/repo/issues/comments/{id}"),
        "html_url": format!("https://github.com/owner/repo/pull/7#issuecomment-{id}"),
        "body": body,
        "user": {
            "login": "github-actions[bot]",
            "id": 1,
            "node_id": "BOT_kgDOAAAAAA",
            "avatar_url": "https://avatars.githubusercontent.com/in/1",
            "gravatar_id": "",
            "url": user,
            "html_url": "https://github.com/apps/github-actions",
            "followers_url": format!("{user}/followers"),
            "following_url": format!("{user}/following"),
            "gists_url": format!("{user}/gists"),
            "starred_url": format!("{user}/starred"),
            "subscriptions_url": format!("{user}/subscriptions"),
            "organizations_url": format!("{user}/orgs"),
            "repos_url": format!("{user}/repos"),
            "events_url": format!("{user}/events"),
            "received_events_url": format!("{user}/received_events"),
            "type": "Bot",
            "site_admin": false
        },
        "created_at": TIME
    })
}

fn json_report() -> serde_json::Value {
    serde_json::json!({
        "uuid": UUID,
        "project": {
            "uuid": UUID,
            "organization": UUID,
            "name": "Project",
            "slug": "project",
            "visibility": "public",
            "bmf_version": 0,
            "created": TIME,
            "modified": TIME
        },
        "branch": {
            "uuid": UUID,
            "project": UUID,
            "name": "main",
            "slug": "main",
            "head": { "uuid": UUID, "version": { "number": 1 }, "created": TIME },
            "created": TIME,
            "modified": TIME
        },
        "testbed": {
            "uuid": UUID,
            "project": UUID,
            "name": "base",
            "slug": "base",
            "created": TIME,
            "modified": TIME
        },
        "start_time": TIME,
        "end_time": TIME,
        "adapter": "magic",
        "results": [],
        "job": JOB,
        "created": TIME
    })
}

/// A finished job, so a run that waits for it stops after one poll rather than hanging a test.
pub fn json_job(callback: Option<serde_json::Value>) -> serde_json::Value {
    let mut json_job = serde_json::json!({
        "uuid": JOB,
        "report": UUID,
        "status": "processed",
        "spec": {
            "uuid": UUID,
            "name": "Test Spec",
            "slug": "test-spec",
            "os": "linux",
            "architecture": "x86_64",
            "cpu": 2,
            "memory": 4096,
            "disk": 8192,
            "network": false,
            "created": TIME,
            "modified": TIME
        },
        "timeout": 60,
        "created": TIME,
        "modified": TIME
    });
    if let (Some(callback), Some(json_job)) = (callback, json_job.as_object_mut()) {
        json_job.insert("callback".to_owned(), callback);
    }
    json_job
}

const UNREAD_LINE: &str = "- 4 more warnings: upgrade the CLI to read them";

// Kills a run that fails on a warning value this build does not know, in either mode, one
// that drops their count, and one that counts the entries rather than what they count.
#[test]
fn a_run_counts_the_warnings_it_cannot_read() {
    for strict in [&[][..], &["--strict"]] {
        let run = run_with_unread_warnings(strict);
        run.assert_success();
        let stdout = run.stdout();
        assert!(
            stdout.contains(&format!(
                "\n\nWarnings:\n- 2 thresholds skipped\n{UNREAD_LINE}\n"
            )),
            "{strict:?}: {stdout}"
        );
        assert!(
            !run.stderr().contains(UNREAD_LINE),
            "{strict:?}: {}",
            run.stderr()
        );
    }
}

// Kills a JSON or HTML run that drops the count of the warnings it cannot read, prints it on
// standard out, where it breaks the shape a script reads, or lets `--quiet` hide it.
#[test]
fn a_json_or_html_run_counts_the_warnings_it_cannot_read_on_stderr() {
    for format in ["json", "html"] {
        let run = run_with_unread_warnings(&["--quiet", "--format", format]);
        run.assert_success();
        let stdout = run.stdout();
        assert!(!stdout.contains("more warning"), "{format}: {stdout}");
        if format == "json" {
            let report: serde_json::Value =
                serde_json::from_str(&stdout).unwrap_or_else(|e| panic!("{e}: {stdout}"));
            assert_eq!(
                report.get("warnings"),
                Some(&serde_json::json!([
                    { "resource": "threshold", "action": "skip", "count": 2 }
                ])),
                "{stdout}"
            );
        }
        assert!(
            run.stderr_lines().iter().any(|line| line == UNREAD_LINE),
            "{format}: {}",
            run.stderr()
        );
    }
}

/// A run whose report holds a warning this build reads and 2 it does not, counting 4.
fn run_with_unread_warnings(args: &[&str]) -> Run {
    bencher_run_in_scene(
        StandIn {
            job_read: JobRead::NotFound,
            version: VersionRead::Current,
            check_runs: CheckRuns::Create,
        },
        Scene {
            warnings: Some(serde_json::json!([
                { "resource": "threshold", "action": "skip", "count": 2 },
                { "resource": "teleport", "action": "skip", "count": 3 },
                { "resource": "benchmark", "action": "vanish", "count": 1 },
            ])),
            ..Scene::default()
        },
        None,
        &[],
        &[
            &ATTEMPTS[..],
            &PROJECT,
            args,
            &[env!("CARGO_BIN_EXE_bencher"), "mock"],
        ]
        .concat(),
    )
}

#[test]
fn detached_callback_is_sent_whole_and_echoed_through_sanitize_json() {
    const BODY: &str = r#"{"outcome":"{{ job.status }}"}"#;
    let args = CALLBACK
        .iter()
        .chain(&["--callback-body", BODY])
        .copied()
        .collect::<Vec<_>>();
    let run = detach(JobRead::Callback("pending"), &args);
    run.assert_success();

    let posts = run.requests_to("POST", "/v0/run");
    let [post] = posts.as_slice() else {
        panic!("one run must be sent, not {}", posts.len());
    };
    let sent: serde_json::Value = serde_json::from_str(&post.body).unwrap();
    assert_eq!(sent["job"]["callback"]["url"], URL);
    assert_eq!(
        sent["job"]["callback"]["headers"],
        serde_json::json!({
            "authorization": "Bearer token-marker",
            "x-key": "key-marker",
        })
    );
    let body = serde_json::json!({ "outcome": "{{ job.status }}" });
    assert_eq!(sent["job"]["callback"]["body"], body);

    run.assert_echo(&callback(Some(body)));

    assert_eq!(run.job_reads(), 1);
    let stderr = run.stderr();
    assert!(stderr.contains(SUBMITTED), "{stderr}");
    assert!(!stderr.contains(SKIPPED), "{stderr}");
}

#[test]
fn skipped_callback_prints_the_notice() {
    let run = detach(JobRead::Callback("skipped"), &CALLBACK);
    run.assert_success();
    run.assert_echo(&callback(None));
    let lines = run.stderr_lines();
    let submitted = lines
        .iter()
        .position(|line| line.starts_with(SUBMITTED))
        .unwrap();
    assert_eq!(
        lines.get(submitted + 1).map(String::as_str),
        Some(SKIPPED),
        "{lines:#?}"
    );
    assert_eq!(
        lines.iter().filter(|line| line.as_str() == SKIPPED).count(),
        1
    );
    // Before the report, which consumes the check.
    assert!(
        run.position("GET", JOB_PATH).unwrap() < run.position("GET", CONSOLE_PATH).unwrap(),
        "the job must be read before the report is displayed"
    );

    let quiet = CALLBACK
        .iter()
        .chain(&["--quiet"])
        .copied()
        .collect::<Vec<_>>();
    let run = detach(JobRead::Callback("skipped"), &quiet);
    run.assert_success();
    assert!(!run.stderr().contains(SKIPPED), "{}", run.stderr());
}

#[test]
fn failed_job_read_prints_nothing_extra() {
    let run = detach(JobRead::NotFound, &CALLBACK);
    run.assert_success();
    assert_eq!(run.job_reads(), 1);
    assert_eq!(run.stderr_lines(), [submitted()]);
    assert_eq!(run.requests_to("POST", "/v0/run").len(), 1);
}

#[test]
fn job_read_uses_the_report_project() {
    // The project comes from the image, so the run has no `--project`.
    let args = [
        &ATTEMPTS[..],
        &["--image", "project:v1", "--detach"],
        &CALLBACK,
    ]
    .concat();
    let run = bencher_run(JobRead::Callback("skipped"), &args);
    run.assert_success();
    assert_eq!(run.job_reads(), 1);
    assert_eq!(run.stderr_lines(), [submitted(), SKIPPED.to_owned()]);
}

/// A detached run against a stand-in whose run report says `license` about its organization.
fn detach_with_license(license: serde_json::Value, args: &[&str]) -> Run {
    bencher_run_in_scene(
        StandIn {
            job_read: JobRead::Callback("skipped"),
            version: VersionRead::Current,
            check_runs: CheckRuns::Create,
        },
        Scene {
            run_license: Some(license),
            ..Scene::default()
        },
        None,
        &[],
        &[&ATTEMPTS[..], &PROJECT, &DETACH, args].concat(),
    )
}

// Fails if a run whose report says the organization is over its license prints nothing, or
// prints it under `--quiet`.
#[test]
fn run_prints_the_license_warning_of_its_report() {
    const OVER: &str = "Warning: The organization has 3 Benchmark Series active in the last 30 days, more than the 2 its Bencher Plus Enterprise license covers.";
    let license = serde_json::json!({ "over": { "active_series": 3, "series": 2 } });

    let run = detach_with_license(license.clone(), &[]);
    run.assert_success();
    assert!(
        run.stderr_lines().iter().any(|line| line == OVER),
        "{}",
        run.stderr()
    );

    let run = detach_with_license(license, &["--quiet"]);
    run.assert_success();
    assert!(
        !run.stderr().contains("Benchmark Series"),
        "{}",
        run.stderr()
    );
}

#[test]
fn detach_without_callback_reads_no_job() {
    let run = detach(JobRead::Callback("skipped"), &[]);
    run.assert_success();
    assert_eq!(run.job_reads(), 0);
    assert!(!run.stderr().contains(SKIPPED), "{}", run.stderr());
    let posts = run.requests_to("POST", "/v0/run");
    let [post] = posts.as_slice() else {
        panic!("one run must be sent, not {}", posts.len());
    };
    let sent: serde_json::Value = serde_json::from_str(&post.body).unwrap();
    assert!(sent["job"].get("callback").is_none(), "{sent}");
}

#[test]
fn invalid_callback_sends_nothing() {
    for (args, expected) in [
        (
            &["--callback-url", "http://receiver.example/path-marker"][..],
            "callback URL must use https",
        ),
        (
            &[
                "--callback-url",
                URL,
                "--callback-header",
                "Authorization Bearer token-marker",
            ][..],
            "`--callback-header` 1",
        ),
        (
            &[
                "--callback-url",
                URL,
                "--callback-header",
                "X Key: key-marker",
            ][..],
            "invalid name for callback header 1",
        ),
        (
            &[
                "--callback-url",
                URL,
                "--callback-body",
                r#"{"job":"{{ job.id }}"}"#,
            ][..],
            r#"callback body placeholder "{{ job.id }}" names an unknown value"#,
        ),
    ] {
        let run = detach(JobRead::Callback("pending"), args);
        let stderr = run.stderr();
        assert_eq!(run.output.status.code(), Some(1), "{stderr}");
        assert!(stderr.contains(expected), "{stderr}");
        run.assert_no_marker();
        assert!(run.requests.is_empty(), "{args:?} sent a request");
    }
}

// A workflow that still passes the removed flag. Kills a run that takes the flag and its token as
// the benchmark command, which would send the token in the job, and one that sends anything.
#[test]
fn a_removed_ci_callback_token_is_refused_before_any_request() {
    const TOKEN: &str = "callback-token-marker";
    let run = detach_on(
        POSTING,
        JobRead::GitHub(POST_PENDING),
        &pull_request(GitHubApi::Unset),
        &["--ci-callback-token", TOKEN],
    );
    let stderr = run.stderr();
    assert_eq!(run.output.status.code(), Some(1), "{stderr}");
    assert!(
        stderr.contains("`--ci-callback-token` is removed"),
        "{stderr}"
    );
    assert!(run.requests.is_empty(), "{:?}", run.calls());
    for output in [stderr, run.stdout()] {
        assert!(!output.contains(TOKEN), "{output}");
    }
}

#[test]
fn usage_errors_print_no_secret() {
    for args in [
        &[
            "--image",
            "alpine:3.18",
            "--detach",
            "--callback-header",
            "Authorization: Bearer token-marker",
        ][..],
        &["--image", "alpine:3.18", "--callback-url", URL][..],
        &[
            "--job",
            JOB,
            "--callback-header",
            "Authorization: Bearer token-marker",
        ][..],
        &["--job", JOB, "--callback-url", URL][..],
        &[
            "--image",
            "alpine:3.18",
            "--detach",
            "--github-actions",
            GITHUB_TOKEN,
            "--callback-url",
            URL,
        ][..],
    ] {
        let run = bencher_run(
            JobRead::Callback("pending"),
            &[&ATTEMPTS[..], &PROJECT, args].concat(),
        );
        assert_eq!(
            run.output.status.code(),
            Some(USAGE_ERROR),
            "{}",
            run.stderr()
        );
        run.assert_no_marker();
        assert!(!run.stderr().contains(GITHUB_TOKEN), "{}", run.stderr());
        assert!(run.requests.is_empty(), "{args:?} sent a request");
    }
}

// A job of a GitHub Actions workflow run attempt, without `--github-actions`.
const RUN_ATTEMPT: [(&str, &str); 4] = [
    ("GITHUB_ACTIONS", "true"),
    ("GITHUB_REPOSITORY", "owner/repo"),
    ("GITHUB_RUN_ID", "1234"),
    ("GITHUB_RUN_ATTEMPT", "1"),
];
const IDEMPOTENCY_KEY: &str = "BENCHER_START_POINT_IDEMPOTENCY_KEY";

#[test]
fn a_reset_sends_the_key_of_its_github_actions_run_attempt() {
    let reset = [&ATTEMPTS[..], &PROJECT, &DETACH, &["--start-point-reset"]].concat();
    let key = |env: &[(&str, &str)], args: &[&str]| {
        let run = bencher_run_in(
            StandIn {
                job_read: JobRead::Callback("skipped"),
                version: VersionRead::Current,
                check_runs: CheckRuns::Create,
            },
            None,
            env,
            args,
        );
        run.assert_success();
        run.body("POST", "/v0/run")
            .pointer("/start_point/idempotency_key")
            .filter(|key| !key.is_null())
            .cloned()
    };
    let rerun = [&RUN_ATTEMPT[..3], &[("GITHUB_RUN_ATTEMPT", "2")]].concat();
    let given = [&RUN_ATTEMPT[..], &[(IDEMPOTENCY_KEY, "matrix")]].concat();

    let job = key(&RUN_ATTEMPT, &reset);
    assert!(job.is_some());
    assert_eq!(key(&RUN_ATTEMPT, &reset), job, "another job of the attempt");
    assert_ne!(key(&rerun, &reset), job, "a rerun");
    assert_ne!(key(&given, &reset), job, "a given key");
    assert_eq!(key(&[], &reset), None, "outside of GitHub Actions");
    let act = [&RUN_ATTEMPT[..], &[("ACT", "true")]].concat();
    assert_eq!(key(&act, &reset), None, "under act");
    assert_eq!(
        key(&given, &[&ATTEMPTS[..], &PROJECT, &DETACH].concat()),
        None,
        "without a reset"
    );
}

#[test]
fn an_attach_ignores_the_start_point_idempotency_key_variable() {
    let run = bencher_run_in(
        StandIn {
            job_read: JobRead::Callback("delivered"),
            version: VersionRead::Current,
            check_runs: CheckRuns::Create,
        },
        None,
        &[(IDEMPOTENCY_KEY, "matrix")],
        &[&ATTEMPTS[..], &PROJECT, &["--job", JOB]].concat(),
    );
    run.assert_success();
    assert_eq!(run.job_reads(), 1);
}

/// A run of `--project project` that submits a job and does not wait for it, against a server
/// answering its version check with `version`.
fn submit_on(version: &'static str, args: &[&str]) -> Run {
    bencher_run_with(
        StandIn {
            job_read: JobRead::Callback("pending"),
            version: VersionRead::Version(version),
            check_runs: CheckRuns::Create,
        },
        None,
        &[&ATTEMPTS[..], &PROJECT, &DETACH, args].concat(),
    )
}

// Kills a run that sends no `profile`, or that sends one it was never given.
#[test]
fn profile_is_sent_only_when_it_is_asked_for() {
    for (args, sent) in [
        (&["--profile"][..], Some(serde_json::json!(true))),
        (&[][..], None),
    ] {
        let run = submit_on("0.6.22", args);
        run.assert_success();
        let body = run.body("POST", "/v0/run");
        assert_eq!(body["job"].get("profile"), sent.as_ref(), "{body}");
    }
}

// Kills a run that says nothing of the profile an unclaimed project never gets, which only a reader
// with a key finds in the job's output, and one that names what was never asked for.
#[test]
fn an_unclaimed_project_skips_what_was_asked_for() {
    let artifact = ["--artifact", "a.bin"];
    for (args, skipped) in [
        (&["--profile"][..], Some("the profile")),
        (&artifact[..], Some("artifacts")),
        (
            &[&["--profile"][..], &artifact].concat()[..],
            Some("artifacts and the profile"),
        ),
        (&[][..], None),
    ] {
        let run = submit_on("0.6.22", args);
        run.assert_success();
        let stderr = run.stderr();
        let said: Vec<_> = stderr
            .lines()
            .filter_map(|line| line.strip_prefix("Skipping ")?.split_once(": "))
            .collect();
        let named: Vec<_> = said.iter().map(|(what, _why)| *what).collect();
        assert_eq!(named, skipped.into_iter().collect::<Vec<_>>(), "{stderr}");
        assert!(
            said.iter()
                .all(|(_what, why)| why.contains("Project (project) is not claimed")),
            "{stderr}"
        );
    }
}

// Kills a run that waits for its job and then names again the profile that it said it skips.
#[test]
fn a_skipped_profile_is_named_once() {
    let run = bencher_run_with(
        StandIn {
            job_read: JobRead::ProfileUnclaimed,
            version: VersionRead::Version("0.6.22"),
            check_runs: CheckRuns::Create,
        },
        None,
        &[
            &ATTEMPTS[..],
            &PROJECT,
            &["--image", "alpine:3.18", "--job-poll-interval", "1"],
            &["--profile"],
        ]
        .concat(),
    );
    run.assert_success();
    let stderr = run.stderr();
    let named: Vec<_> = stderr
        .lines()
        .filter_map(|line| line.split_once(':'))
        .map(|(what, _why)| what)
        .filter(|what| what.contains("profile"))
        .collect();
    assert_eq!(named, ["Skipping the profile"], "{stderr}");
}

// Kills a run submitted to a server that drops `profile` in silence, a refusal of a run without
// it, and one that names no version to upgrade to.
#[test]
fn profile_needs_a_server_that_knows_it() {
    let run = submit_on("0.6.21", &["--profile"]);
    let stderr = run.stderr();
    assert_eq!(run.output.status.code(), Some(1), "{stderr}");
    assert!(
        stderr.contains("`--profile` needs a Bencher API server of v0.6.22 or later")
            && stderr.contains("this server is v0.6.21")
            && stderr.contains("Error Code: profile_needs_newer_server"),
        "{stderr}"
    );
    assert_eq!(run.calls(), [("GET", VERSION_PATH)]);

    submit_on("0.6.21", &[]).assert_success();
}

/// A server before the first one that posts a detached run's check and comment.
const BEFORE_POSTING: VersionRead = VersionRead::Version("0.6.17");
/// The first server that posts them.
const POSTING: VersionRead = VersionRead::Version("0.6.18");
const POST_PENDING: &str = r#"{ "state": "pending" }"#;
const POSTS_WHEN_FINISHED: &str = "Bencher posts the results to GitHub when the job finishes";
const APPROVAL_URL: &str = "https://github.com/settings/installations/42";
const GITHUB_COM_API_URL: &str = "https://api.github.com";
const ENTERPRISE_API_URL: &str = "https://github.example.com/api/v3";

/// A detached run on GitHub Actions against a server answering its version check with `version`.
fn detach_on(version: VersionRead, job_read: JobRead, github: &GitHub, args: &[&str]) -> Run {
    github_run_with(
        StandIn {
            job_read,
            version,
            check_runs: CheckRuns::Create,
        },
        github,
        &[&DETACH[..], args].concat(),
    )
}

/// A detached run on GitHub Actions, against a server that posts.
fn post(job_read: JobRead, github: &GitHub, args: &[&str]) -> Run {
    detach_on(POSTING, job_read, github, args)
}

// Kills a run that sends no `github`, drops, misreads, or adds a field of it, sends
// `--ci-public-links`, or composes the dispatch without a token alongside it.
#[test]
fn detach_asks_the_server_to_post_in_place_of_a_dispatch() {
    let run = post(
        JobRead::GitHub(POST_PENDING),
        &pull_request(GitHubApi::Unset),
        &[
            "--ci-id",
            "suite",
            "--ci-only-thresholds",
            "--ci-only-on-alert",
            "--ci-public-links",
        ],
    );
    run.assert_success();
    run.assert_no_marker();
    assert_eq!(
        run.sent_github(),
        serde_json::json!({
            "api_url": GITHUB_COM_API_URL,
            "repository_id": REPOSITORY_ID,
            "head_sha": HEAD_SHA,
            "number": 7,
            "ci_id": "suite",
            "ci_only_thresholds": true,
            "ci_only_on_alert": true,
        })
    );
    let sent = run.body("POST", "/v0/run");
    assert!(sent["job"].get("callback").is_none(), "{sent}");
    // The token of the workflow never leaves it.
    for request in &run.requests {
        assert!(!request.body.contains(GITHUB_TOKEN), "{}", request.path);
    }
}

// Kills a run that starts the check, resolves the project to name it, names the report in it,
// completes it, or writes a job summary. The stand-in is the run's GitHub API too, so every
// GitHub request is one of its calls. The one read of the project is its BMF version's.
#[test]
fn detach_posts_nothing_to_github() {
    for github in [pull_request(GitHubApi::StandIn), push(GitHubApi::StandIn)] {
        let run = post(JobRead::GitHub(POST_PENDING), &github, &[]);
        run.assert_success();
        let calls: Vec<_> = run
            .calls()
            .into_iter()
            .filter(|call| *call != ("GET", VERSION_PATH))
            .collect();
        assert_eq!(
            calls,
            [
                ("GET", "/v0/projects/project"),
                ("POST", "/v0/run"),
                ("GET", JOB_PATH),
                ("GET", CONSOLE_PATH)
            ],
            "{}",
            github.event_name
        );
        let stderr = run.stderr();
        assert!(!stderr.contains("GitHub Check"), "{stderr}");
        assert_eq!(run.step_summary, None, "{}", github.event_name);
    }
}

// Kills a `github` that takes the event's number over `--ci-number`, or that takes no number
// where only `--ci-number` names one.
#[test]
fn ci_number_names_the_pull_request() {
    for github in [
        pull_request(GitHubApi::Unset),
        workflow_run(GitHubApi::Unset),
    ] {
        let run = post(
            JobRead::GitHub(POST_PENDING),
            &github,
            &["--ci-number", "9"],
        );
        run.assert_success();
        assert_eq!(
            run.sent_github(),
            serde_json::json!({
                "api_url": GITHUB_COM_API_URL,
                "repository_id": REPOSITORY_ID,
                "head_sha": HEAD_SHA,
                "number": 9,
            }),
            "{}",
            github.event_name
        );
    }
}

// Kills a `github` with a number on a push, or at any commit but the one pushed.
#[test]
fn detach_on_a_push_sends_no_number() {
    let run = post(JobRead::GitHub(POST_PENDING), &push(GitHubApi::Unset), &[]);
    run.assert_success();
    assert_eq!(
        run.sent_github(),
        serde_json::json!({
            "api_url": GITHUB_COM_API_URL,
            "repository_id": REPOSITORY_ID,
            "head_sha": GITHUB_SHA,
        })
    );
}

// The server decides whether it posts to the run's GitHub, so this kills a run on GitHub
// Enterprise Server that is refused before submit, that starts a check, or that sends any API URL
// but the one GitHub Actions names.
#[test]
fn detach_on_github_enterprise_server_sends_its_api_url() {
    let run = post(
        JobRead::GitHub(POST_PENDING),
        &pull_request(GitHubApi::Enterprise),
        &[],
    );
    run.assert_success();
    assert_eq!(run.sent_github()["api_url"], ENTERPRISE_API_URL);
    let stderr = run.stderr();
    assert!(!stderr.contains("GitHub Check"), "{stderr}");
}

// Kills a `github` read outside of GitHub Actions, where no event names the pull request.
#[test]
fn detach_outside_of_github_actions_sends_no_github() {
    let run = bencher_run_with(
        StandIn {
            job_read: JobRead::GitHub(POST_PENDING),
            version: POSTING,
            check_runs: CheckRuns::Create,
        },
        None,
        &[
            &ATTEMPTS[..],
            &PROJECT,
            &DETACH,
            &["--github-actions", GITHUB_TOKEN],
        ]
        .concat(),
    );
    run.assert_success();
    let sent = run.body("POST", "/v0/run");
    assert!(sent["job"].get("github").is_none(), "{sent}");
}

// Kills a refusal that starts a check or submits the run, a run on github.com or on GitHub
// Enterprise Server sent to a server that cannot post it, and a message that names no other way.
#[test]
fn detach_without_a_callback_is_refused() {
    for (version, api, expected) in [
        (
            BEFORE_POSTING,
            GitHubApi::Unset,
            "needs a Bencher API server of v0.6.18 or later",
        ),
        (
            BEFORE_POSTING,
            GitHubApi::Enterprise,
            "needs a Bencher API server of v0.6.18 or later",
        ),
    ] {
        let run = detach_on(
            version,
            JobRead::GitHub(POST_PENDING),
            &pull_request(api),
            &[],
        );
        let stderr = run.stderr();
        assert_eq!(run.output.status.code(), Some(1), "{expected}: {stderr}");
        for expected in [expected, "`--callback-url`"] {
            assert!(stderr.contains(expected), "{expected}: {stderr}");
        }
        run.assert_no_marker();
        assert_eq!(run.calls(), [("GET", VERSION_PATH)], "{expected}");
    }
}

// Kills a run that reads no job after submit, prints nothing of a failed post, drops its reason
// or the approval link, or fails the run for it.
#[test]
fn a_failed_post_is_printed_and_the_run_succeeds() {
    for (github, expected) in [
        (
            r#"{ "state": "failed", "status": 422, "failure": "approval", "approval_url": "https://github.com/settings/installations/42" }"#,
            APPROVAL_URL,
        ),
        (
            r#"{ "state": "failed", "status": 403, "failure": "refused" }"#,
            "403",
        ),
    ] {
        let run = post(
            JobRead::GitHub(github),
            &pull_request(GitHubApi::Unset),
            &[],
        );
        run.assert_success();
        assert_eq!(run.job_reads(), 1);
        let lines = run.stderr_from_submit();
        let [submitted_line, notice] = lines.as_slice() else {
            panic!("{lines:#?}");
        };
        assert_eq!(*submitted_line, submitted());
        assert!(
            notice.starts_with("Warning: Bencher failed to post the results to GitHub: ")
                && notice.contains(expected),
            "{lines:#?}"
        );
    }
}

// Kills a pending post that prints nothing or prints a failure, a failed read of the job that
// fails the run or prints, and a notice that `--quiet` does not hold back.
#[test]
fn a_pending_post_says_when_it_posts() {
    let run = post(
        JobRead::GitHub(POST_PENDING),
        &pull_request(GitHubApi::Unset),
        &[],
    );
    run.assert_success();
    assert_eq!(
        run.stderr_from_submit(),
        [submitted(), POSTS_WHEN_FINISHED.to_owned()]
    );

    let run = post(JobRead::NotFound, &pull_request(GitHubApi::Unset), &[]);
    run.assert_success();
    assert_eq!(run.job_reads(), 1);
    assert_eq!(run.stderr_from_submit(), [submitted()]);

    let run = post(
        JobRead::GitHub(POST_PENDING),
        &pull_request(GitHubApi::Unset),
        &["--quiet"],
    );
    run.assert_success();
    assert_eq!(run.stderr(), "");
}

// Kills a dry run that drops `github` from its echo, or that calls more than the version check
// and the read of the project's BMF version.
#[test]
fn a_dry_run_echoes_the_post() {
    let run = post(
        JobRead::GitHub(POST_PENDING),
        &pull_request(GitHubApi::Unset),
        &["--dry-run"],
    );
    run.assert_success();
    assert_eq!(
        run.calls(),
        [("GET", VERSION_PATH), ("GET", "/v0/projects/project")]
    );
    let stdout = run.stdout();
    let (_, echo) = stdout.split_once(ECHO).unwrap();
    let echo: serde_json::Value = serde_json::Deserializer::from_str(echo)
        .into_iter()
        .next()
        .unwrap()
        .unwrap();
    assert_eq!(
        echo["job"]["github"],
        serde_json::json!({
            "api_url": GITHUB_COM_API_URL,
            "repository_id": REPOSITORY_ID,
            "head_sha": HEAD_SHA,
            "number": 7,
        })
    );
    assert!(echo["job"].get("callback").is_none(), "{echo}");
}

fn attach(github: &GitHub, args: &[&str]) -> Run {
    github_run(
        JobRead::Callback("delivered"),
        github,
        &[&["--job", JOB][..], args].concat(),
    )
}

/// The payload a detached run composes, with the given options under `bencher` and `github`.
fn payload(bencher: &serde_json::Value, github: &serde_json::Value) -> serde_json::Value {
    let mut payload = serde_json::json!({
        "bencher": { "project": "project", "job": JOB },
        "github": { "sha": HEAD_SHA },
    });
    for (key, fields) in [("bencher", bencher), ("github", github)] {
        if let (Some(object), Some(fields)) = (
            payload
                .get_mut(key)
                .and_then(serde_json::Value::as_object_mut),
            fields.as_object(),
        ) {
            object.extend(fields.clone());
        }
    }
    payload
}

fn comment_tag(id: &str) -> String {
    format!(r#"<div id="bencher.dev/projects/project/id/{id}"></div>"#)
}

#[test]
fn attach_completes_the_dispatched_check() {
    let run = attach(
        &dispatch(&payload(
            &serde_json::json!({ "ci_number": 7, "ci_id": "suite" }),
            &serde_json::json!({ "check": CHECK }),
        )),
        &[],
    );
    run.assert_success();
    run.assert_no_marker();
    let check = format!("{CHECK_RUNS}/{CHECK}");
    // No new check, and none at `GITHUB_SHA`.
    assert_eq!(
        run.github(),
        [&[("PATCH", check.as_str())][..], &GROUP_WRITE].concat()
    );
    let complete = run.body("PATCH", &check);
    assert_eq!(complete["conclusion"], "success");
    assert_eq!(complete["name"], "Bencher Report (suite)");
    let comment = run.body("POST", COMMENTS);
    assert!(
        comment["body"].as_str().unwrap().ends_with(&format!(
            r#"<div id="bencher.dev/projects/project/sha/{HEAD_SHA}"></div>"#
        )),
        "{comment}"
    );
    assert!(
        run.step_summary
            .is_some_and(|summary| summary.ends_with(&comment_tag("suite")))
    );
    for request in &run.requests {
        assert!(!request.body.contains(GITHUB_SHA), "{}", request.path);
    }
}

#[test]
fn attach_creates_the_check_at_the_dispatched_sha() {
    // With no pull request number, so no comment follows the check.
    let run = attach(
        &dispatch(&payload(&serde_json::json!({}), &serde_json::json!({}))),
        &[],
    );
    run.assert_success();
    let check = format!("{CHECK_RUNS}/{NEW_CHECK}");
    assert_eq!(
        run.github(),
        [("POST", CHECK_RUNS), ("PATCH", check.as_str())]
    );
    assert_eq!(run.body("POST", CHECK_RUNS)["head_sha"], HEAD_SHA);
    assert_eq!(run.body("PATCH", &check)["conclusion"], "success");
}

#[test]
fn attach_without_a_number_posts_no_comment() {
    let run = attach(
        &dispatch(&payload(
            &serde_json::json!({}),
            &serde_json::json!({ "check": CHECK }),
        )),
        &[],
    );
    run.assert_success();
    let check = format!("{CHECK_RUNS}/{CHECK}");
    assert_eq!(run.github(), [("PATCH", check.as_str())]);
    assert_eq!(run.body("PATCH", &check)["conclusion"], "success");
    assert!(
        run.stdout().lines().any(|line| line
            == "The `repository_dispatch` payload has no pull request number and `--ci-number` was not set. Skipping PR comment."),
        "{}",
        run.stdout()
    );
}

#[test]
fn explicit_ci_number_and_ci_id_win_over_the_payload() {
    let run = attach(
        &dispatch(&payload(
            &serde_json::json!({ "ci_number": 7, "ci_id": "suite" }),
            &serde_json::json!({ "check": CHECK }),
        )),
        &["--ci-number", "9", "--ci-id", "other"],
    );
    run.assert_success();
    let check = format!("{CHECK_RUNS}/{CHECK}");
    assert_eq!(
        run.github().get(..6),
        Some(
            &[
                ("PATCH", check.as_str()),
                ("GET", "/repos/owner/repo/pulls/9"),
                ("GET", CHECK_LIST),
                ("GET", "/repos/owner/repo/issues/9/comments"),
                ("POST", "/repos/owner/repo/issues/9/comments"),
                ("GET", "/repos/owner/repo/issues/9/comments"),
            ][..]
        ),
        "{:?}",
        run.github()
    );
    assert_eq!(run.body("PATCH", &check)["name"], "Bencher Report (other)");
    assert!(
        run.step_summary
            .is_some_and(|summary| summary.ends_with(&comment_tag("other")))
    );
}

#[test]
fn attach_tags_its_comment_as_the_detached_run() {
    let run = attach(
        &dispatch(&payload(
            &serde_json::json!({ "build_time": true, "file_size": true }),
            &serde_json::json!({ "check": CHECK }),
        )),
        &[],
    );
    run.assert_success();
    // The job summary holds the same comment as the pull request would.
    assert!(run.step_summary.as_ref().is_some_and(|summary| {
        summary.ends_with(&comment_tag("main/base/magic-build_time-file_size"))
    }));
    // The section's key is the same tag ID, from the report and the flags its kind names.
    assert_eq!(
        run.body("PATCH", &format!("{CHECK_RUNS}/{CHECK}"))["external_id"],
        format!("bencher:{UUID}:{UUID}:t-build_time-file_size")
    );
}

#[test]
fn malformed_payload_falls_back_with_a_warning() {
    for client_payload in [
        payload(
            &serde_json::json!({ "ci_number": 7 }),
            &serde_json::json!({ "sha": 7, "check": CHECK }),
        ),
        serde_json::json!("not an object"),
    ] {
        let run = attach(&dispatch(&client_payload), &[]);
        run.assert_success();
        let stderr = run.stderr();
        assert!(
            stderr.contains("Warning: failed to read the `repository_dispatch` payload"),
            "{stderr}"
        );
        // Today's attach: a new check at `GITHUB_SHA`, and no comment without `--ci-number`.
        let stdout = run.stdout();
        assert!(
            stdout.contains("Not running as a GitHub Action pull request event")
                && !stdout.contains("The `repository_dispatch` payload has no pull request number"),
            "{stdout}"
        );
        let check = format!("{CHECK_RUNS}/{NEW_CHECK}");
        assert_eq!(
            run.github(),
            [("POST", CHECK_RUNS), ("PATCH", check.as_str())]
        );
        assert_eq!(run.body("POST", CHECK_RUNS)["head_sha"], GITHUB_SHA);
    }
}

#[test]
fn attach_fails_the_dispatched_check_when_the_version_check_fails() {
    let run = bencher_run_with(
        StandIn {
            job_read: JobRead::Callback("delivered"),
            version: VersionRead::ServerError,
            check_runs: CheckRuns::Create,
        },
        Some(&dispatch(&payload(
            &serde_json::json!({ "ci_number": 7 }),
            &serde_json::json!({ "check": CHECK }),
        ))),
        &[
            &ATTEMPTS[..],
            &PROJECT,
            &["--github-actions", GITHUB_TOKEN, "--job", JOB],
        ]
        .concat(),
    );
    assert_eq!(run.output.status.code(), Some(1), "{}", run.stderr());
    let check = format!("{CHECK_RUNS}/{CHECK}");
    assert_eq!(run.github(), [("PATCH", check.as_str())]);
    assert_eq!(run.body("PATCH", &check)["conclusion"], "failure");
    assert_eq!(run.job_reads(), 0);
}

#[test]
fn attach_on_another_event_reads_no_payload() {
    let run = attach(&pull_request(GitHubApi::StandIn), &[]);
    run.assert_success();
    assert!(
        !run.stderr().contains("repository_dispatch"),
        "{}",
        run.stderr()
    );
    let check = format!("{CHECK_RUNS}/{NEW_CHECK}");
    assert_eq!(
        run.github(),
        [
            &[("POST", CHECK_RUNS), ("PATCH", check.as_str())][..],
            &GROUP_WRITE
        ]
        .concat()
    );
    assert_eq!(run.body("POST", CHECK_RUNS)["head_sha"], HEAD_SHA);
}

#[test]
fn only_the_attach_reads_the_payload() {
    // A run that a `repository_dispatch` happens to trigger starts its own check.
    let check = format!("{CHECK_RUNS}/{NEW_CHECK}");
    let run = github_run(
        JobRead::Status("processed"),
        &dispatch(&payload(
            &serde_json::json!({ "ci_number": 7 }),
            &serde_json::json!({ "check": CHECK }),
        )),
        &["--image", "alpine:3.18", "--job-poll-interval", "1"],
    );
    run.assert_success();
    assert_eq!(
        run.github(),
        [("POST", CHECK_RUNS), ("PATCH", check.as_str())]
    );
    assert_eq!(run.body("POST", CHECK_RUNS)["head_sha"], GITHUB_SHA);
}

/// The wait has a budget of 1 second, so the second read comes at its end.
///
/// Kills: a run that loses the results of a job that it waited for, since a rate limit refused its
/// first read of the report.
#[test]
fn a_rate_limited_read_of_the_report_does_not_end_the_run() {
    let run = bencher_run_in_scene(
        StandIn {
            job_read: JobRead::Status("processed"),
            version: VersionRead::Current,
            check_runs: CheckRuns::Create,
        },
        Scene {
            report_rate_limited: true,
            ..Scene::default()
        },
        None,
        &[],
        &[
            &ATTEMPTS[..],
            &PROJECT,
            &["--job", JOB, "--job-timeout", "1"],
        ]
        .concat(),
    );
    run.assert_success();
    assert_eq!(run.requests_to("GET", REPORT_PATH).len(), 2);
}

/// Kills: a run that reports a failed job as an unknown error when the job records why it failed.
#[test]
fn a_failed_job_prints_its_recorded_error() {
    const REFUSAL: &str =
        "Results parsed as BMF version 1, but the remote job was accepted at BMF version 0.";
    let run = bencher_run(
        JobRead::Failed(REFUSAL),
        &[
            &ATTEMPTS[..],
            &PROJECT,
            &["--image", "alpine:3.18", "--job-poll-interval", "1"],
        ]
        .concat(),
    );
    assert_eq!(run.output.status.code(), Some(1), "{}", run.stderr());
    assert!(
        run.stderr()
            .contains(&format!("Remote job failed: {REFUSAL}")),
        "{}",
        run.stderr()
    );
}

/// A benchmark's own colors and progress lines are the user's, on this machine and in a remote job.
///
/// Kills: a final error that takes them out, which is all that a quiet run prints.
#[test]
fn a_failed_benchmark_keeps_its_own_output() {
    const OUTPUT: &str = "\u{1b}[1m\u{1b}[91merror[E0308]\u{1b}[0m: 10%\r20%";
    let printf = r"printf '\033[1m\033[91merror[E0308]\033[0m: 10%%\r20%%' >&2; exit 3";
    for (job_read, args) in [
        (
            JobRead::NotFound,
            &["--quiet", "--adapter", "json", printf][..],
        ),
        (JobRead::Failed(OUTPUT), &["--quiet", "--job", JOB]),
    ] {
        let run = bencher_run(job_read, &[&ATTEMPTS[..], &PROJECT, args].concat());
        assert_eq!(run.output.status.code(), Some(1), "{}", run.stderr());
        assert!(run.stderr().contains(OUTPUT), "{:?}", run.stderr());
    }
}

/// A failed job says why, with a code of its own for a refused pull of its image and for a job that
/// ran out of time, also when the server canceled it. A run with no credential, which the server
/// shows no output, says how to see it.
///
/// Kills: an unknown error for a reader who only has to sign in, that hint for a run with a key, a
/// token, or a stored sign-in, which it does not help, or for a canceled job, which has no output, a
/// refused pull or a job out of time under the code of any other, and a code of a later server that
/// hides the failure.
#[test]
fn a_failed_job_says_why_or_how_to_see_why() {
    const KEY: &[&str] = &["--key", "bencher_user_aB3xY9mN2pQ7rS4tU8vW1zK5jL0fGh"];
    const SIGN_IN: &str = "Its output is shown only to a signed-in reader: \
        run `bencher auth login`, or open the report in Bencher.";
    const REFUSED: JobRead = JobRead::Coded("image_pull_refused", None);
    const REFUSAL: &str = "OCI error: The registry refused the request: 404 Not Found";
    const LATE: &str = "Execution error: Benchmark timeout: late";
    let hidden = format!("Remote job failed. {SIGN_IN}");
    let unknown = "Remote job failed: Unknown error".to_owned();
    let pull = "Remote job failed: the registry refused the pull of its image".to_owned();
    let late = "Remote job failed: it did not end within its time limit".to_owned();
    let canceled = "Remote job was canceled: Job was canceled".to_owned();
    let any = "job_failed";
    let refused = "image_pull_refused";
    let timeout = "job_timeout";
    for (job_read, args, signed_in, message, code) in [
        (JobRead::Status("failed"), &[][..], false, &hidden, any),
        (JobRead::Status("failed"), KEY, false, &unknown, any),
        (JobRead::Status("failed"), &[], true, &unknown, any),
        (
            JobRead::Status("failed"),
            &["--token", USER_TOKEN],
            false,
            &unknown,
            any,
        ),
        (REFUSED, &[], false, &format!("{pull}. {SIGN_IN}"), refused),
        (REFUSED, KEY, false, &pull, refused),
        (
            JobRead::Coded("image_pull_refused", Some(REFUSAL)),
            KEY,
            false,
            &format!("Remote job failed: {REFUSAL}"),
            refused,
        ),
        (
            JobRead::Coded(timeout, None),
            &[],
            false,
            &format!("{late}. {SIGN_IN}"),
            timeout,
        ),
        (JobRead::Coded(timeout, None), KEY, false, &late, timeout),
        (
            JobRead::Coded(timeout, Some(LATE)),
            KEY,
            false,
            &format!("Remote job failed: {LATE}"),
            timeout,
        ),
        (JobRead::CanceledWith(timeout), &[], false, &late, timeout),
        (JobRead::CanceledWith(timeout), KEY, false, &late, timeout),
        (
            JobRead::CanceledWith("a_later_code"),
            &[],
            false,
            &canceled,
            "job_canceled",
        ),
        (
            JobRead::Coded("a_later_code", Some(REFUSAL)),
            KEY,
            false,
            &format!("Remote job failed: {REFUSAL}"),
            any,
        ),
        (
            JobRead::Coded("a_later_code", None),
            &[],
            false,
            &hidden,
            any,
        ),
    ] {
        let run = bencher_run_in_scene(
            StandIn {
                job_read,
                version: VersionRead::Current,
                check_runs: CheckRuns::Create,
            },
            Scene {
                signed_in,
                ..Scene::default()
            },
            None,
            &[],
            &[&ATTEMPTS[..], &PROJECT, &["--job", JOB], args].concat(),
        );
        assert_eq!(run.output.status.code(), Some(1), "{}", run.stderr());
        let printed = format!(
            "\n{message}\nError Code: {code}\nDocs: https://bencher.dev/docs/reference/errors/{code}/"
        );
        assert!(
            run.stderr().contains(&printed),
            "{printed}\nin\n{}",
            run.stderr()
        );
    }
}

#[test]
fn attach_fails_the_dispatched_check_when_the_job_fails() {
    let assert_fails = |status: &'static str, conclusion: &str, message: &str| {
        let run = github_run(
            JobRead::Status(status),
            &dispatch(&payload(
                &serde_json::json!({ "ci_number": 7 }),
                &serde_json::json!({ "check": CHECK }),
            )),
            &["--job", JOB],
        );
        assert_eq!(
            run.output.status.code(),
            Some(1),
            "{status}: {}",
            run.stderr()
        );
        assert!(run.stderr().contains(message), "{}", run.stderr());
        let check = format!("{CHECK_RUNS}/{CHECK}");
        // The report still posts: the check completes, then the comment.
        assert_eq!(
            run.github(),
            [&[("PATCH", check.as_str())][..], &GROUP_WRITE].concat(),
            "{status}"
        );
        let complete = run.body("PATCH", &check);
        assert_eq!(complete["conclusion"], conclusion, "{status}");
        assert_eq!(complete["name"], "Bencher Report (Project)", "{status}");
        assert!(run.stdout().contains("View report:"), "{}", run.stdout());
        assert!(run.step_summary.is_some(), "{status}");
    };
    // The 3 run at once, so they share the time a comment takes to settle.
    thread::scope(|scope| {
        scope.spawn(|| assert_fails("failed", "failure", "Remote job failed"));
        scope.spawn(|| assert_fails("canceled", "cancelled", "Remote job was canceled"));
        // A payload with a number and no check: the comment follows the check the attach creates.
        scope.spawn(|| {
            let run = github_run(
                JobRead::Status("failed"),
                &dispatch(&payload(
                    &serde_json::json!({ "ci_number": 7 }),
                    &serde_json::json!({}),
                )),
                &["--job", JOB],
            );
            let check = format!("{CHECK_RUNS}/{NEW_CHECK}");
            assert_eq!(
                run.github(),
                [
                    &[("POST", CHECK_RUNS), ("PATCH", check.as_str())][..],
                    &GROUP_WRITE
                ]
                .concat(),
                "{}",
                run.stderr()
            );
        });
    });
}

#[test]
fn attach_creates_the_check_at_the_dispatched_sha_when_the_start_fails() {
    for (job_read, conclusion, code) in [
        (JobRead::Status("processed"), "success", 0),
        (JobRead::Status("failed"), "failure", 1),
    ] {
        let run = github_run_with(
            StandIn {
                job_read,
                version: VersionRead::Current,
                check_runs: CheckRuns::Unprocessable,
            },
            &dispatch(&payload(
                &serde_json::json!({ "ci_number": 7 }),
                &serde_json::json!({}),
            )),
            &["--job", JOB],
        );
        assert_eq!(run.output.status.code(), Some(code), "{}", run.stderr());
        let creates = run.bodies("POST", CHECK_RUNS);
        assert_eq!(creates.len(), 2, "{creates:?}");
        for create in &creates {
            assert_eq!(create["head_sha"], HEAD_SHA, "{create}");
            assert!(!create.to_string().contains(GITHUB_SHA), "{create}");
        }
        assert_eq!(creates[0]["status"], "in_progress");
        assert!(creates[0].get("conclusion").is_none(), "{}", creates[0]);
        assert_eq!(creates[1]["conclusion"], conclusion);
    }
}

#[test]
fn attached_run_fails_its_check_when_the_job_fails() {
    let run = github_run(
        JobRead::Status("failed"),
        &push(GitHubApi::StandIn),
        &["--image", "alpine:3.18", "--job-poll-interval", "1"],
    );
    assert_eq!(run.output.status.code(), Some(1), "{}", run.stderr());
    let check = format!("{CHECK_RUNS}/{NEW_CHECK}");
    assert_eq!(
        run.github(),
        [("POST", CHECK_RUNS), ("PATCH", check.as_str())]
    );
    assert_eq!(run.body("PATCH", &check)["conclusion"], "failure");
}
