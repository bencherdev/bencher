#[cfg(feature = "schema")]
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{artifact::JsonArtifact, branch::JsonBranch, report::ReportUuid};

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
