use std::collections::{BTreeMap, HashMap, HashSet};

use bencher_valid::{
    ArtifactPath, BenchmarkPrefix, BmfVersion, DateTime, ImageDigest, ImageReference, Jwt,
    PollTimeout, Timeout, Url,
};
use camino::Utf8PathBuf;
#[cfg(feature = "schema")]
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::RunnerUuid;
use super::callback::{JsonJobCallback, JsonNewCallback};
use super::counter::JsonCounter;
use super::github::{JsonJobGitHub, JsonNewJobGitHub};
use super::job_status::JobStatus;
use super::profile::JsonMissingProfile;
use crate::ProjectUuid;
use crate::project::report::{Iteration, JsonAverage, JsonFold, MeasureFilter, ReportUuid};
use crate::spec::{JsonSpec, SpecResourceId};

crate::typed_uuid::typed_uuid!(JobUuid);

/// A list of jobs
#[typeshare::typeshare]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonJobs(pub Vec<JsonJob>);

crate::from_vec!(JsonJobs[JsonJob]);

/// A benchmark job
#[typeshare::typeshare]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonJob {
    pub uuid: JobUuid,
    pub report: ReportUuid,
    /// Resource spec for this job
    pub spec: JsonSpec,
    /// Job configuration (only included when claimed by a runner)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub config: Option<JsonJobConfig>,
    /// Maximum execution time in seconds
    pub timeout: Timeout,
    pub status: JobStatus,
    /// Why the job failed or was canceled, present only when there is a code for it. The error itself
    /// is in the output
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "known"
    )]
    pub error_code: Option<JobErrorCode>,
    pub runner: Option<RunnerUuid>,
    pub claimed: Option<DateTime>,
    pub started: Option<DateTime>,
    pub completed: Option<DateTime>,
    /// Present only for a job submitted with a callback
    #[serde(skip_serializing_if = "Option::is_none")]
    pub callback: Option<JsonJobCallback>,
    /// Present only for a job submitted with its GitHub Actions context
    #[serde(skip_serializing_if = "Option::is_none")]
    pub github: Option<JsonJobGitHub>,
    pub created: DateTime,
    pub modified: DateTime,
    /// Job output (stdout, stderr, files) from blob storage, included for terminal jobs.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output: Option<JsonJobOutput>,
}

#[cfg(feature = "db")]
const IMAGE_PULL_REFUSED_INT: i32 = 0;
#[cfg(feature = "db")]
const JOB_TIMEOUT_INT: i32 = 1;

/// Why a job failed or was canceled, for everyone who can see the job: a code holds nothing of the
/// job's output.
#[typeshare::typeshare]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[cfg_attr(feature = "db", derive(diesel::AsExpression))]
#[cfg_attr(feature = "db", diesel(sql_type = diesel::sql_types::Integer))]
#[serde(rename_all = "snake_case")]
pub enum JobErrorCode {
    /// The registry refused the pull of the job's image.
    ImagePullRefused,
    /// The job ran out of the time that it had.
    JobTimeout,
}

/// Reads a value that this version does not know as none, so what is beside it still reads.
pub(crate) fn known<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::de::DeserializeOwned,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(serde_json::from_value(value).ok())
}

#[cfg(feature = "db")]
impl JobErrorCode {
    /// The code that is stored as `code`, if this version knows it.
    pub fn from_stored(code: i32) -> Option<Self> {
        match code {
            IMAGE_PULL_REFUSED_INT => Some(Self::ImagePullRefused),
            JOB_TIMEOUT_INT => Some(Self::JobTimeout),
            _ => None,
        }
    }
}

#[cfg(feature = "db")]
impl<DB> diesel::serialize::ToSql<diesel::sql_types::Integer, DB> for JobErrorCode
where
    DB: diesel::backend::Backend,
    i32: diesel::serialize::ToSql<diesel::sql_types::Integer, DB>,
{
    fn to_sql<'b>(
        &'b self,
        out: &mut diesel::serialize::Output<'b, '_, DB>,
    ) -> diesel::serialize::Result {
        match self {
            Self::ImagePullRefused => IMAGE_PULL_REFUSED_INT.to_sql(out),
            Self::JobTimeout => JOB_TIMEOUT_INT.to_sql(out),
        }
    }
}

/// Output from a single benchmark iteration.
#[typeshare::typeshare]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonIterationOutput {
    /// Exit code from the benchmark command
    pub exit_code: i32,
    /// Standard output from the benchmark
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stdout: Option<String>,
    /// Standard error from the benchmark
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stderr: Option<String>,
    /// File path to contents map
    #[serde(skip_serializing_if = "Option::is_none")]
    #[typeshare(typescript(type = "Record<string, string> | undefined"))]
    #[cfg_attr(feature = "schema", schemars(with = "Option<HashMap<String, String>>"))]
    pub output: Option<BTreeMap<Utf8PathBuf, String>>,
    /// Each declared artifact of the run that was not stored, and why
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failed_artifacts: Option<Vec<JsonFailedArtifact>>,
    /// The guest's hardware counts, which the runner reads from outside the VM, absent when the job
    /// did not ask for them with `profile`, when the runner cannot count its guest, when it has not
    /// measured an empty VM of the same shape yet, or when the execution failed under
    /// `allow_failure`
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub counters: Option<Vec<JsonCounter>>,
}

/// A declared artifact of a run that was not stored.
#[typeshare::typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonFailedArtifact {
    /// The path of the file, as the job declared it
    pub path: ArtifactPath,
    /// Why the file was not stored
    pub error: String,
    /// The kind of the failure, absent when its runner did not say
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<ArtifactFailureReason>,
}

/// The kinds of why an artifact was not stored.
#[typeshare::typeshare]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum ArtifactFailureReason {
    /// The run left no file to upload.
    NoFile,
    /// The file does not fit in the plan's limit on the artifacts of 1 run.
    ArtifactLimit,
    /// The upload of the file failed.
    UploadFailed,
    /// A reason this version does not know.
    #[serde(other)]
    Other,
}

/// How long `bencher run` waits for a job by default, from its submit, as a multiple of the job's
/// timeout, which leaves room for its time in the queue.
pub const JOB_WAIT_TIMEOUTS: u32 = 2;

/// The last part of a profile's budget, in seconds, which its runner keeps for the result to reach the
/// server, since the job's results wait for it. A profile with no more time than this is not taken.
pub const PROFILE_RESULT_SECS: u32 = 1;

/// Job output stored in blob storage after job completion or failure.
#[typeshare::typeshare]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonJobOutput {
    /// Per-iteration results
    pub results: Vec<JsonIterationOutput>,
    /// Error message (present when the job failed).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Why the job has no profile, present only when it asked for one with `profile` and none is
    /// stored
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub missing_profile: Option<JsonMissingProfile>,
    /// The exit code of the command in the run that took the job's profile, present only when the
    /// profile is stored and the command failed there. A command that a signal ended has 128 plus the
    /// signal's number
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile_exit_code: Option<i32>,
}

/// Unchecked deserialization target for `JsonNewRunJob`.
#[derive(Deserialize)]
struct JsonUncheckedNewRunJob {
    pub image: ImageReference,
    pub spec: Option<SpecResourceId>,
    pub entrypoint: Option<Vec<String>>,
    pub cmd: Option<Vec<String>>,
    pub env: Option<HashMap<String, String>>,
    pub timeout: Option<Timeout>,
    pub file_paths: Option<Vec<Utf8PathBuf>>,
    pub artifact_paths: Option<Vec<ArtifactPath>>,
    pub build_time: Option<bool>,
    pub file_size: Option<bool>,
    pub profile: Option<bool>,
    pub iter: Option<Iteration>,
    pub allow_failure: Option<bool>,
    pub backdate: Option<DateTime>,
    pub callback: Option<JsonNewCallback>,
    pub github: Option<JsonNewJobGitHub>,
}

impl TryFrom<JsonUncheckedNewRunJob> for JsonNewRunJob {
    type Error = JobConfigError;

    fn try_from(unchecked: JsonUncheckedNewRunJob) -> Result<Self, Self::Error> {
        let JsonUncheckedNewRunJob {
            image,
            spec,
            entrypoint,
            cmd,
            env,
            timeout,
            file_paths,
            artifact_paths,
            build_time,
            file_size,
            profile,
            iter,
            allow_failure,
            backdate,
            callback,
            github,
        } = unchecked;
        if callback.is_some() && github.is_some() {
            return Err(JobConfigError::CallbackAndGitHub);
        }
        validate_collection_sizes(
            entrypoint.as_ref(),
            cmd.as_ref(),
            file_paths.as_ref(),
            env.as_ref(),
        )?;
        validate_new_job_bytes(
            &image,
            entrypoint.as_ref(),
            cmd.as_ref(),
            file_paths.as_ref(),
            env.as_ref(),
        )?;
        let artifact_paths = checked_artifact_paths(artifact_paths)?;
        Ok(Self {
            image,
            spec,
            entrypoint,
            cmd,
            env,
            timeout,
            file_paths,
            artifact_paths,
            build_time,
            file_size,
            profile,
            iter,
            allow_failure,
            backdate,
            callback,
            github,
        })
    }
}

/// Job configuration for a remote runner execution.
///
/// Sent as part of `JsonNewRun` when the CLI `--image` flag is used.
/// The API server uses this to create a job for a bare metal runner
/// instead of expecting locally-executed benchmark results.
#[typeshare::typeshare]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(try_from = "JsonUncheckedNewRunJob")]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonNewRunJob {
    /// OCI image reference (e.g. "alpine:3.18", "ghcr.io/owner/repo:v1", "image@sha256:abc...")
    pub image: ImageReference,
    /// Hardware spec slug or UUID to run on
    #[serde(skip_serializing_if = "Option::is_none")]
    pub spec: Option<SpecResourceId>,
    /// Container entrypoint override (like Docker ENTRYPOINT)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entrypoint: Option<Vec<String>>,
    /// Command override (like Docker CMD)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cmd: Option<Vec<String>>,
    /// Environment variables passed to the container
    #[serde(skip_serializing_if = "Option::is_none")]
    pub env: Option<HashMap<String, String>>,
    /// Maximum execution time in seconds
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timeout: Option<Timeout>,
    /// File paths to collect from the VM after job completion
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "schema", schemars(with = "Option<Vec<String>>"))]
    pub file_paths: Option<Vec<Utf8PathBuf>>,
    /// Output files in the VM to store with the report after each iteration, only for a claimed
    /// project
    #[serde(skip_serializing_if = "Option::is_none")]
    pub artifact_paths: Option<Vec<ArtifactPath>>,
    /// Track the build time of the benchmark command
    #[serde(skip_serializing_if = "Option::is_none")]
    pub build_time: Option<bool>,
    /// Track the file size of the output files instead of parsing their contents
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_size: Option<bool>,
    /// Count each iteration and take a profile of the job. The runner reads the hardware counts of
    /// each sandboxed iteration's guest from outside its VM, and a runner that cannot count, or has
    /// not measured an empty VM of the same shape yet, reports none. After the last iteration, the
    /// job runs once more to take its profile, stored as the report's artifact `profile.pprof`. That
    /// run goes before the other jobs of its tier that wait for a runner, its results enter no
    /// report, and it is billed as any other. It uses what is left of the job's timeout, and must
    /// also end 20 seconds before twice the timeout has passed since the job was submitted. The
    /// command must end within that time, or the job has no profile, so set a timeout with room for 1
    /// run more. The time in the queue counts, so a job that was long in the queue has less time for
    /// its profile or takes none, and a job with a timeout of 10 seconds or less never takes one. If
    /// the job has no profile, its results stand, and its output says why. The counts can slow a job
    /// that starts many short processes by a few percent, so set this for every run of a series or
    /// for none: the first run with it can look like a regression. The command and the image's
    /// repository become part of the results, so pass a secret in `env`, never in the command
    #[serde(skip_serializing_if = "Option::is_none")]
    pub profile: Option<bool>,
    /// Number of benchmark iterations for the runner to execute
    #[serde(skip_serializing_if = "Option::is_none")]
    pub iter: Option<Iteration>,
    /// Allow benchmark failure without short-circuiting iterations
    #[serde(skip_serializing_if = "Option::is_none")]
    pub allow_failure: Option<bool>,
    /// Backdate the report start time
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backdate: Option<DateTime>,
    /// An HTTP request to send once the job finishes, only for a claimed project of an organization
    /// with a Bencher Plus plan. A callback not delivered within 24 hours of the job's end fails
    #[serde(skip_serializing_if = "Option::is_none")]
    pub callback: Option<JsonNewCallback>,
    /// For a detached run on GitHub Actions in the project's linked repository, Bencher posts the
    /// run's check and pull request comment instead of a callback
    #[serde(skip_serializing_if = "Option::is_none")]
    pub github: Option<JsonNewJobGitHub>,
}

/// Default poll timeout in seconds for job claiming long-poll.
pub const DEFAULT_POLL_TIMEOUT: u32 = 30;
/// Minimum poll timeout in seconds.
pub const MIN_POLL_TIMEOUT: u32 = PollTimeout::MIN_VALUE;
/// Maximum poll timeout in seconds.
pub const MAX_POLL_TIMEOUT: u32 = PollTimeout::MAX_VALUE;

pub use crate::{
    MAX_CMD_LEN, MAX_ENTRYPOINT_LEN, MAX_ENV_LEN, MAX_FILE_PATHS_LEN, MAX_NEW_JOB_BYTES,
};

/// Request to claim a job (runner agent endpoint)
#[typeshare::typeshare]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonClaimJob {
    /// Maximum time to wait for a job (long-poll), in seconds (1-900)
    pub poll_timeout: Option<PollTimeout>,
}

/// A claimed job returned to the runner agent.
///
/// Standalone type containing everything a runner needs to execute a job.
/// Config and OCI token are always present (not Optional) since
/// they are guaranteed at claim time.
#[typeshare::typeshare]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonClaimedJob {
    pub uuid: JobUuid,
    /// Full spec details (architecture, cpu, memory, etc.)
    pub spec: JsonSpec,
    /// Execution config — always present for claimed jobs
    pub config: JsonJobConfig,
    /// Short-lived, project-scoped OCI pull token
    pub oci_token: Jwt,
    /// Maximum execution time in seconds
    pub timeout: Timeout,
    /// Job creation timestamp
    pub created: DateTime,
    /// Present and true only for the execution that takes the job's profile, whose runner uploads
    /// the profile and nothing else. The config's `profile` alone asks the runner for its counts
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub take_profile: Option<bool>,
    /// Where the runner uploads the artifacts the config declares, or the profile it takes, present
    /// only when there are any
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifacts: Option<JsonClaimedArtifacts>,
}

/// What a runner needs to upload an execution's artifacts, or the profile it takes.
#[typeshare::typeshare]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonClaimedArtifacts {
    /// The report the artifacts are stored with
    pub report: ReportUuid,
    /// The execution's iteration of its job, from 0
    pub iteration: Iteration,
    /// A token that may upload only the declared artifacts of this execution, or the profile it
    /// takes, to its report, until its timeout and the grace period end
    pub token: Jwt,
    /// The server's grace period past the execution's timeout, in seconds. The runner stops its
    /// uploads at the timeout and half of the grace period, so its completion arrives in time. It has
    /// no grace for the profile, whose completion it sends within the timeout.
    pub grace_period: u32,
}

/// Job configuration validation errors.
#[derive(Debug, thiserror::Error)]
pub enum JobConfigError {
    #[error("entrypoint length {0} exceeds maximum {MAX_ENTRYPOINT_LEN}")]
    EntrypointTooLong(usize),
    #[error("cmd length {0} exceeds maximum {MAX_CMD_LEN}")]
    CmdTooLong(usize),
    #[error("file_paths length {0} exceeds maximum {MAX_FILE_PATHS_LEN}")]
    FilePathsTooLong(usize),
    #[error("artifact_paths length {0} exceeds maximum {MAX_FILE_PATHS_LEN}")]
    ArtifactPathsTooLong(usize),
    #[error("env length {0} exceeds maximum {MAX_ENV_LEN}")]
    EnvTooLong(usize),
    #[error(
        "image, entrypoint, cmd, file_paths, and env hold {0} bytes together, which exceeds maximum {MAX_NEW_JOB_BYTES}"
    )]
    TooManyBytes(usize),
    #[error("a job reports through its callback or through GitHub, not both")]
    CallbackAndGitHub,
}

fn validate_collection_sizes(
    entrypoint: Option<&Vec<String>>,
    cmd: Option<&Vec<String>>,
    file_paths: Option<&Vec<Utf8PathBuf>>,
    env: Option<&HashMap<String, String>>,
) -> Result<(), JobConfigError> {
    if let Some(entrypoint) = entrypoint
        && entrypoint.len() > MAX_ENTRYPOINT_LEN
    {
        return Err(JobConfigError::EntrypointTooLong(entrypoint.len()));
    }
    if let Some(cmd) = cmd
        && cmd.len() > MAX_CMD_LEN
    {
        return Err(JobConfigError::CmdTooLong(cmd.len()));
    }
    if let Some(file_paths) = file_paths
        && file_paths.len() > MAX_FILE_PATHS_LEN
    {
        return Err(JobConfigError::FilePathsTooLong(file_paths.len()));
    }
    if let Some(env) = env
        && env.len() > MAX_ENV_LEN
    {
        return Err(JobConfigError::EnvTooLong(env.len()));
    }
    Ok(())
}

/// Only for a new job: a stored one stays readable, whatever its size.
fn validate_new_job_bytes(
    image: &ImageReference,
    entrypoint: Option<&Vec<String>>,
    cmd: Option<&Vec<String>>,
    file_paths: Option<&Vec<Utf8PathBuf>>,
    env: Option<&HashMap<String, String>>,
) -> Result<(), JobConfigError> {
    let words = entrypoint.into_iter().chain(cmd).flatten();
    let paths = file_paths.into_iter().flatten().map(|path| path.as_str());
    let variables = env.into_iter().flatten();
    let bytes = std::iter::once(image.as_ref())
        .chain(words.map(String::as_str))
        .chain(paths)
        .chain(variables.flat_map(|(name, value)| [name.as_str(), value.as_str()]))
        .map(str::len)
        .sum();
    if bytes > MAX_NEW_JOB_BYTES {
        return Err(JobConfigError::TooManyBytes(bytes));
    }
    Ok(())
}

/// The declared paths, each once in the order it was first declared, as a path declared twice is
/// 1 declaration.
fn checked_artifact_paths(
    artifact_paths: Option<Vec<ArtifactPath>>,
) -> Result<Option<Vec<ArtifactPath>>, JobConfigError> {
    let Some(artifact_paths) = artifact_paths else {
        return Ok(None);
    };
    let mut declared = HashSet::with_capacity(artifact_paths.len());
    let artifact_paths: Vec<_> = artifact_paths
        .into_iter()
        .filter(|path| declared.insert(path.clone()))
        .collect();
    if artifact_paths.len() > MAX_FILE_PATHS_LEN {
        return Err(JobConfigError::ArtifactPathsTooLong(artifact_paths.len()));
    }
    Ok(Some(artifact_paths))
}

#[derive(Deserialize)]
struct JsonUncheckedJobConfig {
    pub registry: Url,
    pub project: ProjectUuid,
    pub digest: ImageDigest,
    pub image: Option<ImageReference>,
    pub entrypoint: Option<Vec<String>>,
    pub cmd: Option<Vec<String>>,
    pub env: Option<HashMap<String, String>>,
    pub timeout: Timeout,
    pub file_paths: Option<Vec<Utf8PathBuf>>,
    pub artifact_paths: Option<Vec<ArtifactPath>>,
    pub build_time: Option<bool>,
    pub file_size: Option<bool>,
    pub profile: Option<bool>,
    pub average: Option<JsonAverage>,
    pub iter: Option<Iteration>,
    pub fold: Option<JsonFold>,
    pub measures: Option<MeasureFilter>,
    pub benchmark_prefix: Option<BenchmarkPrefix>,
    pub bmf_version: Option<BmfVersion>,
    pub allow_failure: Option<bool>,
    pub backdate: Option<DateTime>,
}

impl TryFrom<JsonUncheckedJobConfig> for JsonJobConfig {
    type Error = JobConfigError;

    fn try_from(unchecked: JsonUncheckedJobConfig) -> Result<Self, Self::Error> {
        let JsonUncheckedJobConfig {
            registry,
            project,
            digest,
            image,
            entrypoint,
            cmd,
            env,
            timeout,
            file_paths,
            artifact_paths,
            build_time,
            file_size,
            profile,
            average,
            iter,
            fold,
            measures,
            benchmark_prefix,
            bmf_version,
            allow_failure,
            backdate,
        } = unchecked;
        validate_collection_sizes(
            entrypoint.as_ref(),
            cmd.as_ref(),
            file_paths.as_ref(),
            env.as_ref(),
        )?;
        let artifact_paths = checked_artifact_paths(artifact_paths)?;
        Ok(Self {
            registry,
            project,
            digest,
            image,
            entrypoint,
            cmd,
            env,
            timeout,
            file_paths,
            artifact_paths,
            build_time,
            file_size,
            profile,
            average,
            iter,
            fold,
            measures,
            benchmark_prefix,
            bmf_version,
            allow_failure,
            backdate,
        })
    }
}

/// Job configuration sent to runners.
///
/// Contains the execution details needed for a runner to execute a job.
/// Designed to minimize data leakage - runners only learn what's necessary
/// to pull and execute an OCI image. Resource requirements (cpu, memory,
/// disk, network) are in the associated spec.
#[typeshare::typeshare]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(try_from = "JsonUncheckedJobConfig")]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[cfg_attr(feature = "db", derive(diesel::FromSqlRow, diesel::AsExpression))]
#[cfg_attr(feature = "db", diesel(sql_type = diesel::sql_types::Text))]
pub struct JsonJobConfig {
    /// Registry URL for pulling the OCI image (e.g., `https://registry.bencher.dev`)
    pub registry: Url,
    /// Project UUID for OCI authentication scoping
    pub project: ProjectUuid,
    /// Image digest - must be immutable (e.g., "sha256:abc123...")
    pub digest: ImageDigest,
    /// OCI image reference (e.g., `project/bench:latest`)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image: Option<ImageReference>,
    /// Entrypoint override (like Docker ENTRYPOINT)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entrypoint: Option<Vec<String>>,
    /// Command override (like Docker CMD)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cmd: Option<Vec<String>>,
    /// Environment variables passed to the container
    #[serde(skip_serializing_if = "Option::is_none")]
    pub env: Option<HashMap<String, String>>,
    /// Maximum execution time in seconds
    pub timeout: Timeout,
    /// File paths to read from the VM after job completion
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "schema", schemars(with = "Option<Vec<String>>"))]
    pub file_paths: Option<Vec<Utf8PathBuf>>,
    /// Output files the runner uploads from the VM after each execution
    #[serde(skip_serializing_if = "Option::is_none")]
    pub artifact_paths: Option<Vec<ArtifactPath>>,
    /// Track the build time of the benchmark command
    #[serde(skip_serializing_if = "Option::is_none")]
    pub build_time: Option<bool>,
    /// Track the file size of the output files instead of parsing their contents
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_size: Option<bool>,
    /// Count each iteration and take a profile of the job. The runner reads the hardware counts of
    /// each sandboxed iteration's guest from outside its VM, and a runner that cannot count, or has
    /// not measured an empty VM of the same shape yet, reports none. After the last iteration, the
    /// job runs once more to take its profile, stored as the report's artifact `profile.pprof`. That
    /// run goes before the other jobs of its tier that wait for a runner, its results enter no
    /// report, and it is billed as any other. It uses what is left of the job's timeout, and must
    /// also end 20 seconds before twice the timeout has passed since the job was submitted. The
    /// command must end within that time, or the job has no profile, so set a timeout with room for 1
    /// run more. The time in the queue counts, so a job that was long in the queue has less time for
    /// its profile or takes none, and a job with a timeout of 10 seconds or less never takes one. If
    /// the job has no profile, its results stand, and its output says why. The counts can slow a job
    /// that starts many short processes by a few percent, so set this for every run of a series or
    /// for none: the first run with it can look like a regression. The command and the image's
    /// repository become part of the results, so pass a secret in `env`, never in the command
    #[serde(skip_serializing_if = "Option::is_none")]
    pub profile: Option<bool>,
    /// Benchmark harness suggested central tendency
    #[serde(skip_serializing_if = "Option::is_none")]
    pub average: Option<JsonAverage>,
    /// Number of benchmark iterations for the runner to execute
    #[serde(skip_serializing_if = "Option::is_none")]
    pub iter: Option<Iteration>,
    /// Fold operation for combining multiple iteration results
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fold: Option<JsonFold>,
    /// The measures to keep from the results
    #[serde(skip_serializing_if = "Option::is_none")]
    pub measures: Option<MeasureFilter>,
    /// The string put in front of every benchmark name at BMF version 1
    #[serde(skip_serializing_if = "Option::is_none")]
    pub benchmark_prefix: Option<BenchmarkPrefix>,
    /// The Bencher Metric Format (BMF) version the run's results are read as
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bmf_version: Option<BmfVersion>,
    /// Allow benchmark failure without short-circuiting iterations
    #[serde(skip_serializing_if = "Option::is_none")]
    pub allow_failure: Option<bool>,
    /// Backdate the report start time
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backdate: Option<DateTime>,
}

impl JsonJobConfig {
    /// How many iterations the job measures: its `iter`, and at least 1, so a job is always sent.
    pub fn iterations(&self) -> usize {
        iterations(self.iter)
    }

    /// The number of the execution that takes the job's profile, or `None` for a job that asks for
    /// no profile. Executions are numbered from 0 as the job's iterations are, so it is the number
    /// after the last iteration's: the job's iteration count.
    pub fn profile_iteration(&self) -> Option<usize> {
        profile_iteration(self.profile, self.iter)
    }
}

/// As [`JsonJobConfig::profile_iteration`], from the 2 fields of the config that decide it.
pub fn profile_iteration(profile: Option<bool>, iter: Option<Iteration>) -> Option<usize> {
    profile.unwrap_or_default().then(|| iterations(iter))
}

fn iterations(iter: Option<Iteration>) -> usize {
    iter.map_or(1, Iteration::as_usize).max(1)
}

#[cfg(test)]
mod tests {
    use serde::de::DeserializeOwned;

    use super::*;

    fn job_config(fields: &str) -> JsonJobConfig {
        let config = format!(
            r#"{{"registry": "https://registry.bencher.dev", "project": "{}", "digest": "sha256:0000000000000000000000000000000000000000000000000000000000000000", "timeout": 3600{fields}}}"#,
            ProjectUuid::new()
        );
        serde_json::from_str(&config).unwrap()
    }

    /// A stored config without the key is version 0, so every existing job keeps
    /// parsing as it did.
    #[test]
    fn job_config_without_bmf_version_is_none() {
        let config = job_config("");
        assert_eq!(config.bmf_version, None);
        assert!(
            !serde_json::to_string(&config)
                .unwrap()
                .contains("bmf_version")
        );
    }

    #[test]
    fn job_config_bmf_version_round_trips() {
        let config = job_config(r#", "bmf_version": 1"#);
        assert_eq!(config.bmf_version, Some(BmfVersion::V1));
        let json = serde_json::to_string(&config).unwrap();
        let config: JsonJobConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(config.bmf_version, Some(BmfVersion::V1));
    }

    /// A config that carries a key this binary does not know still deserializes,
    /// which is what lets an older runner accept a config with `bmf_version`.
    #[test]
    fn job_config_ignores_an_unknown_key() {
        let config = job_config(r#", "not_a_field": true"#);
        assert_eq!(config.bmf_version, None);
    }

    /// Kills an answer of a newer runner or server that an older reader cannot read at all, which
    /// would lose the results beside it.
    #[test]
    fn a_reason_a_reader_does_not_know_still_reads() {
        let output: JsonJobOutput = serde_json::from_str(
            r#"{"results": [{"exit_code": 0, "failed_artifacts": [
                {"path": "a.bin", "error": "why", "reason": "a_later_reason"},
                {"path": "b.bin", "error": "why"}
            ]}], "missing_profile": {"reason": "a_later_reason", "error": "why"}}"#,
        )
        .unwrap();
        let reasons: Vec<_> = output.results[0]
            .failed_artifacts
            .iter()
            .flatten()
            .map(|failed| failed.reason)
            .collect();
        assert_eq!(reasons, [Some(ArtifactFailureReason::Other), None]);
        assert_eq!(
            output.missing_profile,
            Some(JsonMissingProfile {
                reason: crate::runner::MissingProfileReason::Other,
                error: Some("why".to_owned()),
            })
        );
    }

    /// Kills a failed job that an older reader cannot read, since a newer server gave it a later code,
    /// and a code that is dropped or misspelled.
    #[test]
    fn a_job_reads_with_any_error_code() {
        let job = |error_code: Option<&str>| -> JsonJob {
            let mut job = serde_json::json!({
                "uuid": JobUuid::new(),
                "report": ReportUuid::new(),
                "spec": {
                    "uuid": crate::SpecUuid::new(),
                    "name": "Spec",
                    "slug": "spec",
                    "os": "linux",
                    "architecture": "x86_64",
                    "cpu": 2,
                    "memory": 4096,
                    "disk": 8192,
                    "network": false,
                    "created": "2026-01-01T00:00:00Z",
                    "modified": "2026-01-01T00:00:00Z"
                },
                "timeout": 60,
                "status": "failed",
                "created": "2026-01-01T00:00:00Z",
                "modified": "2026-01-01T00:00:00Z"
            });
            if let Some(error_code) = error_code {
                job["error_code"] = error_code.into();
            }
            serde_json::from_value(job).unwrap()
        };
        let known = job(Some("image_pull_refused"));
        assert_eq!(known.error_code, Some(JobErrorCode::ImagePullRefused));
        let json = serde_json::to_value(known).unwrap();
        assert_eq!(json["error_code"], "image_pull_refused");
        for error_code in [Some("a_later_code"), None] {
            let job = job(error_code);
            assert_eq!(job.status, JobStatus::Failed);
            assert_eq!(job.error_code, None, "{error_code:?}");
            let json = serde_json::to_value(job).unwrap();
            assert_eq!(json.get("error_code"), None);
        }
    }

    #[test]
    fn round_trip_all_fields() {
        let mut output_files = BTreeMap::new();
        output_files.insert(Utf8PathBuf::from("/tmp/results.json"), "{}".to_owned());

        let original = JsonJobOutput {
            results: vec![JsonIterationOutput {
                exit_code: 0,
                stdout: Some("hello".into()),
                stderr: Some("world".into()),
                output: Some(output_files),
                failed_artifacts: None,
                counters: None,
            }],
            error: Some("oops".into()),
            missing_profile: None,
            profile_exit_code: None,
        };

        let json = serde_json::to_string(&original).unwrap();
        let deserialized: JsonJobOutput = serde_json::from_str(&json).unwrap();

        assert_eq!(deserialized.results.len(), 1);
        assert_eq!(deserialized.results[0].exit_code, 0);
        assert_eq!(deserialized.results[0].stdout.as_deref(), Some("hello"));
        assert_eq!(deserialized.results[0].stderr.as_deref(), Some("world"));
        assert_eq!(
            deserialized.results[0].output,
            Some(BTreeMap::from([(
                Utf8PathBuf::from("/tmp/results.json"),
                "{}".to_owned()
            )]))
        );
        assert_eq!(deserialized.error.as_deref(), Some("oops"));
    }

    #[test]
    fn round_trip_minimal() {
        let original = JsonJobOutput {
            results: Vec::new(),
            error: None,
            missing_profile: None,
            profile_exit_code: None,
        };

        let json = serde_json::to_string(&original).unwrap();
        let deserialized: JsonJobOutput = serde_json::from_str(&json).unwrap();

        assert!(deserialized.results.is_empty());
        assert!(deserialized.error.is_none());
    }

    fn list(len: usize) -> serde_json::Value {
        (0..len).map(|i| format!("value{i}")).collect()
    }

    fn map(len: usize) -> serde_json::Value {
        (0..len)
            .map(|i| (format!("KEY{i}"), format!("value{i}")))
            .collect()
    }

    /// The `field` of a `T` parsed from `base` with that field set to `value`.
    fn parse_field<T: DeserializeOwned + Serialize>(
        mut base: serde_json::Value,
        field: &str,
        value: &serde_json::Value,
    ) -> serde_json::Result<serde_json::Value> {
        base[field] = value.clone();
        let parsed: T = serde_json::from_value(base)?;
        Ok(serde_json::to_value(parsed)?[field].clone())
    }

    type ParseField =
        fn(serde_json::Value, &str, &serde_json::Value) -> serde_json::Result<serde_json::Value>;

    type Collection = (&'static str, usize, fn(usize) -> serde_json::Value);

    #[test]
    fn a_collection_at_its_cap_parses_and_one_past_it_fails() {
        let types: [(serde_json::Value, ParseField); 2] = [
            (
                serde_json::json!({
                    "registry": "https://registry.bencher.dev",
                    "project": "00000000-0000-0000-0000-000000000000",
                    "digest": format!("sha256:{}", "a".repeat(64)),
                    "timeout": 300,
                }),
                parse_field::<JsonJobConfig>,
            ),
            (
                serde_json::json!({ "image": "ghcr.io/owner/my-image:latest" }),
                parse_field::<JsonNewRunJob>,
            ),
        ];
        let collections: [Collection; 5] = [
            ("entrypoint", MAX_ENTRYPOINT_LEN, list),
            ("cmd", MAX_CMD_LEN, list),
            ("file_paths", MAX_FILE_PATHS_LEN, list),
            ("artifact_paths", MAX_FILE_PATHS_LEN, list),
            ("env", MAX_ENV_LEN, map),
        ];
        for (base, parse) in &types {
            for (field, max, value) in collections {
                let at_cap = value(max);
                assert_eq!(parse(base.clone(), field, &at_cap).unwrap(), at_cap);

                let over = max + 1;
                let err = parse(base.clone(), field, &value(over))
                    .unwrap_err()
                    .to_string();
                assert!(
                    err.contains(&format!("{field} length {over} exceeds maximum {max}")),
                    "{err}"
                );
            }
        }
    }

    // Kills a new job of any size, a limit on each field alone, a sum that leaves out one of the
    // fields or the names or the values of the variables, and a stored job that no longer reads
    // because it is larger than a new one may be.
    #[test]
    fn a_new_job_holds_a_bounded_number_of_bytes_and_a_stored_one_any() {
        const WORDS: usize = 6;
        // Each word of the job has 1 byte, but for a long one.
        let job = |long: usize, bytes: usize| {
            let [image, entrypoint, cmd, name, value, file_path]: [String; WORDS] =
                std::array::from_fn(|word| "x".repeat(if word == long { bytes } else { 1 }));
            serde_json::json!({
                "image": image,
                "entrypoint": [entrypoint],
                "cmd": [cmd],
                "env": { name: value },
                "file_paths": [file_path],
            })
        };
        let rest = MAX_NEW_JOB_BYTES - WORDS + 1;
        for long in 0..WORDS {
            serde_json::from_value::<JsonNewRunJob>(job(long, rest)).unwrap();

            let mut over = job(long, rest + 1);
            let err = serde_json::from_value::<JsonNewRunJob>(over.clone())
                .unwrap_err()
                .to_string();
            assert!(
                err.contains(&format!("{} bytes", MAX_NEW_JOB_BYTES + 1))
                    && err.contains(&format!("maximum {MAX_NEW_JOB_BYTES}")),
                "{long}: {err}"
            );
            over["registry"] = "https://registry.bencher.dev".into();
            over["project"] = ProjectUuid::new().to_string().into();
            over["digest"] = format!("sha256:{}", "0".repeat(64)).into();
            over["timeout"] = 3600.into();
            serde_json::from_value::<JsonJobConfig>(over).unwrap();
        }
    }

    // --- JsonJobConfig build_time / file_size ---

    #[test]
    fn job_config_build_time_round_trip() {
        let json = format!(
            r#"{{"registry":"https://registry.bencher.dev","project":"00000000-0000-0000-0000-000000000000","digest":"sha256:{digest}","timeout":300,"build_time":true}}"#,
            digest = "a".repeat(64),
        );
        let config: JsonJobConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(config.build_time, Some(true));
        assert_eq!(config.file_size, None);

        let serialized = serde_json::to_string(&config).unwrap();
        let re_parsed: JsonJobConfig = serde_json::from_str(&serialized).unwrap();
        assert_eq!(re_parsed.build_time, Some(true));
        assert_eq!(re_parsed.file_size, None);
    }

    #[test]
    fn job_config_file_size_round_trip() {
        let json = format!(
            r#"{{"registry":"https://registry.bencher.dev","project":"00000000-0000-0000-0000-000000000000","digest":"sha256:{digest}","timeout":300,"file_size":true}}"#,
            digest = "a".repeat(64),
        );
        let config: JsonJobConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(config.file_size, Some(true));

        let serialized = serde_json::to_string(&config).unwrap();
        let re_parsed: JsonJobConfig = serde_json::from_str(&serialized).unwrap();
        assert_eq!(re_parsed.file_size, Some(true));
    }

    #[test]
    fn job_config_backwards_compat_no_build_time_or_file_size() {
        let json = format!(
            r#"{{"registry":"https://registry.bencher.dev","project":"00000000-0000-0000-0000-000000000000","digest":"sha256:{digest}","timeout":300}}"#,
            digest = "a".repeat(64),
        );
        let config: JsonJobConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(config.build_time, None);
        assert_eq!(config.file_size, None);
    }

    // Fails if a path declared twice is declared twice, if the repeats count toward the cap, or
    // if the paths lose the order they were first declared in.
    #[test]
    fn a_repeated_artifact_path_is_declared_once() {
        let repeats: Vec<&str> = std::iter::repeat_n("a.bin", MAX_FILE_PATHS_LEN + 1)
            .chain(["b.bin", "a.bin"])
            .collect();
        let paths = serde_json::to_string(&repeats).unwrap();
        let declared = |paths: Option<Vec<ArtifactPath>>| -> Vec<String> {
            paths.unwrap().iter().map(ToString::to_string).collect()
        };

        let job: JsonNewRunJob = serde_json::from_str(&format!(
            r#"{{"image":"ghcr.io/owner/my-image:latest","artifact_paths":{paths}}}"#
        ))
        .unwrap();
        assert_eq!(declared(job.artifact_paths), ["a.bin", "b.bin"]);

        let config = job_config(&format!(r#", "artifact_paths": {paths}"#));
        assert_eq!(declared(config.artifact_paths), ["a.bin", "b.bin"]);
    }

    // --- Backwards compatibility: deserialize known JSON strings ---

    #[test]
    fn backwards_compat_completed_json() {
        let json = r#"{"results":[{"exit_code":0,"stdout":"hello","stderr":"world","output":{"/tmp/f.txt":"data"}}]}"#;
        let output: JsonJobOutput = serde_json::from_str(json).unwrap();
        assert_eq!(output.results.len(), 1);
        assert_eq!(output.results[0].exit_code, 0);
        assert_eq!(output.results[0].stdout.as_deref(), Some("hello"));
        assert_eq!(output.results[0].stderr.as_deref(), Some("world"));
        assert_eq!(
            output.results[0]
                .output
                .as_ref()
                .unwrap()
                .get(Utf8PathBuf::from("/tmp/f.txt").as_path()),
            Some(&"data".to_owned())
        );
        assert!(output.error.is_none());
    }

    // Kills a job of 0 iterations that measures none, and a profile that takes the number of a
    // measured iteration.
    #[test]
    fn the_profile_comes_after_the_last_iteration() {
        for (iter, iterations) in [
            ("", 1),
            (r#", "iter": 0"#, 1),
            (r#", "iter": 1"#, 1),
            (r#", "iter": 3"#, 3),
        ] {
            let config = job_config(iter);
            assert_eq!(config.iterations(), iterations, "{iter}");
            assert_eq!(config.profile_iteration(), None, "{iter}");
            let config = job_config(&format!(r#"{iter}, "profile": true"#));
            assert_eq!(config.profile_iteration(), Some(iterations), "{iter}");
        }
    }

    #[test]
    fn backwards_compat_failed_json() {
        let json = r#"{"results":[{"exit_code":1,"stdout":"out","stderr":"err"}],"error":"something broke"}"#;
        let output: JsonJobOutput = serde_json::from_str(json).unwrap();
        assert_eq!(output.results.len(), 1);
        assert_eq!(output.results[0].exit_code, 1);
        assert_eq!(output.results[0].stdout.as_deref(), Some("out"));
        assert_eq!(output.results[0].stderr.as_deref(), Some("err"));
        assert_eq!(output.error.as_deref(), Some("something broke"));
    }

    #[test]
    fn backwards_compat_empty_results() {
        let json = r#"{"results":[]}"#;
        let output: JsonJobOutput = serde_json::from_str(json).unwrap();
        assert!(output.results.is_empty());
        assert!(output.error.is_none());
    }

    #[test]
    fn backwards_compat_file_only_output() {
        let json =
            r#"{"results":[{"exit_code":0,"output":{"/tmp/results.json":"{\"metric\":42}"}}]}"#;
        let output: JsonJobOutput = serde_json::from_str(json).unwrap();
        assert_eq!(output.results.len(), 1);
        assert_eq!(output.results[0].exit_code, 0);
        assert!(output.results[0].stdout.is_none());
        assert!(output.results[0].stderr.is_none());
        let files = output.results[0].output.as_ref().unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(
            files.get(Utf8PathBuf::from("/tmp/results.json").as_path()),
            Some(&r#"{"metric":42}"#.to_owned())
        );
    }
}

#[cfg(feature = "db")]
mod db {
    use super::JsonJobConfig;

    impl<DB> diesel::serialize::ToSql<diesel::sql_types::Text, DB> for JsonJobConfig
    where
        DB: diesel::backend::Backend,
        for<'a> String: diesel::serialize::ToSql<diesel::sql_types::Text, DB>
            + Into<<DB::BindCollector<'a> as diesel::query_builder::BindCollector<'a, DB>>::Buffer>,
    {
        fn to_sql<'b>(
            &'b self,
            out: &mut diesel::serialize::Output<'b, '_, DB>,
        ) -> diesel::serialize::Result {
            let json = serde_json::to_string(self)?;
            out.set_value(json);
            Ok(diesel::serialize::IsNull::No)
        }
    }

    impl<DB> diesel::deserialize::FromSql<diesel::sql_types::Text, DB> for JsonJobConfig
    where
        DB: diesel::backend::Backend,
        String: diesel::deserialize::FromSql<diesel::sql_types::Text, DB>,
    {
        fn from_sql(bytes: DB::RawValue<'_>) -> diesel::deserialize::Result<Self> {
            let json_str = String::from_sql(bytes)?;
            let config: Self = serde_json::from_str(&json_str)?;
            Ok(config)
        }
    }
}
