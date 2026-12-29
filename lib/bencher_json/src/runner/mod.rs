use bencher_valid::{DateTime, ResourceId, ResourceName, RunnerKey};
#[cfg(feature = "schema")]
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::spec::SpecUuid;

pub mod callback;
pub mod counter;
pub mod github;
pub mod health;
pub mod job;
pub mod job_status;
pub mod profile;
pub mod status;
pub mod update;
pub mod websocket;

pub use callback::{
    CALLBACK_JOB_STATUSES, CallbackContext, CallbackError, JobCallbackState, JsonJobCallback,
    JsonNewCallback,
};
pub use counter::{CounterEvent, CounterRing, CounterValue, JsonCounter};
pub use github::{JobGitHubFailure, JobGitHubState, JsonJobGitHub, JsonNewJobGitHub};
pub use health::{
    HealthFindingKind, HealthState, JsonHealthFinding, JsonMdArray, JsonNvmeHealth,
    JsonNvmeHealthLog, JsonRunnerHealth, MAX_HEALTH_ITEMS,
};
pub use job::{
    ArtifactFailureReason, DEFAULT_POLL_TIMEOUT, JOB_WAIT_TIMEOUTS, JobErrorCode, JobUuid,
    JsonClaimJob, JsonClaimedArtifacts, JsonClaimedJob, JsonFailedArtifact, JsonIterationOutput,
    JsonJob, JsonJobConfig, JsonJobOutput, JsonJobs, JsonNewRunJob, MAX_POLL_TIMEOUT,
    MIN_POLL_TIMEOUT, PROFILE_RESULT_SECS,
};
pub use job_status::JobStatus;
pub use profile::{JsonMissingProfile, MissingProfileReason};
pub use status::{JsonRunnerStatus, RunnerAvailability};
pub use update::{DEFAULT_CANARY_BASE_URL, canary_artifact, canary_url};
pub use websocket::{
    CloseReason, JsonPaused, JsonReady, JsonRunnerMetadata, MAX_PAUSE_REASONS,
    MAX_REPORT_STRING_LEN, MdSyncAction, PauseReason, RunnerMessage, ServerMessage,
};

crate::typed_uuid::typed_uuid!(RunnerUuid);
crate::typed_slug::typed_slug!(RunnerSlug, ResourceName);

/// A runner UUID or slug.
#[typeshare::typeshare]
pub type RunnerResourceId = ResourceId<RunnerUuid, RunnerSlug>;

/// A benchmark runner
#[typeshare::typeshare]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonRunner {
    pub uuid: RunnerUuid,
    pub name: ResourceName,
    pub slug: RunnerSlug,
    pub specs: Vec<SpecUuid>,
    pub archived: Option<DateTime>,
    pub last_heartbeat: Option<DateTime>,
    /// The runner's status, absent until it first sends `Ready` or `Paused`
    pub status: Option<JsonRunnerStatus>,
    pub created: DateTime,
    pub modified: DateTime,
}

/// List of runners
#[typeshare::typeshare]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonRunners(pub Vec<JsonRunner>);

crate::from_vec!(JsonRunners[JsonRunner]);

/// Create a new runner
#[typeshare::typeshare]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonNewRunner {
    /// The name of the runner.
    pub name: ResourceName,
    /// The preferred slug for the runner.
    /// If not provided, the slug will be generated from the name.
    pub slug: Option<RunnerSlug>,
}

/// Runner key response (returned on create or rotate)
#[typeshare::typeshare]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonRunnerKey {
    pub uuid: RunnerUuid,
    /// The runner key. Only shown once - store it securely!
    pub key: RunnerKey,
}

/// Update a runner
#[typeshare::typeshare]
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonUpdateRunner {
    /// The new name for the runner.
    pub name: Option<ResourceName>,
    /// The new slug for the runner.
    pub slug: Option<RunnerSlug>,
    /// Set whether the runner is archived.
    pub archived: Option<bool>,
}
