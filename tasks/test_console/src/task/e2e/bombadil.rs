use std::{
    collections::BTreeSet,
    fs,
    time::{Duration, Instant},
};

use anyhow::Context as _;
use camino::Utf8Path;
use futures_concurrency::future::Race as _;
use serde::Serialize;

use super::{
    RELAY_SECRET, Servers, build, build_bin, build_console, free_port, run_dir, seed, spawn_api,
    spawn_console, stop_signal, wait_until_up, workspace_root,
};
use crate::parser::TaskBombadil;

/// What Bombadil reads beside its specification, written for each run.
const RUN: &str = "bombadil/run.json";
/// axe-core, which the specification imports as text: Bombadil bundles any `.js` file as code.
const AXE: (&str, &str) = ("node_modules/axe-core/axe.min.js", "bombadil/axe.txt");
const SPECIFICATION: &str = "bombadil/spec.ts";
/// Where each reader's trace goes, under `services/console`.
const RESULTS: &str = "bombadil/results";
/// The pages drawn on the design system, which Bombadil keeps to: not the
/// classic onboarding and help, the other marketing pages, or a docs page no route names.
const EXPLORED: [&str; 13] = [
    "console/projects/*",
    "console/organizations*",
    "console/server/*",
    "console/github*",
    "console/setup*",
    "console/users/*/settings*",
    "console/users/*/keys*",
    "console/users/*/tokens*",
    "console/users/*/apps*",
    "console/users/*/organizations*",
    "perf/*",
    "auth/*",
    "explore/",
];
/// A proxy where nothing listens, so each request through it fails at once.
const REFUSES: &str = "http://127.0.0.1:9";
/// The script of Cloudflare's Turnstile, which the sign-in door loads.
const TURNSTILE: &str = "https://challenges.cloudflare.com/turnstile/v0/api.js";
/// How long Turnstile has to answer.
const TURNSTILE_TIMEOUT: Duration = Duration::from_secs(5);
/// The layouts whose scans stand in for the end-to-end tests Bombadil replaced: every route is
/// scanned at each, or the run fails.
const COVERED: [(&str, u16); 2] = [("desktop", 1280), ("phone", 390)];
/// The seconds each reader wanders before its part of the rest: even the few pages of some
/// readers hold much to click.
const FLOOR: u64 = 20;
/// The clicks and scrolls in a row, none of which the page got, that a run has to say.
const LOST: usize = 25;
/// Bombadil's exit code for an error that is not a violation, such as a browser that dies.
const ERRORED: i32 = 1;
/// Bombadil's exit code for a property it found violated, which its argument parser also uses for a refused argument.
const VIOLATION: i32 = 2;

/// Bombadil exploring a console against an API on a fresh, seeded database.
#[derive(Debug)]
pub struct Bombadil {
    skip_console_build: bool,
    /// The whole run: every reader covers its routes first, then they share what is left.
    time_limit: String,
}

impl From<TaskBombadil> for Bombadil {
    fn from(task: TaskBombadil) -> Self {
        let TaskBombadil {
            skip_console_build,
            time_limit,
        } = task;
        Self {
            skip_console_build,
            time_limit,
        }
    }
}

impl Bombadil {
    pub async fn exec(&self) -> anyhow::Result<()> {
        let root = workspace_root().canonicalize_utf8()?;
        let console_dir = root.join("services/console");

        let api_bin = build(self.skip_console_build, &console_dir, build_console, || {
            build_bin(&root, "bencher_api", "api")
        })?;

        let temp_dir = run_dir()?;
        let dir = Utf8Path::from_path(temp_dir.path())
            .context("The temporary directory is not UTF-8")?
            .to_owned();
        let mut servers = Servers::new(&dir);
        // Listening before the servers start, a signal ends the run and `servers`
        // still drops, instead of the harness dying and leaving them running.
        let stopped = stop_signal()?;
        let explored = async {
            let result = self.run(&mut servers, &dir, &api_bin, &console_dir).await;
            if result.is_err() {
                servers.print_logs();
            }
            result
        };
        (explored, stopped).race().await
    }

    async fn run(
        &self,
        servers: &mut Servers,
        dir: &Utf8Path,
        api_bin: &Utf8Path,
        console_dir: &Utf8Path,
    ) -> anyhow::Result<()> {
        let (api_port, api_url) = free_port()?;
        let (console_port, console_url) = free_port()?;

        servers.api = Some(spawn_api(
            api_bin,
            dir,
            api_port,
            &console_url,
            &servers.api_log,
        )?);
        wait_until_up(&format!("{api_url}/v0/server/version")).await?;

        // No second console runs, so the seed names this one in its place.
        let seed = seed::Seed::new(
            &api_url,
            &console_url,
            &console_url,
            &dir.join("bencher.db"),
            servers.api_log.as_str(),
        )
        .await?;
        let readers = seed.explorations();
        let (axe, axe_text) = AXE;
        fs::copy(console_dir.join(axe), console_dir.join(axe_text))?;

        servers.console = Some(spawn_console(
            console_dir,
            console_port,
            &[
                ("BENCHER_API_URL", &api_url),
                ("BENCHER_RELAY_SECRET", RELAY_SECRET),
            ],
            &servers.console_log,
        )?);
        wait_until_up(&format!("{console_url}/auth/login")).await?;
        fs::create_dir_all(console_dir.join(RESULTS))?;

        let end = Instant::now() + Duration::from_secs(seconds(&self.time_limit)?);
        // One reader at a time, each in a browser of its own, so the run costs one browser.
        let mut scanned = Vec::new();
        for reader in &readers {
            scanned.push(
                self.explore_as(reader, Pass::Cover, &console_url, console_dir, end)
                    .await?,
            );
        }
        let routes: Vec<u64> = readers
            .iter()
            .map(|reader| reader.exploration.routes().len() as u64)
            .collect();
        let left = end.saturating_duration_since(Instant::now()).as_secs();
        println!("Every route is covered, with {left} seconds left to wander");
        let mut end = Instant::now();
        for ((reader, limit), scanned) in readers.iter().zip(limits(left, &routes)).zip(scanned) {
            end += Duration::from_secs(limit);
            let pass = Pass::Wander { scanned };
            self.explore_as(reader, pass, &console_url, console_dir, end)
                .await?;
        }
        Ok(())
    }

    /// Explore as `reader` until `end`, with its session as a cookie, or none when signed out.
    /// A pass that covers its routes ends once it has, and fails if it has not by then; it gives
    /// the key of each state it scanned.
    async fn explore_as(
        &self,
        reader: &seed::Explorer<'_>,
        pass: Pass,
        console_url: &str,
        console_dir: &Utf8Path,
        end: Instant,
    ) -> anyhow::Result<BTreeSet<String>> {
        let seed::Explorer {
            name,
            session,
            exploration,
        } = reader;
        fs::write(
            console_dir.join(RUN),
            serde_json::to_string_pretty(&RunFile {
                pass: &pass,
                exploration,
            })?,
        )?;
        let start = format!("{console_url}{}", exploration.start());
        let name = match pass {
            Pass::Cover => (*name).to_owned(),
            Pass::Wander { .. } => format!("{name}-wander"),
        };
        let trace = console_dir.join(RESULTS).join(&name);
        // Not through `npx`, whose child would outlive it when a stop kills it.
        let bombadil = console_dir.join("node_modules/.bin/bombadil");
        let mut first_try = true;
        loop {
            let limit = time_limit(Instant::now(), end);
            println!("Running Bombadil as {name} against {console_url} for up to {limit}");
            let mut command = tokio::process::Command::new(&bombadil);
            command
                .args(["browser", "test", "--headless", "--no-sandbox"])
                .arg("--exit-on-violation")
                .args(["--time-limit", &limit])
                // Playwright's Desktop Chrome, which the end-to-end suite runs at.
                .args(["--width", "1280", "--height", "720"]);
            if let Some(session) = session {
                command.arg("--cookie").arg(format!(
                    "{}={session}; Secure; HttpOnly; Path=/",
                    seed::SESSION_COOKIE
                ));
            }
            command
                .arg("--output-path")
                .arg(&trace)
                .arg("--output-path-overwrite")
                .args(
                    EXPLORED.iter().flat_map(|path| {
                        ["--allow-url".to_owned(), format!("{console_url}/{path}")]
                    }),
                )
                .args(
                    exploration.docs().flat_map(|path| {
                        ["--allow-url".to_owned(), format!("{console_url}{path}")]
                    }),
                )
                .args([&start, SPECIFICATION])
                .current_dir(console_dir)
                .env("all_proxy", REFUSES)
                .env("no_proxy", no_proxy().await?)
                .kill_on_drop(true);
            let status = command.status().await.context("Failed to run Bombadil")?;
            let (scanned, missed) = if status.success() {
                let Coverage {
                    visited,
                    scanned,
                    lost,
                } = coverage(&bombadil, &trace)?;
                if let Some(warning) = lost.warning() {
                    println!("::warning::Bombadil as {name}: {warning}");
                }
                match pass {
                    Pass::Cover => (scanned, missing(&visited, &exploration.routes())),
                    Pass::Wander { .. } => (BTreeSet::new(), Vec::new()),
                }
            } else {
                (BTreeSet::new(), Vec::new())
            };
            match outcome(status.code(), first_try, missed) {
                Outcome::Covered => return Ok(scanned),
                Outcome::Retry => {
                    let failed = trace.with_extension("failed");
                    if trace.exists() {
                        fs::rename(&trace, &failed)?;
                    }
                    println!(
                        "Bombadil failed as {name} ({status}), its trace kept as {failed}; trying once more"
                    );
                    first_try = false;
                },
                Outcome::Violation => anyhow::bail!(
                    "Bombadil found a property violated as {name}, or was given arguments it refused; its trace is {trace}"
                ),
                Outcome::Failed => anyhow::bail!("Bombadil failed as {name}: {status}"),
                Outcome::Uncovered(missed) => anyhow::bail!(
                    "Bombadil as {name} did not scan every route, and reload those that ask for it, at every covered width; its trace is {trace}. Missed:\n{}",
                    missed.join("\n")
                ),
            }
        }
    }
}

/// What goes past the proxy that keeps the browser off other sites, since a page's load waits for
/// each file it takes from one, and Analytics would count the visit: Bombadil's own requests to its
/// browser, and Turnstile's unless it hangs too. Chrome reads its proxy from the environment only
/// on Linux.
async fn no_proxy() -> anyhow::Result<&'static str> {
    let client = reqwest::Client::builder()
        .timeout(TURNSTILE_TIMEOUT)
        .build()?;
    if client.get(TURNSTILE).send().await.is_ok() {
        return Ok("127.0.0.1,challenges.cloudflare.com");
    }
    println!("Turnstile does not answer, so the browser goes without it");
    Ok("127.0.0.1")
}

/// What a run as one reader is for. A reader covers its routes, visiting one after another and
/// reloading those that ask for it, before any reader wanders, so a slow machine wanders less and
/// still covers all.
#[derive(Debug, Serialize)]
#[serde(tag = "pass", rename_all = "snake_case")]
enum Pass {
    Cover,
    /// The states already scanned, which a scan would find the same.
    Wander {
        scanned: BTreeSet<String>,
    },
}

/// What `RUN` holds.
#[derive(Debug, Serialize)]
struct RunFile<'run> {
    #[serde(flatten)]
    pass: &'run Pass,
    #[serde(flatten)]
    exploration: &'run seed::Exploration,
}

/// What a run as one reader comes to.
#[derive(Debug, PartialEq, Eq)]
enum Outcome {
    /// No property violated, and no route left to cover.
    Covered,
    /// An error that is not a finding, such as a browser that dies, on the first try.
    Retry,
    /// A property violated, or an argument refused.
    Violation,
    /// An error on the retry, or an exit Bombadil does not give.
    Failed,
    /// No property violated, but these routes were not scanned, or not reloaded as they ask, at
    /// these widths.
    Uncovered(Vec<String>),
}

/// The outcome of a run that exited with `code`, and on success missed `missed`.
fn outcome(code: Option<i32>, first_try: bool, missed: Vec<String>) -> Outcome {
    match code {
        Some(0) => {
            if missed.is_empty() {
                Outcome::Covered
            } else {
                Outcome::Uncovered(missed)
            }
        },
        Some(VIOLATION) => Outcome::Violation,
        Some(ERRORED) => {
            if first_try {
                Outcome::Retry
            } else {
                Outcome::Failed
            }
        },
        _ => Outcome::Failed,
    }
}

/// What the trace of a pass shows.
#[derive(Debug, Default)]
struct Coverage {
    /// Every `<layout> <route index>` counted as scanned on arrival.
    visited: BTreeSet<String>,
    /// The key of every state scanned.
    scanned: BTreeSet<String>,
    lost: Lost,
}

/// The clicks and scrolls that no page got, as when the browser asks something in a dialog of its
/// own. Such a run only looks as if it wandered: that is said and not failed, since every route is
/// covered by then and the fault is in no page.
#[derive(Debug, Default)]
struct Lost {
    /// What the page had got at the last state.
    received: serde_json::Value,
    /// The last click a page got.
    click: Option<String>,
    in_a_row: usize,
    /// The most in a row, and the last click a page got before them.
    most: (usize, Option<String>),
}

impl Lost {
    fn add(&mut self, action: &serde_json::Value, received: &serde_json::Value, url: &str) {
        let got = *received != self.received;
        self.received = received.clone();
        let click = action.get("Click").or_else(|| action.get("DoubleClick"));
        let scroll = action.get("ScrollDown").or_else(|| action.get("ScrollUp"));
        if click.or(scroll).is_none() {
            return;
        }
        if !got {
            self.in_a_row += 1;
            if self.in_a_row > self.most.0 {
                self.most = (self.in_a_row, self.click.clone());
            }
            return;
        }
        self.in_a_row = 0;
        if let Some(click) = click {
            // A click that led to another page left what it was on behind.
            let on = received
                .get("pressed")
                .filter(|pressed| !pressed.is_null())
                .or_else(|| click.get("fingerprint"));
            self.click = Some(format!(
                "{} at {} of {url}",
                on.unwrap_or(&serde_json::Value::Null),
                click.get("point").unwrap_or(&serde_json::Value::Null)
            ));
        }
    }

    fn warning(&self) -> Option<String> {
        let (count, click) = &self.most;
        (*count >= LOST).then(|| {
            format!(
                "{count} clicks and scrolls in a row reached no page, after a click on {}",
                click.as_deref().unwrap_or("nothing yet")
            )
        })
    }
}

fn coverage(bombadil: &Utf8Path, trace: &Utf8Path) -> anyhow::Result<Coverage> {
    let output = std::process::Command::new(bombadil)
        .args(["trace", "--json"])
        .arg(trace)
        .output()
        .context("Failed to read Bombadil's trace")?;
    anyhow::ensure!(
        output.status.success(),
        "Failed to read Bombadil's trace {trace}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let mut coverage = Coverage::default();
    for line in String::from_utf8(output.stdout)?.lines() {
        let state: serde_json::Value = serde_json::from_str(line)?;
        let snapshots = state
            .pointer("/metadata/snapshots")
            .and_then(serde_json::Value::as_array);
        let field = |path| state.pointer(path).unwrap_or(&serde_json::Value::Null);
        for snapshot in snapshots.into_iter().flatten() {
            let value = snapshot.get("value");
            match snapshot.get("name").and_then(serde_json::Value::as_str) {
                Some("visited") => coverage.visited.extend(
                    value
                        .and_then(serde_json::Value::as_array)
                        .into_iter()
                        .flatten()
                        .filter_map(serde_json::Value::as_str)
                        .map(str::to_owned),
                ),
                Some("audit") => coverage.scanned.extend(
                    value
                        .and_then(|audit| audit.get("key"))
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_owned),
                ),
                Some("received") => coverage.lost.add(
                    field("/metadata/action"),
                    value.unwrap_or(&serde_json::Value::Null),
                    field("/metadata/state/url").as_str().unwrap_or_default(),
                ),
                _ => {},
            }
        }
    }
    anyhow::ensure!(
        !coverage.lost.received.is_null(),
        "Bombadil's trace {trace} does not say which clicks the pages got"
    );
    Ok(coverage)
}

/// Each route `visited` lacks at a covered layout, as the route and the width.
fn missing(visited: &BTreeSet<String>, routes: &[String]) -> Vec<String> {
    routes
        .iter()
        .enumerate()
        .flat_map(|(index, route)| {
            COVERED
                .into_iter()
                .filter(move |(layout, _)| !visited.contains(&format!("{layout} {index}")))
                .map(move |(_, width)| format!("{route} at {width} px"))
        })
        .collect()
}

/// Each reader's seconds of `total`, for readers with `routes` routes each: a
/// floor, less when `total` is short of it, and its part of the rest by its routes.
fn limits(total: u64, routes: &[u64]) -> Vec<u64> {
    let floor = FLOOR.min(total.checked_div(routes.len() as u64).unwrap_or_default());
    let rest = total - floor * routes.len() as u64;
    let all: u64 = routes.iter().sum();
    routes
        .iter()
        .map(|count| floor + (rest * count).checked_div(all).unwrap_or_default())
        .collect()
}

/// The seconds from `now` to `end` as Bombadil reads them, and at least one: it refuses none.
fn time_limit(now: Instant, end: Instant) -> String {
    format!("{}s", end.saturating_duration_since(now).as_secs().max(1))
}

/// `limit` in seconds, written as Bombadil reads it: `90s` or `3m`.
fn seconds(limit: &str) -> anyhow::Result<u64> {
    let (count, unit) = limit.split_at(limit.len().saturating_sub(1));
    let count: u64 = count.parse().with_context(|| {
        format!("A time limit is seconds or minutes, as `90s` or `3m`: {limit}")
    })?;
    match unit {
        "s" => Ok(count),
        "m" => Ok(count * 60),
        _ => anyhow::bail!("A time limit is seconds or minutes, as `90s` or `3m`: {limit}"),
    }
}

#[cfg(test)]
mod tests {
    use std::{
        collections::BTreeSet,
        time::{Duration, Instant},
    };

    use super::{FLOOR, LOST, Lost, Outcome, limits, missing, outcome, seconds, time_limit};

    // Kills a limit read in the wrong unit, and one that takes a unit Bombadil refuses.
    #[test]
    fn a_time_limit_reads_as_bombadil_reads_it() {
        assert_eq!(seconds("90s").ok(), Some(90));
        assert_eq!(seconds("3m").ok(), Some(180));
        assert_eq!(seconds("3h").ok(), None);
        assert_eq!(seconds("m").ok(), None);
    }

    // Kills a limit of no time once a run's end is past, which Bombadil refuses with the exit
    // code of a violation.
    #[test]
    fn a_run_past_its_end_still_gets_a_time_limit() {
        let now = Instant::now();
        let later = now + Duration::from_secs(90);
        assert_eq!(time_limit(now, later), "90s");
        assert_eq!(time_limit(now, now), "1s");
        assert_eq!(time_limit(later, now), "1s");
    }

    // Kills a retry on any exit but an error on the first try: a violation, a
    // signal, an unknown code, or a second error.
    #[test]
    fn only_an_error_on_the_first_try_is_retried() {
        assert_eq!(outcome(Some(1), true, Vec::new()), Outcome::Retry);
        assert_eq!(outcome(Some(1), false, Vec::new()), Outcome::Failed);
        assert_eq!(outcome(Some(2), true, Vec::new()), Outcome::Violation);
        assert_eq!(outcome(Some(3), true, Vec::new()), Outcome::Failed);
        assert_eq!(outcome(None, true, Vec::new()), Outcome::Failed);
    }

    // Kills a violation that passes, or that a retry gets a second chance at.
    #[test]
    fn a_violation_always_fails() {
        assert_eq!(outcome(Some(2), true, Vec::new()), Outcome::Violation);
        assert_eq!(outcome(Some(2), false, Vec::new()), Outcome::Violation);
    }

    // Kills a clean exit that passes with a route it missed.
    #[test]
    fn a_clean_exit_passes_only_with_every_route_covered() {
        assert_eq!(outcome(Some(0), true, Vec::new()), Outcome::Covered);
        assert_eq!(
            outcome(Some(0), true, vec!["/a at 390 px".to_owned()]),
            Outcome::Uncovered(vec!["/a at 390 px".to_owned()])
        );
    }

    // Kills a split that leaves a reader no floor, that splits the rest other than by routes,
    // or that hands out more than there is.
    #[test]
    fn each_reader_gets_the_floor_and_its_part_of_the_rest_by_routes() {
        assert_eq!(limits(FLOOR * 2 + 90, &[2, 1]), [FLOOR + 60, FLOOR + 30]);
        assert_eq!(limits(FLOOR * 2 - 10, &[2, 1]), [FLOOR - 5, FLOOR - 5]);
        assert_eq!(limits(0, &[2, 1]), [0, 0]);
    }

    // Kills a check that reads one covered width as enough, or that stops before the last route.
    #[test]
    fn a_route_missed_at_either_covered_width_is_named() {
        let visited: BTreeSet<String> = ["desktop 0", "phone 0", "tablet 1", "desktop 1"]
            .into_iter()
            .map(str::to_owned)
            .collect();
        assert_eq!(
            missing(&visited, &routes(&["/a", "/b", "/c"])),
            ["/b at 390 px", "/c at 1280 px", "/c at 390 px"]
        );
        assert_eq!(missing(&visited, &routes(&["/a"])), Vec::<String>::new());
    }

    // Kills a count that a visit starts over, since the page it opens gets no click either, one
    // that a click a page got adds to or leaves as it was, one that passes over a kind of click or
    // scroll, a shorter streak that takes the longest one's place, and a warning that names a lost
    // click as the cause, or nothing for a click that led to another page.
    #[test]
    fn clicks_no_page_gets_are_counted_across_pages() {
        let page = |document: u32, count: usize, pressed: Option<&str>| serde_json::json!({ "document": document, "count": count, "pressed": pressed });
        let input = |kind: &str| serde_json::json!({ (kind): { "fingerprint": { "tag": "a" }, "point": { "x": 1, "y": 2 } } });
        let inputs = ["Click", "ScrollDown", "DoubleClick", "ScrollUp"].map(input);
        let [click, scroll, ..] = &inputs;
        let visit = serde_json::json!({ "Custom": { "name": "visit", "arguments": [1] } });
        let warning = |count: usize, on: &str| {
            Some(format!(
                "{count} clicks and scrolls in a row reached no page, after a click on {on} at {{\"x\":1,\"y\":2}} of /a"
            ))
        };
        let mut lost = Lost::default();
        let send = |lost: &mut Lost, count: usize, received: &serde_json::Value| {
            for input in inputs.iter().cycle().take(count) {
                lost.add(input, received, "/b");
            }
        };
        lost.add(&serde_json::Value::Null, &page(1, 0, None), "/a");
        for count in 1..=LOST {
            lost.add(click, &page(1, count, Some("Cursor")), "/a");
        }
        assert_eq!(lost.warning(), None);

        send(&mut lost, LOST - 1, &page(1, LOST, Some("Cursor")));
        lost.add(scroll, &page(1, LOST + 1, Some("Cursor")), "/b");
        send(&mut lost, LOST - 1, &page(1, LOST + 1, Some("Cursor")));
        lost.add(&visit, &page(2, 0, None), "/b");
        assert_eq!(lost.warning(), None);

        send(&mut lost, 1, &page(2, 0, None));
        assert_eq!(lost.warning(), warning(LOST, "\"Cursor\""));

        lost.add(click, &page(3, 0, None), "/a");
        send(&mut lost, LOST - 1, &page(3, 0, None));
        assert_eq!(lost.warning(), warning(LOST, "\"Cursor\""));

        send(&mut lost, 2, &page(3, 0, None));
        assert_eq!(lost.warning(), warning(LOST + 1, "{\"tag\":\"a\"}"));
    }

    fn routes(paths: &[&str]) -> Vec<String> {
        paths.iter().map(|path| (*path).to_owned()).collect()
    }
}
