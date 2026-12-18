use std::{collections::BTreeSet, fs};

use anyhow::Context as _;
use camino::Utf8Path;
use futures_concurrency::future::Race as _;

use super::{
    RELAY_SECRET, Servers, build_bin, build_console, free_port, prepare_console, seed, spawn_api,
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
/// classic onboarding and help, the marketing pages, or a docs page no route names.
const EXPLORED: [&str; 11] = [
    "console/projects/*",
    "console/organizations*",
    "console/server/*",
    "console/github*",
    "console/users/*/settings*",
    "console/users/*/keys*",
    "console/users/*/tokens*",
    "console/users/*/apps*",
    "console/users/*/organizations*",
    "perf/*",
    "auth/*",
];
/// The layouts whose scans stand in for the end-to-end tests Bombadil replaced: every route is
/// scanned at each, or the run fails.
const COVERED: [(&str, u16); 2] = [("desktop", 1280), ("phone", 390)];
/// The seconds each reader gets before its part of the rest: a browser under load has
/// stalled a scan for 15 seconds.
const FLOOR: u64 = 30;
/// Bombadil's exit code for an error that is not a violation, such as a browser that dies.
const ERRORED: i32 = 1;
/// Bombadil's exit code for a property it found violated, which its argument parser also uses for a refused argument.
const VIOLATION: i32 = 2;

/// Bombadil exploring a console against an API on a fresh, seeded database.
#[derive(Debug)]
pub struct Bombadil {
    skip_console_build: bool,
    /// The whole run, shared among the readers by their routes.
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

        let api_bin = build_bin(&root, "bencher_api", "api")?;
        prepare_console(self.skip_console_build, &console_dir, build_console)?;

        let temp_dir = tempfile::tempdir()?;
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
        let api_url = format!("http://127.0.0.1:{}", free_port()?);
        let console_url = format!("http://127.0.0.1:{}", free_port()?);

        servers.api = Some(spawn_api(
            api_bin,
            dir,
            &api_url,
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
            &console_url,
            &[
                ("BENCHER_API_URL", &api_url),
                ("BENCHER_RELAY_SECRET", RELAY_SECRET),
            ],
            &servers.console_log,
        )?);
        wait_until_up(&format!("{console_url}/auth/login")).await?;
        fs::create_dir_all(console_dir.join(RESULTS))?;

        let routes: Vec<u64> = readers
            .iter()
            .map(|reader| reader.exploration.routes().len() as u64)
            .collect();
        let limits = limits(seconds(&self.time_limit)?, &routes);
        // One reader at a time, each in a browser of its own, so the run costs one browser.
        for (reader, limit) in readers.iter().zip(limits) {
            let limit = format!("{limit}s");
            self.explore_as(reader, &console_url, console_dir, &limit)
                .await?;
        }
        Ok(())
    }

    /// Explore as `reader` for `limit`, with its session as a cookie, or none when signed out,
    /// then check that it scanned every route at every covered layout.
    async fn explore_as(
        &self,
        reader: &seed::Explorer<'_>,
        console_url: &str,
        console_dir: &Utf8Path,
        limit: &str,
    ) -> anyhow::Result<()> {
        let seed::Explorer {
            name,
            session,
            exploration,
        } = reader;
        fs::write(
            console_dir.join(RUN),
            serde_json::to_string_pretty(exploration)?,
        )?;
        let start = format!("{console_url}{}", exploration.start());
        let trace = console_dir.join(RESULTS).join(name);
        println!("Running Bombadil as {name} against {console_url} for {limit}");
        // Not through `npx`, whose child would outlive it when a stop kills it.
        let bombadil = console_dir.join("node_modules/.bin/bombadil");
        let mut command = tokio::process::Command::new(&bombadil);
        command
            .args(["browser", "test", "--headless", "--no-sandbox"])
            .arg("--exit-on-violation")
            .args(["--time-limit", limit])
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
                EXPLORED
                    .iter()
                    .flat_map(|path| ["--allow-url".to_owned(), format!("{console_url}/{path}")]),
            )
            .args(
                exploration
                    .docs()
                    .flat_map(|path| ["--allow-url".to_owned(), format!("{console_url}{path}")]),
            )
            .arg(&start)
            .arg(SPECIFICATION)
            .current_dir(console_dir)
            .kill_on_drop(true);
        let mut first_try = true;
        loop {
            let status = command.status().await.context("Failed to run Bombadil")?;
            let missed = if status.success() {
                missing(&visited(&bombadil, &trace)?, &exploration.routes())
            } else {
                Vec::new()
            };
            match outcome(status.code(), first_try, missed) {
                Outcome::Covered => return Ok(()),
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
                    "Bombadil as {name} did not scan every route at every covered width; its trace is {trace}. Missed:\n{}",
                    missed.join("\n")
                ),
            }
        }
    }
}

/// What a run as one reader comes to.
#[derive(Debug, PartialEq, Eq)]
enum Outcome {
    /// No property violated, and every route scanned at every covered width.
    Covered,
    /// An error that is not a finding, such as a browser that dies, on the first try.
    Retry,
    /// A property violated, or an argument refused.
    Violation,
    /// An error on the retry, or an exit Bombadil does not give.
    Failed,
    /// No property violated, but these routes were not scanned at these widths.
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

/// Every `<layout> <route index>` the trace at `trace` counts as scanned on arrival.
fn visited(bombadil: &Utf8Path, trace: &Utf8Path) -> anyhow::Result<BTreeSet<String>> {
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
    let mut visited = BTreeSet::new();
    for line in String::from_utf8(output.stdout)?.lines() {
        let state: serde_json::Value = serde_json::from_str(line)?;
        let snapshots = state
            .pointer("/metadata/snapshots")
            .and_then(serde_json::Value::as_array);
        for snapshot in snapshots.into_iter().flatten() {
            if snapshot.get("name").and_then(serde_json::Value::as_str) == Some("visited")
                && let Some(seen) = snapshot.get("value").and_then(serde_json::Value::as_array)
            {
                visited.extend(
                    seen.iter()
                        .filter_map(serde_json::Value::as_str)
                        .map(str::to_owned),
                );
            }
        }
    }
    Ok(visited)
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
/// floor that a stalled browser may spend, and its part of the rest by its
/// routes, which the time to scan them all grows with.
fn limits(total: u64, routes: &[u64]) -> Vec<u64> {
    let rest = total.saturating_sub(FLOOR * routes.len() as u64);
    let all: u64 = routes.iter().sum();
    routes
        .iter()
        .map(|count| FLOOR + (rest * count).checked_div(all).unwrap_or_default())
        .collect()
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
    use std::collections::BTreeSet;

    use super::{FLOOR, Outcome, limits, missing, outcome, seconds};

    // Kills a limit read in the wrong unit, and one that takes a unit Bombadil refuses.
    #[test]
    fn a_time_limit_reads_as_bombadil_reads_it() {
        assert_eq!(seconds("90s").ok(), Some(90));
        assert_eq!(seconds("3m").ok(), Some(180));
        assert_eq!(seconds("3h").ok(), None);
        assert_eq!(seconds("m").ok(), None);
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

    // Kills a split that leaves a reader no floor, or that splits the rest other than by routes.
    #[test]
    fn each_reader_gets_the_floor_and_its_part_of_the_rest_by_routes() {
        assert_eq!(limits(FLOOR * 2 + 90, &[2, 1]), [FLOOR + 60, FLOOR + 30]);
        assert_eq!(limits(FLOOR, &[2, 1]), [FLOOR, FLOOR]);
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

    fn routes(paths: &[&str]) -> Vec<String> {
        paths.iter().map(|path| (*path).to_owned()).collect()
    }
}
