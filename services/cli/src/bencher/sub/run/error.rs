#![expect(clippy::absolute_paths, reason = "error variants wrap external types")]

use super::runner::{Runner, command::Command};

/// What a reader with no credential is told in place of a job's output, which the server does not show
/// them.
#[cfg(feature = "plus")]
const OUTPUT_NEEDS_SIGN_IN: &str = "Its output is shown only to a signed-in reader: run `bencher auth login`, or open the report in Bencher.";

/// A refused pull, when the job's error is not there to say more.
#[cfg(feature = "plus")]
const PULL_REFUSED: &str = "the registry refused the pull of its image";

/// A job that ran out of its time, when its error is not there to say more.
#[cfg(feature = "plus")]
const OUT_OF_TIME: &str = "it did not end within its time limit";

#[derive(thiserror::Error, Debug)]
pub enum RunError {
    #[error("Failed to check API version: {0}")]
    ApiVersion(crate::BackendError),

    #[error(
        "Attempting to create an on-the-fly project when the `CI` environment variable is set. Use the `--project` option to specify the project slug or UUID. Otherwise, set the `--ci-on-the-fly` flag."
    )]
    CiOnTheFly,
    #[error(
        "There is no project ({0}) for this GitHub Actions job, which runs in a private repository and has no credential. Create the project first, for example with `bencher init`, or use an API key with `--key` or `BENCHER_API_KEY`. If the project exists and gives the repository CI access, set the permission `id-token: write` for the job. Run none of your code in that job: run the benchmarks in another one."
    )]
    CiProjectMissing(bencher_json::ProjectResourceId),

    #[error(
        "A project-scoped API key (`bencher_run_*`) requires `--project`/`BENCHER_PROJECT` or an `--image` named after the project (`[{{registry}}/]{{project}}:{{tag}}`). The key is scoped to a single existing project and cannot auto-create one. Use a user-scoped API key (`bencher_user_*`) or a user JWT token to create projects on the fly."
    )]
    ProjectKeyRequiresProject,
    #[cfg(feature = "plus")]
    #[error("Attaching to a remote job with `--job` requires `--project`/`BENCHER_PROJECT`.")]
    JobRequiresProject,
    #[cfg(feature = "plus")]
    #[error("Invalid `--callback-header` {0}: expected `NAME: VALUE`")]
    CallbackHeader(usize),
    #[cfg(feature = "plus")]
    #[error("{0}")]
    Callback(bencher_json::runner::CallbackError),
    #[cfg(feature = "plus")]
    #[error("Failed to convert the callback for the API client")]
    ClientCallback,
    #[cfg(feature = "plus")]
    #[error("Failed to convert the GitHub post for the API client: {0}")]
    ClientGitHub(serde_json::Error),
    #[cfg(feature = "plus")]
    #[error(
        "`--detach` with `--github-actions` needs a Bencher API server of v{POSTING_VERSION} or later to post the GitHub Check and pull request comment, and this server is v{0}. Upgrade the server, or drop `--github-actions` and send a callback with `--callback-url`, `--callback-header`, and `--callback-body`.",
        POSTING_VERSION = super::POSTING_VERSION
    )]
    DetachNeedsPostingServer(String),
    #[cfg(feature = "plus")]
    #[error(
        "`--profile` needs a Bencher API server of v{PROFILE_VERSION} or later, and this server is v{0}. Upgrade the server, or drop `--profile`.",
        PROFILE_VERSION = super::PROFILE_VERSION
    )]
    ProfileNeedsServer(String),

    #[error("{0}")]
    Branch(#[from] super::branch::BranchError),
    #[error("{0}")]
    Thresholds(#[from] crate::bencher::sub::ThresholdsError),
    #[error("{0}")]
    BmfVersion(crate::bencher::sub::BmfVersionError),

    #[error(
        "The `--build-time` flag requires either a benchmark command or `--image` for remote execution."
    )]
    BuildTimeNoCommandOrImage,

    #[error(
        "No default shell command path for target family. Try setting a custom shell with the `--shell` option."
    )]
    Shell,
    #[error(
        "No default shell command flag for target family. Try setting a custom shell command flag with the `--flag` option."
    )]
    Flag,
    #[error(
        "The subcommand `run` requires either a command argument, results file, or results via stdin."
    )]
    NoCommand,
    /// Defensive guard: `generate_local_report` is only called when `job.is_none()`,
    /// and in that path `runner` is always `Some`. This error exists to protect
    /// against future code changes that might break that invariant.
    #[error(
        "No runner available to generate a local report. The subcommand `run` requires either a command argument, results file, or results via stdin."
    )]
    NoRunner,

    #[error("Set shell ({0}) when running command in exec mode")]
    ShellWithExec(String),
    #[error("Set shell flag ({0}) when running command in exec mode")]
    FlagWithExec(String),
    #[error("Failed to spawn command `{command}`: {err}")]
    SpawnCommand {
        command: Command,
        err: std::io::Error,
    },
    #[error("Failed to pipe stdout for command `{0}`")]
    PipeStdout(Command),
    #[error("Failed to pipe stderr for command `{0}`")]
    PipeStderr(Command),
    #[error("Failed to run command `{command}`: {err}")]
    RunCommand {
        command: Command,
        err: std::io::Error,
    },
    #[error("Failed to join stdout for command `{command}`: {err}")]
    StdoutJoinError {
        command: Command,
        err: tokio::task::JoinError,
    },
    #[error("Failed to join stderr for command `{command}`: {err}")]
    StderrJoinError {
        command: Command,
        err: tokio::task::JoinError,
    },
    #[error("Failed to run command due to a non-zero exit code for runner `{runner}`: {output}")]
    ExitStatus {
        runner: Box<Runner>,
        output: crate::bencher::sub::Output,
    },
    #[error("Failed to parse command name: {0}")]
    CommandName(bencher_json::ValidError),
    #[error("Failed to serialize build time results: {0}")]
    SerializeBuildTime(serde_json::Error),
    #[error("Too many file paths ({len}), maximum is {max}")]
    TooManyFilePaths { len: usize, max: usize },
    #[error("Failed to read from output file: {0}")]
    OutputFileRead(std::io::Error),
    #[error("Failed to parse the output file name: {0}")]
    OutputFileName(bencher_json::ValidError),
    #[error("Failed to read size of output file: {0}")]
    OutputFileSize(std::io::Error),
    #[error("Failed to serialize file size results: {0}")]
    SerializeFileSize(serde_json::Error),

    #[error("Failed to serialize report JSON: {0}")]
    SerializeReport(serde_json::Error),
    #[cfg(feature = "plus")]
    #[error("Failed to sign in to run the benchmark: {0}")]
    Exchange(crate::bencher::BackendError),
    #[error("Failed to create new report: {0}")]
    SendReport(crate::bencher::BackendError),
    #[error("Failed to get console URL: {0}")]
    ConsoleUrl(crate::bencher::BackendError),
    #[error("Alerts detected ({0})")]
    Alerts(usize),

    #[cfg(feature = "plus")]
    #[error("Failed to poll job status: {0}")]
    PollJob(crate::BackendError),
    #[cfg(feature = "plus")]
    #[error("Failed to fetch updated report: {0}")]
    FetchReport(crate::BackendError),
    #[cfg(feature = "plus")]
    #[error("Remote job failed: {0}")]
    JobFailed(String),
    #[cfg(feature = "plus")]
    #[error("Remote job failed. {OUTPUT_NEEDS_SIGN_IN}")]
    JobFailedUnread,
    #[cfg(feature = "plus")]
    #[error("Remote job failed: {0}")]
    ImagePullRefused(String),
    #[cfg(feature = "plus")]
    #[error("Remote job failed: {0}")]
    JobOutOfTime(String),
    #[cfg(feature = "plus")]
    #[error("Remote job was canceled: {0}")]
    JobCanceled(String),
    #[cfg(feature = "plus")]
    #[error("Timed out waiting for remote job after {0} seconds")]
    JobTimeout(u64),

    #[cfg(feature = "plus")]
    #[error(
        "`--artifact` declares a job's output files when it is submitted with `--image`, so a job attached with `--job` stores those it was submitted with."
    )]
    AttachArtifacts,
    #[cfg(feature = "plus")]
    #[error("Invalid `--artifact` path: {0}")]
    ArtifactPath(bencher_json::ValidError),
    #[cfg(feature = "plus")]
    #[error("Failed to make a directory for the copy of each iteration's artifacts: {0}")]
    ArtifactCopies(std::io::Error),
    #[cfg(feature = "plus")]
    #[error("Failed to store {0} artifact(s)")]
    Artifacts(usize),

    #[error("{0}")]
    Ci(#[from] super::ci::CiError),
}

impl RunError {
    /// Why a remote job failed, from what the server shows of it. `unread` is whether it kept the job's
    /// output from a run with no credential.
    #[cfg(feature = "plus")]
    pub fn job_failed(
        error_code: Option<bencher_json::runner::JobErrorCode>,
        error: Option<String>,
        unread: bool,
    ) -> Self {
        use bencher_json::runner::JobErrorCode;

        let known = |why: &str| {
            if unread {
                format!("{why}. {OUTPUT_NEEDS_SIGN_IN}")
            } else {
                why.to_owned()
            }
        };
        match error_code {
            Some(JobErrorCode::ImagePullRefused) => {
                Self::ImagePullRefused(error.unwrap_or_else(|| known(PULL_REFUSED)))
            },
            Some(JobErrorCode::JobTimeout) => {
                Self::JobOutOfTime(error.unwrap_or_else(|| known(OUT_OF_TIME)))
            },
            None if unread => Self::JobFailedUnread,
            None => Self::JobFailed(error.unwrap_or_else(|| "Unknown error".to_owned())),
        }
    }

    /// Why a remote job was canceled. The server cancels one that runs on past its time.
    #[cfg(feature = "plus")]
    pub fn job_canceled(
        error_code: Option<bencher_json::runner::JobErrorCode>,
        error: Option<String>,
    ) -> Self {
        use bencher_json::runner::JobErrorCode;

        match error_code {
            Some(JobErrorCode::JobTimeout) => {
                Self::JobOutOfTime(error.unwrap_or_else(|| OUT_OF_TIME.to_owned()))
            },
            Some(JobErrorCode::ImagePullRefused) | None => {
                Self::JobCanceled(error.unwrap_or_else(|| "Job was canceled".to_owned()))
            },
        }
    }

    /// Whether the error shows what the user's own benchmark printed, on this machine or in a remote
    /// job.
    pub fn has_benchmark_output(&self) -> bool {
        #[cfg(feature = "plus")]
        if matches!(self, Self::JobFailed(..)) {
            return true;
        }
        matches!(self, Self::ExitStatus { .. })
    }

    /// The stable code of the error.
    pub fn code(&self) -> crate::code::CliCode {
        use bencher_json::CliErrorCode;

        use crate::code::CliCode;
        match self {
            Self::ApiVersion(err) => err.code(),
            Self::CiOnTheFly => CliCode::Cli(CliErrorCode::CiOnTheFly),
            Self::CiProjectMissing(..) => CliCode::Cli(CliErrorCode::CiProjectMissing),
            Self::ProjectKeyRequiresProject => {
                CliCode::Cli(CliErrorCode::ProjectKeyRequiresProject)
            },
            #[cfg(feature = "plus")]
            Self::JobRequiresProject => CliCode::Cli(CliErrorCode::JobRequiresProject),
            #[cfg(feature = "plus")]
            Self::CallbackHeader(..) | Self::Callback(..) => {
                CliCode::Cli(CliErrorCode::CallbackInvalid)
            },
            #[cfg(feature = "plus")]
            Self::ClientCallback | Self::ClientGitHub(..) => {
                CliCode::Cli(CliErrorCode::CliInternalError)
            },
            #[cfg(feature = "plus")]
            Self::DetachNeedsPostingServer(..) => {
                CliCode::Cli(CliErrorCode::DetachNeedsNewerServer)
            },
            #[cfg(feature = "plus")]
            Self::ProfileNeedsServer(..) => CliCode::Cli(CliErrorCode::ProfileNeedsNewerServer),
            Self::Branch(err) => err.code(),
            Self::Thresholds(err) => err.code(),
            Self::BmfVersion(err) => err.code(),
            Self::BuildTimeNoCommandOrImage => CliCode::Cli(CliErrorCode::BuildTimeNeedsCommand),
            Self::Shell | Self::Flag => CliCode::Cli(CliErrorCode::ShellUnknown),
            Self::NoCommand => CliCode::Cli(CliErrorCode::NoCommand),
            Self::NoRunner
            | Self::PipeStdout(..)
            | Self::PipeStderr(..)
            | Self::StdoutJoinError { .. }
            | Self::StderrJoinError { .. }
            | Self::SerializeBuildTime(..)
            | Self::SerializeFileSize(..)
            | Self::SerializeReport(..) => CliCode::Cli(CliErrorCode::CliInternalError),
            Self::ShellWithExec(..) | Self::FlagWithExec(..) => {
                CliCode::Cli(CliErrorCode::ExecWithShell)
            },
            Self::SpawnCommand { .. } | Self::RunCommand { .. } => {
                CliCode::Cli(CliErrorCode::CommandFailed)
            },
            Self::ExitStatus { .. } => CliCode::Cli(CliErrorCode::CommandExitStatus),
            Self::CommandName(..) | Self::OutputFileName(..) => {
                CliCode::Cli(CliErrorCode::NameInvalid)
            },
            Self::TooManyFilePaths { .. } => CliCode::Cli(CliErrorCode::TooManyFiles),
            Self::OutputFileRead(..) | Self::OutputFileSize(..) => {
                CliCode::Cli(CliErrorCode::OutputFileUnreadable)
            },
            #[cfg(feature = "plus")]
            Self::Exchange(err) => err.code(),
            Self::SendReport(err) => err.code(),
            Self::ConsoleUrl(err) => err.code(),
            Self::Alerts(..) => CliCode::Cli(CliErrorCode::AlertsDetected),
            #[cfg(feature = "plus")]
            Self::PollJob(err) => err.code(),
            #[cfg(feature = "plus")]
            Self::FetchReport(err) => err.code(),
            #[cfg(feature = "plus")]
            Self::JobFailed(..) | Self::JobFailedUnread => CliCode::Cli(CliErrorCode::JobFailed),
            #[cfg(feature = "plus")]
            Self::ImagePullRefused(..) => CliCode::Cli(CliErrorCode::ImagePullRefused),
            #[cfg(feature = "plus")]
            Self::JobCanceled(..) => CliCode::Cli(CliErrorCode::JobCanceled),
            #[cfg(feature = "plus")]
            Self::JobOutOfTime(..) | Self::JobTimeout(..) => CliCode::Cli(CliErrorCode::JobTimeout),
            #[cfg(feature = "plus")]
            Self::AttachArtifacts => CliCode::Cli(CliErrorCode::AttachArtifacts),
            #[cfg(feature = "plus")]
            Self::ArtifactPath(..) => CliCode::Cli(CliErrorCode::ArtifactPathInvalid),
            #[cfg(feature = "plus")]
            Self::ArtifactCopies(..) | Self::Artifacts(..) => {
                CliCode::Cli(CliErrorCode::ArtifactsNotStored)
            },
            Self::Ci(err) => err.code(),
        }
    }
}
