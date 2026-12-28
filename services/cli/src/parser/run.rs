#[cfg(feature = "plus")]
use bencher_json::SpecResourceId;
use bencher_json::{
    BenchmarkPrefix, BranchNameId, DateTime, GitHash, MeasureNameId, ParameterSetInput,
    ProjectResourceId, Secret, TestbedNameId,
    project::{branch::START_POINT_MAX_VERSIONS, report::Iteration},
};
#[cfg(feature = "plus")]
use bencher_parser::check_env;
use camino::Utf8PathBuf;
#[cfg(feature = "plus")]
use clap::ArgAction;
use clap::{ArgGroup, Args, Parser, ValueEnum};

use crate::parser::CliBackend;

use super::project::report::{
    CliReportAdapter, CliReportAverage, CliReportFold, CliReportThresholds,
};

/// The help heading of the arguments that shape what a run reports.
const CONFIGURATION: &str = "Benchmark Configuration";

// `--key` requires `--project` only for project-scoped keys (`bencher_run_*`)
// without an `--image` named after the project to derive the project from.
// User-scoped keys (`bencher_user_*`) authenticate as the owning user and can
// auto-create a project on the fly just like a JWT. Because clap groups can't
// inspect the parsed value, this constraint is enforced at runtime in the
// `bencher run` handler instead of as a `clap` ArgGroup.
#[derive(Parser, Debug)]
#[cfg_attr(
    feature = "plus",
    expect(
        clippy::struct_excessive_bools,
        reason = "each bool is an independent user flag"
    )
)]
pub struct CliRun {
    #[clap(flatten)]
    pub project: CliRunProject,

    #[clap(flatten)]
    pub branch: CliRunBranch,

    /// Testbed name, slug, or UUID.
    /// If a name or slug is provided, the testbed will be created if it does not exist.
    #[clap(long, env = "BENCHER_TESTBED", help_heading = CONFIGURATION)]
    pub testbed: Option<TestbedNameId>,

    /// Reset the testbed spec, removing its hardware specification.
    #[cfg(feature = "plus")]
    #[clap(long, conflicts_with = "image", requires = "testbed", help_heading = CONFIGURATION)]
    pub spec_reset: bool,

    /// Benchmark harness adapter
    ///
    /// Results are read at the project's BMF version. `json_v0` and `json_v1` read JSON at their own BMF version on any project.
    #[clap(value_enum, long, env = "BENCHER_ADAPTER", default_value = "magic", help_heading = CONFIGURATION)]
    pub adapter: CliReportAdapter,

    /// Benchmark harness suggested central tendency (ie average)
    ///
    /// Ignored with a warning at BMF version 1, where every average is its own metric.
    #[clap(value_enum, long, help_heading = CONFIGURATION)]
    pub average: Option<CliReportAverage>,

    /// Number of run iterations
    #[clap(long, value_name = "COUNT", default_value = "1", help_heading = CONFIGURATION)]
    pub iter: Iteration,

    /// Fold multiple results into a single result using an aggregate function
    ///
    /// BMF version 0 only; ignored at version 1 with a warning.
    #[clap(value_enum, long, requires = "iter", value_name = "AGGREGATE_FUNCTION", help_heading = CONFIGURATION)]
    pub fold: Option<CliReportFold>,

    /// Measure name, slug, or UUID to keep from the results, repeatable.
    /// Every other measure is dropped before it is stored. If not set, every measure is kept.
    #[clap(long, help_heading = CONFIGURATION)]
    pub measure: Vec<MeasureNameId>,

    /// Put in front of every benchmark name, with no delimiter, so `--benchmark-prefix "api "` names `GET /users` as `api GET /users`.
    /// Read at BMF version 1 only.
    #[clap(long, env = "BENCHER_BENCHMARK_PREFIX", value_name = "PREFIX", help_heading = CONFIGURATION)]
    pub benchmark_prefix: Option<BenchmarkPrefix>,

    /// Add parameters to every benchmark variant as a JSON object (BMF version 1).
    /// For example, `--parameters '{"governor":"powersave","boost":true}'`.
    /// Use distinct keys from the benchmark's own parameters, up to 16 keys in total.
    #[clap(long, value_name = "JSON", help_heading = CONFIGURATION)]
    pub parameters: Option<ParameterSetInput>,

    /// Backdate the report (seconds since epoch)
    /// NOTE: This will NOT affect the ordering of past reports
    #[clap(long, value_name = "SECONDS", help_heading = CONFIGURATION)]
    pub backdate: Option<DateTime>,

    /// Allow benchmark test failure
    #[clap(long, help_heading = CONFIGURATION)]
    pub allow_failure: bool,

    #[clap(flatten)]
    pub thresholds: CliReportThresholds,

    /// Error on alert
    #[clap(long, alias = "err", help_heading = "Thresholds")]
    pub error_on_alert: bool,

    #[clap(flatten)]
    pub cmd: CliRunCommand,

    /// Output file to store with the report, repeatable, only for a claimed project. Its extension names its kind.
    /// Each iteration stores its own copy of the file.
    #[cfg(feature = "plus")]
    #[clap(long, value_name = "PATH", help_heading = "Command Execution")]
    pub artifact: Vec<Utf8PathBuf>,

    #[clap(flatten)]
    pub output: CliRunOutput,

    /// Do a dry run (no data is saved)
    #[clap(long, help_heading = "Output")]
    pub dry_run: bool,

    /// CI integrations
    #[clap(flatten)]
    pub ci: CliRunCi,

    #[cfg(feature = "plus")]
    #[clap(flatten)]
    pub job: CliRunJob,

    #[clap(flatten)]
    pub backend: CliBackend,
}

#[derive(Args, Debug)]
#[command(next_help_heading = "Project")]
pub struct CliRunProject {
    /// Project slug or UUID
    #[clap(long, env = "BENCHER_PROJECT")]
    pub project: Option<ProjectResourceId>,
    /// Allow on-the-fly project creation in CI environments.
    /// Required if the `CI` environment variable is set to `true`.
    #[clap(long)]
    pub ci_on_the_fly: bool,
}

#[derive(Args, Debug)]
#[command(next_help_heading = "Branch")]
pub struct CliRunBranch {
    /// Branch name, slug, or UUID.
    /// If a name or slug is provided, the branch will be created if it does not exist.
    #[clap(long, env = "BENCHER_BRANCH", alias = "if-branch")]
    pub branch: Option<BranchNameId>,

    /// `git` commit hash (default HEAD)
    #[clap(long)]
    pub hash: Option<GitHash>,

    /// Use the specified branch name, slug, or UUID as the start point for `branch`.
    /// If `branch` already exists and the start point is different, a new branch will be created.
    #[clap(long, alias = "else-if-branch", alias = "branch-start-point")]
    pub start_point: Option<String>,

    /// Use the specified full `git` hash as the start point for `branch` (requires: `--start-point`).
    /// If `branch` already exists and the start point hash is different, a new branch will be created.
    #[clap(long, alias = "branch-start-point-hash", requires = "start_point")]
    pub start_point_hash: Option<GitHash>,

    /// The maximum number of historical branch versions to include (requires: `--start-point`).
    /// Versions beyond this number will be omitted.
    #[clap(long, requires = "start_point", default_value_t = START_POINT_MAX_VERSIONS)]
    pub start_point_max_versions: u32,

    /// Clone thresholds from the start point branch (requires: `--start-point`).
    #[clap(long, requires = "start_point")]
    pub start_point_clone_thresholds: bool,

    /// Reset the branch head to an empty state.
    /// If `--start-point` is specified, the new branch head will begin at that start point.
    /// Otherwise, the branch head will be reset to an empty state.
    #[clap(long, alias = "branch-reset")]
    pub start_point_reset: bool,

    /// An idempotency key for `--start-point-reset`, which is ignored without it.
    /// Resets of `branch` with the same key share one branch head.
    /// On GitHub Actions, the default key is the workflow run attempt.
    #[clap(long, env = "BENCHER_START_POINT_IDEMPOTENCY_KEY", value_name = "KEY")]
    pub start_point_idempotency_key: Option<String>,

    /// Deprecated: Do not use. This will soon be removed.
    #[clap(
        long,
        hide = true,
        alias = "else-branch",
        alias = "endif-branch",
        alias = "no-hash",
        alias = "ci-public-links"
    )]
    pub deprecated: bool,
}

#[derive(Args, Debug)]
#[command(next_help_heading = "Command Execution")]
pub struct CliRunCommand {
    /// Track the build time of the benchmark command
    #[clap(long, conflicts_with = "file")]
    pub build_time: bool,

    /// Benchmark command output file path
    #[clap(long, conflicts_with = "file_size")]
    pub file: Option<Vec<Utf8PathBuf>>,

    /// Track the size of a file at the given file path
    #[clap(long, conflicts_with = "file")]
    pub file_size: Option<Vec<Utf8PathBuf>>,

    #[clap(flatten)]
    pub sh_c: CliRunShell,

    /// Run as an executable not a shell command (default if args > 1)
    #[clap(long)]
    #[clap(
        requires = "command",
        conflicts_with = "shell",
        conflicts_with = "flag"
    )]
    pub exec: bool,

    /// Benchmark command
    #[clap(
        env = "BENCHER_CMD",
        trailing_var_arg = true,
        allow_hyphen_values = true
    )]
    pub command: Option<Vec<String>>,
}

impl CliRunCommand {
    pub fn has_local_input(&self) -> bool {
        self.command.is_some() || self.file.is_some() || self.file_size.is_some()
    }
}

#[derive(Args, Debug)]
pub struct CliRunShell {
    /// Shell command path
    #[clap(long)]
    pub shell: Option<String>,

    /// Shell command flag
    #[clap(long)]
    pub flag: Option<String>,
}

#[derive(Args, Debug)]
#[command(next_help_heading = "Output")]
pub struct CliRunOutput {
    /// Format for the final Report
    #[clap(long, default_value = "human")]
    pub format: CliRunFormat,
    /// Quiet mode, only output the final Report to standard out
    #[clap(short, long)]
    pub quiet: bool,
}

/// Supported Report Formats
#[derive(ValueEnum, Debug, Clone)]
#[clap(rename_all = "snake_case")]
pub enum CliRunFormat {
    /// Human
    Human,
    /// JSON
    Json,
    /// HTML
    Html,
}

#[derive(Args, Debug)]
#[clap(group(
    ArgGroup::new("ci_cd")
        .multiple(false)
        .args(&["github_actions"]),
))]
#[command(next_help_heading = "CI Integration")]
pub struct CliRunCi {
    /// GitHub API authentication token for GitHub Actions to create a GitHub Check and comment on PRs (ie `--github-actions ${{ secrets.GITHUB_TOKEN }}`).
    /// A detached run (`--detach`) needs it too: Bencher then posts the Check and the comment with its own GitHub App when the job finishes.
    #[clap(long, value_parser = parse_token)]
    pub github_actions: Option<Secret>,
    /// Only post results to CI if a Threshold exists for the Branch, Testbed, and Measure (requires: `--github-actions`)
    #[clap(long, requires = "ci_cd")]
    pub ci_only_thresholds: bool,
    /// Only start posting results to CI if an Alert is generated (requires: `--github-actions`)
    #[clap(long, requires = "ci_cd")]
    pub ci_only_on_alert: bool,
    /// Custom ID for posting results to CI, used in place of the Project name in the GitHub Check name (ie `Bencher Report (<ID>)`) (requires: `--github-actions`)
    #[clap(long, requires = "ci_cd")]
    pub ci_id: Option<String>,
    /// Issue number for posting results to CI (requires: `--github-actions`)
    #[clap(long, requires = "ci_cd")]
    pub ci_number: Option<u64>,
    /// CAUTION: Override safety checks and accept that you are vulnerable to pwn requests (requires: `--github-actions`)
    #[clap(long, requires = "ci_cd", hide = true)]
    pub ci_i_am_vulnerable_to_pwn_requests: bool,
    /// Removed: refused, so that a workflow that still passes it never runs its token as the
    /// benchmark command.
    #[clap(long, value_name = "TOKEN", hide = true)]
    pub ci_callback_token: Option<Secret>,
}

/// Remote runner options: submit a job with `--image` or attach to one with `--job` (Bencher Plus).
#[cfg(feature = "plus")]
#[derive(Args, Debug)]
#[clap(group(
    ArgGroup::new("remote_job")
        .multiple(false)
        .args(["image", "job"]),
))]
#[command(next_help_heading = "Bare Metal")]
pub struct CliRunJob {
    /// OCI image reference for remote runner execution (e.g. "my-project:v1", "registry.bencher.dev/my-project/client:v1")
    #[clap(long)]
    pub image: Option<bencher_json::ImageReference>,

    /// Attach to a submitted remote job: wait for it, then post its results (requires: --project).
    /// It refuses the report options, including from `BENCHER_BRANCH`, `BENCHER_TESTBED`, `BENCHER_ADAPTER`, `BENCHER_BENCHMARK_PREFIX`, and `BENCHER_CMD`.
    #[clap(
        long,
        value_name = "UUID",
        requires = "project",
        conflicts_with_all = [
            "ci_on_the_fly",
            "branch",
            "hash",
            "start_point",
            "start_point_hash",
            "start_point_max_versions",
            "start_point_clone_thresholds",
            "start_point_reset",
            "testbed",
            "spec_reset",
            "adapter",
            "average",
            "iter",
            "fold",
            "measure",
            "benchmark_prefix",
            "parameters",
            "backdate",
            "allow_failure",
            "threshold_measure",
            "threshold_metric",
            "threshold_parameters",
            "threshold_test",
            "threshold_min_sample_size",
            "threshold_max_sample_size",
            "threshold_window",
            "threshold_lower_boundary",
            "threshold_upper_boundary",
            "threshold_significance",
            "threshold_confirmations",
            "thresholds_reset",
            "build_time",
            "file",
            "file_size",
            "shell",
            "flag",
            "exec",
            "command",
            "dry_run",
            "spec",
            "entrypoint",
            "env",
            "profile",
            "detach",
            "callback_url",
            "callback_header",
            "callback_body",
        ]
    )]
    pub job: Option<bencher_json::JobUuid>,

    /// Hardware spec slug or UUID (requires: --image)
    #[clap(long, requires = "image")]
    pub spec: Option<SpecResourceId>,

    /// Container entrypoint override (requires: --image)
    // Single string to match `docker run --entrypoint` semantics.
    // Watch https://github.com/docker/cli/issues/4870 for multi-arg support.
    #[clap(long, requires = "image")]
    pub entrypoint: Option<String>,

    /// Environment variable in KEY=VALUE format (requires: --image)
    #[clap(long, requires = "image", value_parser = check_env)]
    pub env: Option<Vec<String>>,

    /// Count what the job executes, such as instructions and cycles, and run it once more to take its profile (requires: --image).
    /// The counts can slow a job that starts many short processes by a few percent, so set this for every run of a series or for none.
    /// The command and the image's repository become part of the results, so pass a secret with `--env`, never in the command.
    #[clap(long, requires = "image")]
    pub profile: bool,

    /// Maximum job execution time in seconds, or with `--job` the maximum seconds to wait (requires: --image or --job)
    #[clap(long, requires = "remote_job")]
    pub job_timeout: Option<bencher_json::Timeout>,

    /// Poll interval in seconds when waiting for remote job completion (requires: --image or --job)
    // TODO remove in due time
    #[clap(long, alias = "poll-interval", requires = "remote_job")]
    pub job_poll_interval: Option<bencher_json::PollTimeout>,

    /// Detach after submitting the remote job, without waiting for completion (requires: --image; conflicts with: --error-on-alert).
    /// To get its results on the pull request, also set `--github-actions`: without it, a detached run posts nothing to GitHub.
    #[clap(
        long,
        requires = "image",
        conflicts_with_all = ["job_poll_interval", "error_on_alert"]
    )]
    pub detach: bool,

    /// Callback `https` URL that Bencher sends one request to when the detached job finishes (requires: --image and --detach; conflicts with: --github-actions)
    #[clap(
        long,
        value_name = "URL",
        requires = "image",
        requires = "detach",
        conflicts_with = "github_actions"
    )]
    pub callback_url: Option<Secret>,

    /// Callback header in `NAME: VALUE` format, repeatable (requires: --callback-url)
    #[clap(long, value_name = "NAME: VALUE", action = ArgAction::Append, requires = "callback_url")]
    pub callback_header: Option<Vec<Secret>>,

    /// Callback JSON body template, defaults to the report (`"{{ report }}"`) (requires: --callback-url)
    #[clap(long, value_name = "JSON", requires = "callback_url", value_parser = parse_callback_body)]
    pub callback_body: Option<serde_json::Value>,
}

#[cfg(feature = "plus")]
fn parse_callback_body(body: &str) -> Result<serde_json::Value, String> {
    serde_json::from_str(body).map_err(|err| format!("not valid JSON: {err}"))
}

/// A credential flag's value; an unset secret expands to an empty argument.
fn parse_token(token: &str) -> Result<Secret, &'static str> {
    const EMPTY: &str =
        "the token is empty, so it could never authenticate: check that the secret it reads is set";
    if token.trim_ascii().is_empty() {
        return Err(EMPTY);
    }
    token.parse().or(Err(EMPTY))
}

/// The name and value around a `--callback-header`'s first colon, trimmed; `None` without a colon or a name.
/// The flag is split after parsing because clap quotes a value it refuses.
#[cfg(feature = "plus")]
pub fn split_callback_header(header: &str) -> Option<(String, String)> {
    let (name, value) = header.split_once(':')?;
    let name = name.trim_ascii();
    (!name.is_empty()).then(|| (name.to_owned(), value.trim_ascii().to_owned()))
}

#[cfg(all(test, feature = "plus"))]
mod tests {
    use clap::{
        CommandFactory as _, Parser as _,
        error::{ContextKind, ContextValue, ErrorKind},
    };

    use super::{CliRun, split_callback_header};

    const JOB: &str = "8d2b6c4e-5f3a-4b1c-9e7d-0a1b2c3d4e5f";
    const CALLBACK_URL: &str = "https://receiver.example/hooks";
    const HASH: &str = "0123456789abcdef0123456789abcdef01234567";
    const PROJECT_KEY: &str = "bencher_run_aB3xY9mN2pQ7rS4tU8vW1zK5jL0fGh";
    const JWT: &str = "eyJ0eXAiOiJKV1QiLCJhbGciOiJIUzI1NiJ9.eyJhdWQiOiJhdXRoIiwiZXhwIjoxNjY5Mjk5NjExLCJpYXQiOjE2NjkyOTc4MTEsImlzcyI6ImJlbmNoZXIuZGV2Iiwic3ViIjoiYUBhLmNvIiwib3JnIjpudWxsfQ.jJmb_nCVJYLD5InaIxsQfS7x87fUsnCYpQK9SrWrKTc";

    // Every `bencher run` argument that shapes a new report, or runs or submits a benchmark,
    // with a value that parses on its own.
    const CONFLICTING: &[(&str, &[&str])] = &[
        ("ci_on_the_fly", &["--ci-on-the-fly"]),
        ("branch", &["--branch", "main"]),
        ("hash", &["--hash", HASH]),
        ("start_point", &["--start-point", "main"]),
        ("start_point_hash", &["--start-point-hash", HASH]),
        (
            "start_point_max_versions",
            &["--start-point-max-versions", "8"],
        ),
        (
            "start_point_clone_thresholds",
            &["--start-point-clone-thresholds"],
        ),
        ("start_point_reset", &["--start-point-reset"]),
        ("testbed", &["--testbed", "base"]),
        ("spec_reset", &["--spec-reset"]),
        ("adapter", &["--adapter", "json"]),
        ("average", &["--average", "median"]),
        ("iter", &["--iter", "3"]),
        ("fold", &["--fold", "min"]),
        ("measure", &["--measure", "latency"]),
        ("benchmark_prefix", &["--benchmark-prefix", "api "]),
        ("parameters", &["--parameters", r#"{"boost":true}"#]),
        ("backdate", &["--backdate", "1700000000"]),
        ("allow_failure", &["--allow-failure"]),
        ("threshold_measure", &["--threshold-measure", "latency"]),
        ("threshold_metric", &["--threshold-metric", "p99"]),
        (
            "threshold_parameters",
            &["--threshold-parameters", r#"{"size": 1}"#],
        ),
        ("threshold_test", &["--threshold-test", "t_test"]),
        (
            "threshold_min_sample_size",
            &["--threshold-min-sample-size", "2"],
        ),
        (
            "threshold_max_sample_size",
            &["--threshold-max-sample-size", "64"],
        ),
        ("threshold_window", &["--threshold-window", "60"]),
        (
            "threshold_lower_boundary",
            &["--threshold-lower-boundary", "0.95"],
        ),
        (
            "threshold_upper_boundary",
            &["--threshold-upper-boundary", "0.99"],
        ),
        (
            "threshold_significance",
            &["--threshold-significance", "0.001"],
        ),
        (
            "threshold_confirmations",
            &["--threshold-confirmations", "5"],
        ),
        ("thresholds_reset", &["--thresholds-reset"]),
        ("build_time", &["--build-time"]),
        ("file", &["--file", "results.json"]),
        ("file_size", &["--file-size", "binary"]),
        ("shell", &["--shell", "sh"]),
        ("flag", &["--flag", "-c"]),
        ("exec", &["--exec"]),
        ("command", &["bencher", "mock"]),
        ("dry_run", &["--dry-run"]),
        ("image", &["--image", "alpine:3.18"]),
        ("spec", &["--spec", "test-spec"]),
        ("entrypoint", &["--entrypoint", "sh"]),
        ("env", &["--env", "KEY=VALUE"]),
        ("profile", &["--profile"]),
        ("detach", &["--detach"]),
        ("callback_url", &["--callback-url", CALLBACK_URL]),
        ("callback_header", &["--callback-header", "X-Token: token"]),
        ("callback_body", &["--callback-body", "{}"]),
    ];

    // Every `bencher run` argument that works beside `--job`.
    const ACCEPTED: &[(&str, &[&str])] = &[
        ("project", &[]),
        ("job", &[]),
        ("error_on_alert", &["--error-on-alert"]),
        ("format", &["--format", "json"]),
        ("quiet", &["--quiet"]),
        ("github_actions", &["--github-actions", "token"]),
        (
            "ci_only_thresholds",
            &["--github-actions", "token", "--ci-only-thresholds"],
        ),
        (
            "ci_only_on_alert",
            &["--github-actions", "token", "--ci-only-on-alert"],
        ),
        // A hidden flag with no effect, which `--ci-public-links` is an alias of.
        ("deprecated", &["--ci-public-links"]),
        // Refused after parsing.
        ("ci_callback_token", &["--ci-callback-token", "token"]),
        // Refused after parsing, with the reason: an attached job keeps the artifacts it was
        // submitted with.
        ("artifact", &["--artifact", "a.bin"]),
        ("ci_id", &["--github-actions", "token", "--ci-id", "suite"]),
        (
            "ci_number",
            &["--github-actions", "token", "--ci-number", "7"],
        ),
        (
            "ci_i_am_vulnerable_to_pwn_requests",
            &[
                "--github-actions",
                "token",
                "--ci-i-am-vulnerable-to-pwn-requests",
            ],
        ),
        // A key without a reset has no effect, so a CI-wide `BENCHER_START_POINT_IDEMPOTENCY_KEY` never refuses an attach.
        (
            "start_point_idempotency_key",
            &["--start-point-idempotency-key", "key"],
        ),
        ("job_timeout", &["--job-timeout", "7"]),
        ("job_poll_interval", &["--job-poll-interval", "3"]),
        ("host", &["--host", "http://localhost:61016"]),
        ("token", &["--token", JWT]),
        ("key", &["--key", PROJECT_KEY]),
        ("insecure_host", &["--insecure-host"]),
        ("native_tls", &["--native-tls"]),
        ("timeout", &["--timeout", "30"]),
        ("attempts", &["--attempts", "3"]),
        ("retry_after", &["--retry-after", "2"]),
        ("max_retry_after", &["--max-retry-after", "4"]),
        ("strict", &["--strict"]),
    ];

    fn parse(args: &[&str]) -> Result<CliRun, clap::Error> {
        CliRun::try_parse_from(args)
    }

    fn parse_job(args: &[&str]) -> Result<CliRun, clap::Error> {
        let args = ["run", "--project", "my-project", "--job", JOB]
            .into_iter()
            .chain(args.iter().copied())
            .collect::<Vec<_>>();
        parse(&args)
    }

    #[test]
    fn job_classifies_every_argument() {
        let ids = CliRun::command()
            .get_arguments()
            .map(|arg| arg.get_id().as_str().to_owned())
            .collect::<Vec<_>>();
        for id in &ids {
            let conflicting = CONFLICTING.iter().any(|(c, _)| c == id);
            let accepted = ACCEPTED.iter().any(|(a, _)| a == id);
            assert!(
                conflicting ^ accepted,
                "`{id}` must be either accepted or conflicting beside `--job`"
            );
        }
        for (id, _) in CONFLICTING.iter().chain(ACCEPTED) {
            assert!(ids.iter().any(|arg| arg == id), "`{id}` is not an argument");
        }
    }

    #[test]
    fn job_conflicts() {
        for (id, args) in CONFLICTING {
            let err = parse_job(args).expect_err(id);
            assert_eq!(err.kind(), ErrorKind::ArgumentConflict, "{id}: {err}");
        }
    }

    #[test]
    fn job_accepts() {
        for (id, args) in ACCEPTED {
            let run = parse_job(args).unwrap_or_else(|err| panic!("{id}: {err}"));
            assert_eq!(
                run.job.job.map(|job| job.to_string()).as_deref(),
                Some(JOB),
                "{id}"
            );
            assert!(run.cmd.command.is_none(), "{id}");
        }
    }

    // Assumes `BENCHER_PROJECT` is unset.
    #[test]
    fn job_requires_project() {
        let err = parse(&["run", "--job", JOB]).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::MissingRequiredArgument, "{err}");
    }

    #[test]
    fn job_ignores_defaults() {
        let run = parse_job(&[]).unwrap();
        assert!(matches!(run.adapter, super::CliReportAdapter::Magic));
        assert_eq!(run.iter.as_usize(), 1);
        for explicit in [["--adapter", "magic"], ["--iter", "1"]] {
            let err = parse_job(&explicit).unwrap_err();
            assert_eq!(err.kind(), ErrorKind::ArgumentConflict, "{err}");
        }
    }

    #[test]
    fn job_wait_options_require_image_or_job() {
        for args in [["--job-timeout", "7"], ["--job-poll-interval", "3"]] {
            let args = ["run", "--project", "my-project"]
                .into_iter()
                .chain(args)
                .chain(["bencher", "mock"])
                .collect::<Vec<_>>();
            let err = parse(&args).unwrap_err();
            assert_eq!(err.kind(), ErrorKind::MissingRequiredArgument, "{err}");
        }
    }

    // Kills a flag that a local run takes and ignores.
    #[test]
    fn profile_requires_image() {
        let run = |args: &[&str]| {
            let args = ["run", "--project", "my-project", "--profile"]
                .into_iter()
                .chain(args.iter().copied())
                .collect::<Vec<_>>();
            parse(&args)
        };
        assert_missing(&run(&["bencher", "mock"]).unwrap_err(), &["--image"]);
        assert!(run(&["--image", "alpine:3.18"]).unwrap().job.profile);
    }

    fn parse_callback(args: &[&str]) -> Result<CliRun, clap::Error> {
        let args = ["run", "--project", "my-project"]
            .into_iter()
            .chain(args.iter().copied())
            .collect::<Vec<_>>();
        parse(&args)
    }

    fn assert_missing(err: &clap::Error, missing: &[&str]) {
        assert_eq!(err.kind(), ErrorKind::MissingRequiredArgument, "{err}");
        // The usage line names every required argument, so read the list of missing ones.
        let not_provided =
            if let Some(ContextValue::Strings(args)) = err.get(ContextKind::InvalidArg) {
                args.join(" ")
            } else {
                String::new()
            };
        for missing in missing {
            assert!(
                not_provided.contains(missing),
                "{missing} not in {not_provided:?}: {err}"
            );
        }
    }

    #[test]
    fn callback_url_requires_image_and_detach() {
        assert_missing(
            &parse_callback(&["--image", "alpine:3.18", "--callback-url", CALLBACK_URL])
                .unwrap_err(),
            &["--detach"],
        );
        assert_missing(
            &parse_callback(&["--callback-url", CALLBACK_URL, "bencher", "mock"]).unwrap_err(),
            &["--image", "--detach"],
        );
    }

    #[test]
    fn callback_header_and_body_require_callback_url() {
        for args in [
            ["--callback-header", "X-Token: token"],
            ["--callback-body", "{}"],
        ] {
            let args = ["--image", "alpine:3.18", "--detach"]
                .into_iter()
                .chain(args)
                .collect::<Vec<_>>();
            assert_missing(&parse_callback(&args).unwrap_err(), &["--callback-url"]);
        }
    }

    #[test]
    fn callback_body_is_json() {
        let callback_body = |body| {
            parse_callback(&[
                "--image",
                "alpine:3.18",
                "--detach",
                "--callback-url",
                CALLBACK_URL,
                "--callback-body",
                body,
            ])
            .map(|run| run.job.callback_body)
        };
        assert_eq!(
            callback_body(r#" {"job": "{{ job.uuid }}", "n": [1, null]} "#).unwrap(),
            Some(serde_json::json!({ "job": "{{ job.uuid }}", "n": [1, null] }))
        );
        for (body, at) in [
            ("{{ job.uuid }}", "at line 1 column 2"),
            ("{\n\"job\": 1,\n}", "at line 3 column 1"),
        ] {
            let err = callback_body(body).unwrap_err();
            assert_eq!(err.kind(), ErrorKind::ValueValidation, "{err}");
            let err = err.to_string();
            assert!(err.contains("not valid JSON: "), "{err}");
            assert!(err.contains(at), "{body}: {err}");
        }
    }

    #[test]
    fn callback_header_splits_at_the_first_colon_and_trims() {
        for (header, name, value) in [
            ("Authorization: Bearer a:b", "Authorization", "Bearer a:b"),
            ("  X-Key :  value  ", "X-Key", "value"),
            ("X-Tab:\tvalue\t", "X-Tab", "value"),
            ("X-Empty:", "X-Empty", ""),
            (
                "X-Unicode: \u{a0}value\u{a0}",
                "X-Unicode",
                "\u{a0}value\u{a0}",
            ),
        ] {
            assert_eq!(
                split_callback_header(header),
                Some((name.to_owned(), value.to_owned())),
                "{header}"
            );
        }
    }

    #[test]
    fn callback_header_needs_a_colon_and_a_name() {
        for header in ["X-Token token", ": value", "  : value", ""] {
            assert_eq!(split_callback_header(header), None, "{header}");
        }
    }

    // The benchmark command takes every unknown flag that follows it. Kills a parser that lets the
    // removed flag and its token become the command.
    #[test]
    fn ci_callback_token_never_becomes_the_command() {
        let run = parse_callback(&[
            "--image",
            "alpine:3.18",
            "--detach",
            "--github-actions",
            "token",
            "--ci-callback-token",
            "callback-token",
        ])
        .unwrap();
        assert!(run.ci.ci_callback_token.is_some());
        assert_eq!(run.cmd.command, None);
    }

    // A detached run returns before it has a report. Kills a parser that takes both.
    #[test]
    fn error_on_alert_conflicts_with_detach() {
        let err = parse_callback(&["--image", "alpine:3.18", "--detach", "--error-on-alert"])
            .unwrap_err();
        assert_eq!(err.kind(), ErrorKind::ArgumentConflict, "{err}");
        parse_callback(&["--image", "alpine:3.18", "--error-on-alert"]).unwrap();
    }

    // A workflow that still passes the flag keeps working. Kills a parser that refuses it, or that
    // still asks for `--github-actions` beside it.
    #[test]
    fn ci_public_links_is_accepted_with_no_effect() {
        for args in [
            &["--ci-public-links", "bencher", "mock"][..],
            &[
                "--image",
                "alpine:3.18",
                "--detach",
                "--github-actions",
                "token",
                "--ci-public-links",
            ],
        ] {
            let run = parse_callback(args).unwrap_or_else(|err| panic!("{args:?}: {err}"));
            assert!(run.branch.deprecated, "{args:?}");
        }
    }

    #[test]
    fn callback_url_conflicts_with_github_actions() {
        let err = parse_callback(&[
            "--image",
            "alpine:3.18",
            "--detach",
            "--github-actions",
            "token",
            "--callback-url",
            CALLBACK_URL,
        ])
        .unwrap_err();
        assert_eq!(err.kind(), ErrorKind::ArgumentConflict, "{err}");
    }

    const EMPTY_TOKEN: &str =
        "the token is empty, so it could never authenticate: check that the secret it reads is set";

    #[test]
    fn empty_github_actions_token_is_refused() {
        for token in ["", "   "] {
            let err = parse_callback(&["--github-actions", token, "bencher", "mock"]).unwrap_err();
            assert_eq!(err.kind(), ErrorKind::ValueValidation, "{token:?}: {err}");
            let message = err.to_string();
            assert!(message.contains("--github-actions"), "{message}");
            assert!(message.contains(EMPTY_TOKEN), "{message}");
        }
    }

    /// The heading `bencher run --help` shows each argument under.
    fn heading(command: &clap::Command, id: &str) -> Option<String> {
        command
            .get_arguments()
            .find(|arg| arg.get_id() == id)?
            .get_help_heading()
            .map(ToOwned::to_owned)
    }

    // Kills a shown argument left under the default heading, a heading out of order, and a
    // flattened group, nested or not, that loses its heading.
    #[test]
    fn run_groups_every_shown_argument_under_a_heading() {
        let command = CliRun::command();
        let mut headings = Vec::new();
        for arg in command.get_arguments().filter(|arg| !arg.is_hide_set()) {
            let id = arg.get_id().as_str();
            let heading = arg
                .get_help_heading()
                .unwrap_or_else(|| panic!("`{id}` has no heading"));
            if !headings.contains(&heading) {
                headings.push(heading);
            }
        }
        assert_eq!(
            headings,
            [
                "Project",
                "Branch",
                "Benchmark Configuration",
                "Thresholds",
                "Command Execution",
                "Output",
                "CI Integration",
                "Bare Metal",
                "Backend",
            ]
        );
        for (id, expected) in [
            ("ci_on_the_fly", "Project"),
            ("start_point_reset", "Branch"),
            ("measure", "Benchmark Configuration"),
            ("error_on_alert", "Thresholds"),
            ("shell", "Command Execution"),
            ("command", "Command Execution"),
            ("artifact", "Command Execution"),
            ("dry_run", "Output"),
            ("ci_number", "CI Integration"),
            ("spec_reset", "Benchmark Configuration"),
            ("callback_body", "Bare Metal"),
            ("key", "Backend"),
            ("max_retry_after", "Backend"),
        ] {
            assert_eq!(heading(&command, id).as_deref(), Some(expected), "{id}");
        }
    }
}
