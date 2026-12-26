#[cfg(feature = "plus")]
use std::thread::ScopedJoinHandle;
use std::{env, process::Command};

use bencher_json::{DEV_BENCHER_API_URL, DEV_BENCHER_REGISTRY_URL, LOCALHOST_BENCHER_API_URL, Url};
use clap::Parser as _;

use crate::parser::{TaskSub, TaskTask};

#[cfg(feature = "plus")]
mod plus;
mod session;
mod test;

#[cfg(feature = "plus")]
use plus::{oci::Oci, runner::RunnerTest};
use test::{
    examples::Examples,
    seed_test::{CLI_DIR, SeedTest},
    smoke_test::SmokeTest,
};

#[derive(Debug)]
pub struct Task {
    sub: Sub,
}

#[derive(Debug)]
pub enum Sub {
    SeedTest(SeedTest),
    Examples(Examples),
    SmokeTest(SmokeTest),
    #[cfg(feature = "plus")]
    Oci(Oci),
    #[cfg(feature = "plus")]
    Runner(Box<RunnerTest>),
}

impl TryFrom<TaskTask> for Task {
    type Error = anyhow::Error;

    fn try_from(task: TaskTask) -> Result<Self, Self::Error> {
        Ok(Self {
            sub: task.sub.try_into()?,
        })
    }
}

impl TryFrom<TaskSub> for Sub {
    type Error = anyhow::Error;

    fn try_from(sub: TaskSub) -> Result<Self, Self::Error> {
        Ok(match sub {
            TaskSub::Seed(seed_test) => Self::SeedTest(seed_test.try_into()?),
            TaskSub::Examples(examples) => Self::Examples(examples.try_into()?),
            TaskSub::Smoke(smoke_test) => Self::SmokeTest(smoke_test.try_into()?),
            #[cfg(feature = "plus")]
            TaskSub::Oci(oci) => Self::Oci(oci.try_into()?),
            #[cfg(feature = "plus")]
            TaskSub::Runner(runner) => Self::Runner(Box::new(runner.try_into()?)),
        })
    }
}

impl Task {
    pub fn new() -> anyhow::Result<Self> {
        TaskTask::parse().try_into()
    }

    pub fn exec(&self) -> anyhow::Result<()> {
        self.sub.exec()
    }
}

impl Sub {
    pub fn exec(&self) -> anyhow::Result<()> {
        match self {
            Self::SeedTest(seed_test) => seed_test.exec().map(|_readers| ()),
            Self::Examples(examples) => examples.exec(),
            Self::SmokeTest(smoke_test) => smoke_test.exec(),
            #[cfg(feature = "plus")]
            Self::Oci(oci) => oci.exec(),
            #[cfg(feature = "plus")]
            Self::Runner(runner) => runner.exec(),
        }
    }
}

fn is_dev(url: Option<&Url>) -> bool {
    url.is_some_and(|u| {
        url::Url::try_from(u.clone()).is_ok_and(|parsed| {
            parsed == *DEV_BENCHER_API_URL || parsed == *DEV_BENCHER_REGISTRY_URL
        })
    })
}

/// Build the CLI that the tests run, unless `CARGO_BIN_EXE_bencher` names it, as
/// `Command::cargo_bin` reads it.
fn build_cli() -> anyhow::Result<()> {
    if let Some(cli) = env::var_os("CARGO_BIN_EXE_bencher") {
        println!("Running bencher CLI at {}", cli.display());
        return Ok(());
    }
    println!("Building bencher CLI...");
    cargo(Command::new("cargo").arg("build").current_dir(CLI_DIR))
}

/// Run a Cargo build.
fn cargo(build: &mut Command) -> anyhow::Result<()> {
    let status = build.status()?;
    anyhow::ensure!(status.success(), "{build:?} failed: {status}");
    Ok(())
}

/// What a thread of a scope returned, or its panic.
#[cfg(feature = "plus")]
fn join<T>(thread: ScopedJoinHandle<'_, T>) -> T {
    thread
        .join()
        .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
}

fn unwrap_url(url: Option<Url>) -> Url {
    url.unwrap_or_else(|| LOCALHOST_BENCHER_API_URL.clone().into())
}

#[cfg(test)]
mod tests {
    use bencher_json::{LOCALHOST_BENCHER_API_URL, Url};

    use super::is_dev;

    fn parse_url(url: &str) -> Url {
        url.parse().unwrap()
    }

    #[test]
    fn is_dev_normalizes_url() {
        assert!(is_dev(Some(&parse_url("https://dev.api.bencher.dev"))));
        assert!(is_dev(Some(&parse_url("https://dev.api.bencher.dev/"))));
        assert!(is_dev(Some(&parse_url("https://DEV.api.bencher.dev"))));
        assert!(is_dev(Some(&parse_url("https://dev.registry.bencher.dev"))));
    }

    #[test]
    fn is_dev_rejects_non_dev() {
        let localhost: Url = LOCALHOST_BENCHER_API_URL.clone().into();
        assert!(!is_dev(Some(&localhost)));
        assert!(!is_dev(None));
    }
}
