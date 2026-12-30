use std::{
    fs::{self, File},
    io::{self, BufRead as _, BufReader},
    net::TcpListener,
    panic::resume_unwind,
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use anyhow::Context as _;
use camino::{Utf8Path, Utf8PathBuf};
use futures_concurrency::future::Race as _;
use regex::bytes::Regex;
use tempfile::TempDir;

use crate::parser::TaskE2e;

pub mod bombadil;
mod jobs;
mod profiles;
mod seed;

/// How long a server gets to answer its first request.
const STARTUP_TIMEOUT: Duration = Duration::from_secs(60);
const POLL_INTERVAL: Duration = Duration::from_millis(100);
/// Where Linux keeps files in memory.
const MEMORY: &str = "/dev/shm";
/// Lines of each server's log shown when the suite fails.
const LOG_TAIL: usize = 200;
const SENTRY_DSN: &str = "PUBLIC_SENTRY_DSN";
/// A loopback address nothing listens on, so no end-to-end run reports to
/// Sentry, while the console still draws what a Sentry build draws; the suite
/// intercepts what it needs to see.
const TEST_SENTRY_DSN: &str = "http://feedback@127.0.0.1:9/0";
/// Set to `true`, the console records no Sentry Replay, whose compression
/// worker can deadlock headless Chromium.
const SENTRY_NO_REPLAY: &str = "PUBLIC_SENTRY_NO_REPLAY";
const TURNSTILE_SITE_KEY: &str = "TURNSTILE_SITE_KEY";
/// Cloudflare's site key for tests, so the console asks for a Turnstile token as Bencher Cloud's
/// does; the suite answers in place of Cloudflare's script, and the API checks no token.
const TEST_TURNSTILE_SITE_KEY: &str = "1x00000000000000000000AA";
/// The API's debug defaults, which sign the old sign-in links and the unsubscribe links the suite
/// makes.
const ISSUER: &str = "http://localhost:3000/";
const SECRET_KEY: &str = "DO_NOT_USE_THIS_IN_PRODUCTION";
/// The secret the API and the suite's console share, as Bencher Cloud's do.
const RELAY_SECRET: &str = "DO_NOT_USE_THIS_RELAY_SECRET_IN_PRODUCTION";
/// The secret of a second console, which the API does not share.
const WRONG_RELAY_SECRET: &str = "NOT_THE_RELAY_SECRET_THE_API_SHARES";
/// An API URL nothing answers at, so the second console reaches the API only through
/// `INTERNAL_API_URL`.
const UNREACHABLE_API_URL: &str = "http://127.0.0.1:9";
const NODE_OPTIONS: &str = "NODE_OPTIONS";
/// What the console's image adds to `NODE_OPTIONS`: by default Node refuses past 16 KB of request
/// line and headers, which a URL the console relays reaches with its cookies.
const MAX_HTTP_HEADER_SIZE: &str = "--max-http-header-size=32768";
/// The app the suite connects to Bencher, whose redirects the browser never really reaches.
const OAUTH_CLIENT: &str = "https://client.example/oauth/client.json";
/// A test key, so the suite can show the identity scopes.
const OAUTH_SIGNING_KEY: &str =
    include_str!("../../../../../lib/bencher_token/src/test/oauth_signing_key.pem");

/// The console end-to-end suite, run against an API on a fresh database.
#[derive(Debug)]
pub struct E2e {
    skip_console_build: bool,
    playwright: Vec<String>,
}

impl From<TaskE2e> for E2e {
    fn from(task: TaskE2e) -> Self {
        let TaskE2e {
            skip_console_build,
            playwright,
        } = task;
        Self {
            skip_console_build,
            playwright,
        }
    }
}

impl E2e {
    pub async fn exec(&self) -> anyhow::Result<()> {
        let root = workspace_root().canonicalize_utf8()?;
        let console_dir = root.join("services/console");

        let (api_bin, cli_bin) =
            build(self.skip_console_build, &console_dir, build_console, || {
                Ok((
                    build_bin(&root, "bencher_api", "api")?,
                    build_bin(&root, "bencher_cli", "bencher")?,
                ))
            })?;

        let temp_dir = run_dir()?;
        let dir = Utf8Path::from_path(temp_dir.path())
            .context("The temporary directory is not UTF-8")?
            .to_owned();
        let mut servers = Servers::new(&dir);
        // Listening before the servers start, a signal ends the run and `servers`
        // still drops, instead of the harness dying and leaving them running.
        let stopped = stop_signal()?;
        let suite = async {
            let result = self
                .run(&mut servers, &dir, (&api_bin, &cli_bin), &console_dir)
                .await;
            if result.is_err() {
                servers.print_logs();
            }
            result
        };
        (suite, stopped).race().await
    }

    async fn run(
        &self,
        servers: &mut Servers,
        dir: &Utf8Path,
        (api_bin, cli_bin): (&Utf8Path, &Utf8Path),
        console_dir: &Utf8Path,
    ) -> anyhow::Result<()> {
        let (api_port, api_url) = free_port()?;
        let (console_port, console_url) = free_port()?;
        let (wrong_secret_console_port, wrong_secret_console_url) = free_port()?;

        servers.api = Some(spawn_api(
            api_bin,
            dir,
            api_port,
            &console_url,
            &servers.api_log,
        )?);
        wait_until_up(&format!("{api_url}/v0/server/version")).await?;

        let seed = seed::Seed::new(
            &api_url,
            &console_url,
            &wrong_secret_console_url,
            &dir.join("bencher.db"),
            servers.api_log.as_str(),
        )
        .await?;
        let seed_path = dir.join("seed.json");
        fs::write(&seed_path, serde_json::to_string_pretty(&seed)?)?;

        servers.console = Some(spawn_console(
            console_dir,
            console_port,
            &[
                ("BENCHER_API_URL", &api_url),
                ("BENCHER_RELAY_SECRET", RELAY_SECRET),
            ],
            &servers.console_log,
        )?);
        servers.wrong_secret_console = Some(spawn_console(
            console_dir,
            wrong_secret_console_port,
            &[
                ("BENCHER_API_URL", UNREACHABLE_API_URL),
                ("INTERNAL_API_URL", &api_url),
                ("BENCHER_RELAY_SECRET", WRONG_RELAY_SECRET),
            ],
            &servers.wrong_secret_console_log,
        )?);
        wait_until_up(&console_url).await?;
        wait_until_up(&wrong_secret_console_url).await?;

        println!("Running Playwright against {console_url}");
        // Not through `npx`, whose child would outlive it when a stop kills it.
        let playwright = console_dir.join("node_modules/.bin/playwright");
        let status = tokio::process::Command::new(playwright)
            .arg("test")
            .args(&self.playwright)
            .current_dir(console_dir)
            .env("BENCHER_E2E_SEED", &seed_path)
            .env("BENCHER_E2E_CLI", cli_bin)
            .kill_on_drop(true)
            .status()
            .await
            .context("Failed to run Playwright")?;
        anyhow::ensure!(status.success(), "Playwright failed: {status}");
        Ok(())
    }
}

/// Why a console build cannot serve the suite.
#[derive(Debug, PartialEq, Eq)]
enum Unfit {
    Missing,
    NoTestDsn,
    OtherDsn(Utf8PathBuf),
}

impl std::fmt::Display for Unfit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Missing => write!(f, "holds no build"),
            Self::NoTestDsn => write!(f, "reports to no test Sentry DSN"),
            Self::OtherDsn(file) => {
                write!(
                    f,
                    "reports to a Sentry DSN other than the test one in {file}"
                )
            },
        }
    }
}

/// The API and console processes, killed when dropped.
struct Servers {
    api: Option<Child>,
    api_log: Utf8PathBuf,
    console: Option<Child>,
    console_log: Utf8PathBuf,
    wrong_secret_console: Option<Child>,
    wrong_secret_console_log: Utf8PathBuf,
}

impl Servers {
    fn new(dir: &Utf8Path) -> Self {
        Self {
            api: None,
            api_log: dir.join("api.log"),
            console: None,
            console_log: dir.join("console.log"),
            wrong_secret_console: None,
            wrong_secret_console_log: dir.join("wrong_secret_console.log"),
        }
    }

    fn print_logs(&self) {
        for (name, path) in [
            ("API", &self.api_log),
            ("Console", &self.console_log),
            ("Wrong secret console", &self.wrong_secret_console_log),
        ] {
            let Ok(log) = fs::read_to_string(path) else {
                continue;
            };
            let lines = log.lines().collect::<Vec<_>>();
            let start = lines.len().saturating_sub(LOG_TAIL);
            println!("==== {name} log ({path}) ====");
            for line in lines.iter().skip(start) {
                println!("{line}");
            }
        }
    }
}

impl Drop for Servers {
    fn drop(&mut self) {
        for child in [
            self.console.as_mut(),
            self.wrong_secret_console.as_mut(),
            self.api.as_mut(),
        ]
        .into_iter()
        .flatten()
        {
            // A server that already exited has nothing left to kill or reap.
            if child.kill().is_ok() {
                drop(child.wait());
            }
        }
    }
}

fn workspace_root() -> Utf8PathBuf {
    Utf8Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// A directory for the run's database and logs, in memory where the system has such a place.
///
/// On a disk, SQLite's sync waits for whatever else is being written there, such as the files of
/// the build before it, and each write of the API waits for that sync, longer than a test waits.
fn run_dir() -> io::Result<TempDir> {
    tempfile::tempdir_in(MEMORY).or_else(|_| tempfile::tempdir())
}

/// Build the binaries with `build_bins` and the console with `build_console` at the same time.
///
/// Neither side is stopped when the other fails, since a console build cut short would leave
/// `astro.config.mjs` changed.
fn build<T: Send>(
    skip_console_build: bool,
    console_dir: &Utf8Path,
    build_console: impl FnOnce(&Utf8Path) -> anyhow::Result<()>,
    build_bins: impl FnOnce() -> anyhow::Result<T> + Send,
) -> anyhow::Result<T> {
    thread::scope(|scope| {
        let building = scope.spawn(build_bins);
        let console = prepare_console(skip_console_build, console_dir, build_console);
        let built = building.join().unwrap_or_else(|panic| resume_unwind(panic));
        match (console, built) {
            (Err(console), Err(bins)) => anyhow::bail!("{console:#}\n{bins:#}"),
            (console, built) => console.and(built),
        }
    })
}

/// Build a binary and return its path, as Cargo reports it.
fn build_bin(root: &Utf8Path, package: &str, bin: &str) -> anyhow::Result<Utf8PathBuf> {
    println!("Building {bin}");
    let mut child = Command::new("cargo")
        .args([
            "build",
            "--package",
            package,
            "--bin",
            bin,
            "--message-format=json-render-diagnostics",
        ])
        .current_dir(root)
        .stdout(Stdio::piped())
        .spawn()
        .context("Failed to run cargo build")?;
    let stdout = child.stdout.take().context("No cargo build output")?;
    let mut executable = None;
    for line in BufReader::new(stdout).lines() {
        let message: serde_json::Value = serde_json::from_str(&line?)?;
        if let Some(path) = message
            .get("executable")
            .and_then(serde_json::Value::as_str)
        {
            executable = Some(Utf8PathBuf::from(path));
        }
    }
    let status = child.wait()?;
    anyhow::ensure!(status.success(), "Failed to build {bin}: {status}");
    executable.with_context(|| format!("Cargo did not report the {bin} binary"))
}

/// Build the console with `build`, unless `skip_console_build` and its build can serve the suite.
fn prepare_console(
    skip_console_build: bool,
    console_dir: &Utf8Path,
    build: impl FnOnce(&Utf8Path) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    let dist = console_dir.join("dist");
    if skip_console_build {
        let Some(unfit) = unfit_build(&dist)? else {
            return Ok(());
        };
        println!("Rebuilding the console with the test environment: {dist} {unfit}");
    }
    build(console_dir)?;
    match unfit_build(&dist)? {
        Some(unfit) => anyhow::bail!("The console build in {dist} {unfit}"),
        None => Ok(()),
    }
}

/// Build the WebAssembly package and then the console, which imports it, with the Node adapter,
/// leaving `astro.config.mjs` as it was.
fn build_console(console_dir: &Utf8Path) -> anyhow::Result<()> {
    npm(console_dir, &["run", "wasm"])?;
    println!("Building the console");
    let config_path = console_dir.join("astro.config.mjs");
    let config = fs::read_to_string(&config_path)?;
    let built = npm(console_dir, &["run", "adapter", "node"])
        .and_then(|()| npm(console_dir, &["run", "build"]));
    fs::write(&config_path, config)?;
    built
}

/// Why the console build in `dist` cannot serve the suite, or `None` when it can.
/// Astro inlines `PUBLIC_SENTRY_DSN` at build time, so a build the suite did not make
/// reports to the Sentry DSN in `.env.production`.
fn unfit_build(dist: &Utf8Path) -> anyhow::Result<Option<Unfit>> {
    if !dist.is_dir() {
        return Ok(Some(Unfit::Missing));
    }
    let dsn = Regex::new(r"[a-z]+://\w+@[\w.:-]+/\d+")?;
    let mut test = false;
    let mut dirs = vec![dist.to_owned()];
    while let Some(dir) = dirs.pop() {
        let entries = dir
            .read_dir_utf8()
            .with_context(|| format!("Failed to read {dir}"))?;
        for entry in entries {
            let entry = entry?;
            if entry.file_type()?.is_dir() {
                dirs.push(entry.into_path());
                continue;
            }
            let path = entry.into_path();
            let file = fs::read(&path).with_context(|| format!("Failed to read {path}"))?;
            for found in dsn.find_iter(&file) {
                if found.as_bytes() != TEST_SENTRY_DSN.as_bytes() {
                    return Ok(Some(Unfit::OtherDsn(path)));
                }
                test = true;
            }
        }
    }
    Ok((!test).then_some(Unfit::NoTestDsn))
}

fn npm(dir: &Utf8Path, args: &[&str]) -> anyhow::Result<()> {
    let status = npm_command(dir, args)
        .status()
        .with_context(|| format!("Failed to run npm {}", args.join(" ")))?;
    anyhow::ensure!(status.success(), "npm {} failed: {status}", args.join(" "));
    Ok(())
}

fn npm_command(dir: &Utf8Path, args: &[&str]) -> Command {
    let mut command = Command::new("npm");
    command
        .args(args)
        .current_dir(dir)
        .env(SENTRY_DSN, TEST_SENTRY_DSN)
        .env(SENTRY_NO_REPLAY, "true")
        .env(TURNSTILE_SITE_KEY, TEST_TURNSTILE_SITE_KEY);
    command
}

/// A free port and its URL. The listener holds the port until its server starts, so neither another
/// pick nor another process gets it while the seed runs.
fn free_port() -> anyhow::Result<(TcpListener, String)> {
    let port = TcpListener::bind("127.0.0.1:0")?;
    let url = format!("http://{}", port.local_addr()?);
    Ok((port, url))
}

fn spawn_api(
    api_bin: &Utf8Path,
    dir: &Utf8Path,
    port: TcpListener,
    console_url: &str,
    log: &Utf8Path,
) -> anyhow::Result<Child> {
    let bind_address = port.local_addr()?;
    let config = serde_json::json!({
        "console": { "url": console_url },
        "security": {
            "issuer": ISSUER,
            "secret_key": SECRET_KEY,
            "relay_secret": RELAY_SECRET,
        },
        "server": {
            "bind_address": bind_address,
            "request_body_max_bytes": 1 << 22,
        },
        "logging": {
            "name": "Bencher API",
            "log": { "stderr_terminal": { "level": "info" } },
        },
        "database": { "file": dir.join("bencher.db") },
        "plus": {
            "oauth": {
                "issuer": format!("http://{bind_address}"),
                "signing_key": OAUTH_SIGNING_KEY,
                "clients": [{
                    "id": OAUTH_CLIENT,
                    "metadata": {
                        "client_id": OAUTH_CLIENT,
                        "client_name": "ChatGPT",
                        "redirect_uris": [
                            "https://client.example/callback",
                            "http://127.0.0.1/callback",
                        ],
                    },
                }],
            },
        },
    });
    let log = File::create(log)?;
    drop(port);
    Command::new(api_bin)
        .current_dir(dir)
        .env("BENCHER_CONFIG", config.to_string())
        .env("BENCHER_CONFIG_PATH", dir.join("bencher.json"))
        .stdout(log.try_clone()?)
        .stderr(log)
        .spawn()
        .context("Failed to start the API")
}

fn spawn_console(
    console_dir: &Utf8Path,
    port: TcpListener,
    env: &[(&str, &str)],
    log: &Utf8Path,
) -> anyhow::Result<Child> {
    let mut command = console_command(console_dir, port.local_addr()?.port(), env);
    let log = File::create(log)?;
    drop(port);
    command
        .stdout(log.try_clone()?)
        .stderr(log)
        .spawn()
        .context("Failed to start the console")
}

fn console_command(console_dir: &Utf8Path, port: u16, env: &[(&str, &str)]) -> Command {
    let mut command = Command::new("node");
    command
        .arg("dist/server/entry.mjs")
        .current_dir(console_dir)
        .env("HOST", "127.0.0.1")
        .env("PORT", port.to_string())
        .env(
            NODE_OPTIONS,
            node_options(std::env::var(NODE_OPTIONS).ok().as_deref()),
        )
        .envs(env.iter().copied())
        // The sign in pages offer GitHub, so the suite can follow a sign in through it.
        .env("OAUTH_GITHUB", "true")
        .env(SENTRY_DSN, TEST_SENTRY_DSN);
    command
}

/// The `NODE_OPTIONS` the suite was `given`, and after them what the console's image adds.
fn node_options(given: Option<&str>) -> String {
    match given.map(str::trim).filter(|given| !given.is_empty()) {
        Some(given) => format!("{given} {MAX_HTTP_HEADER_SIZE}"),
        None => MAX_HTTP_HEADER_SIZE.to_owned(),
    }
}

async fn wait_until_up(url: &str) -> anyhow::Result<()> {
    let client = reqwest::Client::new();
    let deadline = Instant::now() + STARTUP_TIMEOUT;
    while Instant::now() < deadline {
        if client
            .get(url)
            .send()
            .await
            .is_ok_and(|resp| resp.status().is_success())
        {
            return Ok(());
        }
        tokio::time::sleep(POLL_INTERVAL).await;
    }
    anyhow::bail!(
        "{url} did not answer within {} seconds",
        STARTUP_TIMEOUT.as_secs()
    )
}

/// Listen for SIGINT and SIGTERM from now on, failing with the first to arrive.
#[cfg(unix)]
fn stop_signal() -> anyhow::Result<impl Future<Output = anyhow::Result<()>>> {
    use tokio::signal::unix::{SignalKind, signal};

    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut terminate = signal(SignalKind::terminate())?;
    Ok(async move {
        let name = (
            async {
                interrupt.recv().await;
                "SIGINT"
            },
            async {
                terminate.recv().await;
                "SIGTERM"
            },
        )
            .race()
            .await;
        Err(anyhow::anyhow!("Stopped by {name}"))
    })
}

/// Listen for Ctrl-C from now on, failing when it arrives.
#[cfg(windows)]
fn stop_signal() -> anyhow::Result<impl Future<Output = anyhow::Result<()>>> {
    use tokio::signal::windows::ctrl_c;

    let mut ctrl_c = ctrl_c()?;
    Ok(async move {
        ctrl_c.recv().await;
        Err(anyhow::anyhow!("Stopped by Ctrl-C"))
    })
}

#[cfg(test)]
mod tests {
    use std::{cell::Cell, ffi::OsStr, fs, process::Command, sync::mpsc, time::Duration};

    use camino::Utf8Path;

    use super::{
        MAX_HTTP_HEADER_SIZE, NODE_OPTIONS, SENTRY_DSN, SENTRY_NO_REPLAY, TEST_SENTRY_DSN,
        TEST_TURNSTILE_SITE_KEY, TURNSTILE_SITE_KEY, Unfit, console_command, node_options,
        npm_command, prepare_console, unfit_build, workspace_root,
    };

    fn env<'c>(command: &'c Command, name: &str) -> Option<&'c OsStr> {
        command
            .get_envs()
            .find_map(|(key, value)| (key == name).then_some(value))
            .flatten()
    }

    // Kills a test build or test server that inherits a Sentry DSN, which the
    // console's committed `.env.production` sets for production.
    #[test]
    fn console_builds_and_serves_with_the_test_sentry_dsn() {
        let dir = Utf8Path::new("services/console");
        let test = Some(OsStr::new(TEST_SENTRY_DSN));
        assert_eq!(env(&npm_command(dir, &["run", "build"]), SENTRY_DSN), test);
        assert_eq!(env(&console_command(dir, 3000, &[]), SENTRY_DSN), test);
    }

    // Kills a test server left at Node's 16 KB of request line and headers, one that drops the
    // `NODE_OPTIONS` the suite was given, and one that leaves a blank in front of the flag.
    #[test]
    fn console_serves_the_headers_the_image_reads() {
        let dir = Utf8Path::new("services/console");
        assert!(
            env(&console_command(dir, 3000, &[]), NODE_OPTIONS)
                .and_then(OsStr::to_str)
                .is_some_and(|options| options.ends_with(MAX_HTTP_HEADER_SIZE))
        );
        assert_eq!(node_options(None), "--max-http-header-size=32768");
        assert_eq!(node_options(Some(" ")), "--max-http-header-size=32768");
        assert_eq!(
            node_options(Some("--enable-source-maps")),
            "--enable-source-maps --max-http-header-size=32768"
        );
    }

    // Kills a test build with no Turnstile, which leaves the door's check untried.
    #[test]
    fn console_builds_with_the_test_turnstile_site_key() {
        let dir = Utf8Path::new("services/console");
        assert_eq!(
            env(&npm_command(dir, &["run", "build"]), TURNSTILE_SITE_KEY),
            Some(OsStr::new(TEST_TURNSTILE_SITE_KEY))
        );
    }

    // Kills a suite that rebuilds a console build it made, or serves one that is missing or
    // that reports to no test Sentry.
    #[test]
    fn console_build_reused_only_with_the_test_sentry_dsn() {
        let dir = tempfile::tempdir().unwrap();
        let dist = Utf8Path::from_path(dir.path()).unwrap().join("dist");
        assert_eq!(unfit_build(&dist).unwrap(), Some(Unfit::Missing));

        write(&dist.join("server/entry.mjs"), "export {};");
        assert_eq!(unfit_build(&dist).unwrap(), Some(Unfit::NoTestDsn));

        write(
            &dist.join("client/assets/sentry.js"),
            &init(TEST_SENTRY_DSN),
        );
        write(
            &dist.join("server/chunks/sentry.mjs"),
            &init(TEST_SENTRY_DSN),
        );
        assert_eq!(unfit_build(&dist).unwrap(), None);
    }

    // Kills a suite that serves a console built with `.env.production`, whose Sentry DSN the
    // Node and the Cloudflare builds both inline in the client and the server bundle.
    #[test]
    fn console_build_with_the_production_sentry_dsn_is_rebuilt() {
        let env =
            fs::read_to_string(workspace_root().join("services/console/.env.production")).unwrap();
        let production = env
            .lines()
            .find_map(|line| line.strip_prefix("PUBLIC_SENTRY_DSN="))
            .unwrap()
            .trim()
            .trim_matches(['"', '\'']);
        assert_ne!(production, TEST_SENTRY_DSN);

        for script in ["client/assets/sentry.js", "server/chunks/sentry.mjs"] {
            let dir = tempfile::tempdir().unwrap();
            let dist = Utf8Path::from_path(dir.path()).unwrap().join("dist");
            write(&dist.join(script), &init(production));
            let unfit = Some(Unfit::OtherDsn(dist.join(script)));
            assert_eq!(unfit_build(&dist).unwrap(), unfit);

            write(&dist.join("client/assets/test.js"), &init(TEST_SENTRY_DSN));
            assert_eq!(unfit_build(&dist).unwrap(), unfit);
        }
    }

    // Kills a suite that serves a reused build it should rebuild, rebuilds one it should serve,
    // skips no build without the flag, or serves a build of its own that is not clean.
    #[test]
    fn console_built_unless_a_reused_build_is_clean() {
        let dir = tempfile::tempdir().unwrap();
        let console_dir = Utf8Path::from_path(dir.path()).unwrap();
        let script = console_dir.join("dist/client/assets/sentry.js");
        let builds = Cell::new(0);

        prepare_console(true, console_dir, build(&script, &builds, TEST_SENTRY_DSN)).unwrap();
        assert_eq!(builds.get(), 1);
        prepare_console(true, console_dir, build(&script, &builds, TEST_SENTRY_DSN)).unwrap();
        assert_eq!(builds.get(), 1);
        prepare_console(false, console_dir, build(&script, &builds, TEST_SENTRY_DSN)).unwrap();
        assert_eq!(builds.get(), 2);

        write(&script, &init("https://key@sentry.example/1"));
        prepare_console(true, console_dir, build(&script, &builds, TEST_SENTRY_DSN)).unwrap();
        assert_eq!(builds.get(), 3);

        prepare_console(
            false,
            console_dir,
            build(&script, &builds, "https://key@sentry.example/1"),
        )
        .unwrap_err();
    }

    // Kills a harness that builds one side only after the other, and one that drops the failure of
    // a side.
    #[test]
    fn both_sides_build_at_once_and_report_each_failure() {
        const OTHER_SIDE: Duration = Duration::from_secs(60);

        for (console_fails, bins_fail, failure) in [
            (false, false, None),
            (true, false, Some("no console")),
            (false, true, Some("no binaries")),
            (true, true, Some("no console\nno binaries")),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let console_dir = Utf8Path::from_path(dir.path()).unwrap();
            let (tell_bins, console_began) = mpsc::sync_channel(1);
            let (tell_console, bins_began) = mpsc::sync_channel(1);
            let built = super::build(
                false,
                console_dir,
                |console_dir| {
                    tell_bins.send(())?;
                    bins_began.recv_timeout(OTHER_SIDE)?;
                    anyhow::ensure!(!console_fails, "no console");
                    write(
                        &console_dir.join("dist/client/assets/sentry.js"),
                        &init(TEST_SENTRY_DSN),
                    );
                    Ok(())
                },
                move || {
                    tell_console.send(())?;
                    console_began.recv_timeout(OTHER_SIDE)?;
                    anyhow::ensure!(!bins_fail, "no binaries");
                    Ok("binaries")
                },
            );
            match failure {
                None => assert_eq!(built.unwrap(), "binaries"),
                Some(failure) => assert_eq!(built.unwrap_err().to_string(), failure),
            }
        }
    }

    /// A console build that counts itself in `builds` and writes `script` reporting to `dsn`.
    fn build<'a>(
        script: &'a Utf8Path,
        builds: &'a Cell<u32>,
        dsn: &'a str,
    ) -> impl FnOnce(&Utf8Path) -> anyhow::Result<()> + 'a {
        move |_| {
            builds.set(builds.get() + 1);
            write(script, &init(dsn));
            Ok(())
        }
    }

    fn write(path: &Utf8Path, contents: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, contents).unwrap();
    }

    /// A script as the console's build writes it, with its Sentry DSN inlined.
    fn init(dsn: &str) -> String {
        format!("e.init({{dsn:`{dsn}`,environment:`production`}});")
    }

    // Kills a test build that records a Sentry Replay.
    #[test]
    fn console_builds_with_no_sentry_replay() {
        let dir = Utf8Path::new("services/console");
        assert_eq!(
            env(&npm_command(dir, &["run", "build"]), SENTRY_NO_REPLAY),
            Some(OsStr::new("true"))
        );
    }
}
