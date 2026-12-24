use std::fmt;

#[cfg(feature = "schema")]
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Why a job that asked for a profile has none.
#[typeshare::typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonMissingProfile {
    pub reason: MissingProfileReason,
    /// What went wrong, or what to do about it, where there is more to say than the reason
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// The reasons a job that asked for a profile has none.
#[typeshare::typeshare]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum MissingProfileReason {
    /// The project is not claimed, so it stores no artifacts.
    Unclaimed,
    /// Every iteration of the job failed.
    IterationsFailed,
    /// No time was left to take it: the iterations left at most 1 second of the job's timeout, or,
    /// with the time in the queue, 21 seconds or less were left until twice the timeout had passed
    /// since the job was submitted.
    NoTimeLeft,
    /// No runner that takes profiles was free soon enough.
    NoRunner,
    /// The execution that takes the profile failed, or gave none.
    ExecutionFailed,
    /// The upload of the profile failed.
    UploadFailed,
    /// The profile does not fit in the plan's limit on the artifacts of 1 run.
    ArtifactLimit,
    /// A reason this version does not know.
    #[serde(other)]
    Other,
}

impl fmt::Display for JsonMissingProfile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self { reason, error } = self;
        write!(f, "{reason}")?;
        if let Some(error) = error {
            write!(f, ": {error}")?;
        }
        Ok(())
    }
}

impl fmt::Display for MissingProfileReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Unclaimed => "the project is not claimed",
            Self::IterationsFailed => "every iteration failed",
            Self::NoTimeLeft => "the job had no time left to take it",
            Self::NoRunner => "no runner that takes profiles was free soon enough",
            Self::ExecutionFailed => "the run that takes it failed",
            Self::UploadFailed => "its upload failed",
            Self::ArtifactLimit => "it does not fit in the plan's limit on artifacts",
            Self::Other => "the server gave a reason this version does not know",
        })
    }
}

impl From<MissingProfileReason> for JsonMissingProfile {
    fn from(reason: MissingProfileReason) -> Self {
        Self {
            reason,
            error: None,
        }
    }
}
