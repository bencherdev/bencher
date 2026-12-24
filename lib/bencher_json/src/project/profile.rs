#[cfg(feature = "schema")]
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{artifact::JsonArtifact, branch::JsonBranch, head::JsonVersion, report::ReportUuid};

/// The profile that Bencher took of a report's job, and the earlier one to compare it with.
#[typeshare::typeshare]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonReportProfile {
    pub artifact: JsonArtifact,
    /// The profile to compare it with, absent when there is none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<Box<JsonBaseProfile>>,
    /// Why there is no base, absent when there is one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub missing_base: Option<MissingBaseReason>,
}

/// The newest earlier profile of the same image repository and command, on the same testbed and
/// spec.
///
/// On a branch with a start point, the newest at or before it; on a branch with none, the newest
/// before the report.
#[typeshare::typeshare]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonBaseProfile {
    pub artifact: JsonArtifact,
    /// The report that holds it.
    pub report: ReportUuid,
    /// The branch of that report, at the report's version.
    pub branch: JsonBranch,
}

/// The reasons a profile has no base.
#[typeshare::typeshare]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum MissingBaseReason {
    /// The branch has a start point, and there is no such profile at or before it.
    NoneAtStartPoint,
    /// The branch has no start point, and there is no such profile on it before the report.
    NoneBefore,
    /// Every such profile that the search read was evicted.
    Evicted,
    /// Another reason, such as a search that ended before it read every profile.
    #[serde(other)]
    Other,
}

/// The profiles that Bencher took on the two sides of a changepoint's step.
///
/// Both are of jobs that report the changepoint's line, with the same image repository and command.
/// Each is the nearest to the step, and no other changepoint on the line is between them.
#[typeshare::typeshare]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonChangepointProfile {
    /// The newest profile before the step, absent when there is none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<Box<JsonStepProfile>>,
    /// Why there is no profile before the step, absent when there is one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub missing_before: Option<MissingStepProfileReason>,
    /// The oldest profile from the step on, absent when there is none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<Box<JsonStepProfile>>,
    /// Why there is no profile from the step on, absent when there is one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub missing_after: Option<MissingStepProfileReason>,
}

/// A profile on one side of a changepoint's step.
#[typeshare::typeshare]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonStepProfile {
    pub artifact: JsonArtifact,
    /// The report that holds it.
    pub report: ReportUuid,
    /// The version of that report.
    pub version: JsonVersion,
}

/// The reasons a side of a changepoint's step has no profile.
#[typeshare::typeshare]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum MissingStepProfileReason {
    /// Bencher took none of this image and command between this step and the next changepoint on
    /// that side.
    NeverTaken,
    /// Every such profile that the search read was evicted.
    Evicted,
    /// Another reason, such as a search that ended before it read every profile.
    #[serde(other)]
    Other,
}
