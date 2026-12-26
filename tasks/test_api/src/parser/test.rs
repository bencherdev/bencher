use std::path::PathBuf;

use bencher_json::{Url, UserKey};
use clap::{Parser, ValueEnum};

#[derive(Parser, Debug, Default)]
pub struct TaskSeedTest {
    /// Test API URL
    #[clap(long)]
    pub url: Option<Url>,
    /// Is Bencher Cloud
    #[clap(long)]
    pub is_bencher_cloud: bool,
    /// Running outside of a git repo
    #[clap(long)]
    pub no_git: bool,
    /// The API's log, where a server that sends no email writes each email, to sign the seed's
    /// users in by its code and to accept an invitation by its link.
    /// Dev's API is read from its Fly.io logs.
    #[clap(long)]
    pub api_log: Option<PathBuf>,
}

#[derive(Parser, Debug, Default)]
pub struct TaskExamples {
    /// Test API URL
    #[clap(long)]
    pub url: Option<Url>,
    /// A user API key of the seed's user
    #[clap(long)]
    pub key: Option<UserKey>,
    /// Example to run (default: all)
    pub example: Option<TaskExample>,
}

/// Template kind
#[derive(ValueEnum, Debug, Clone, Copy)]
#[clap(rename_all = "snake_case")]
#[expect(
    clippy::enum_variant_names,
    reason = "Rust prefix groups language-specific examples"
)]
pub enum TaskExample {
    /// Rust libtest bench
    RustBench,
    /// Rust Criterion
    RustCriterion,
    /// Rust Iai
    RustIai,
    /// Rust Iai Callgrind
    RustIaiCallgrind,
    /// Rust Custom Benchmark Harness
    RustCustom,
}

#[derive(Parser, Debug)]
pub struct TaskSmokeTest {
    /// Test environment
    pub environment: Option<TaskTestEnvironment>,
    /// Run only the tests that push an image with Docker, and the setup they need (`ci` only).
    /// These are the tests that Docker's image store can change.
    #[cfg(feature = "plus")]
    #[clap(long)]
    pub docker_push: bool,
    /// Run the programs that an earlier `ci` run left in the target dir, and build none
    /// (`dev` only).
    #[cfg(feature = "plus")]
    #[clap(long)]
    pub skip_build: bool,
}

/// Template kind
#[derive(ValueEnum, Debug, Clone, Copy, Default)]
#[clap(rename_all = "snake_case")]
#[expect(
    clippy::doc_markdown,
    reason = "doc comments contain URLs used as variant descriptions"
)]
pub enum TaskTestEnvironment {
    #[default]
    /// http://localhost:6610
    Ci,
    /// http://localhost:6610
    Localhost,
    /// https://dev.api.bencher.dev
    Dev,
    /// https://test.api.bencher.dev
    Test,
    /// https://api.bencher.dev
    Prod,
}
