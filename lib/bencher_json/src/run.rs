use bencher_context::RunContext;
use bencher_valid::{BmfVersion, DateTime, GitHash};
#[cfg(feature = "schema")]
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{
    BranchNameId, ProjectResourceId, TestbedNameId,
    project::{
        branch::JsonUpdateStartPoint,
        report::{JsonReportSettings, JsonReportThresholds, ReportIdempotencyKey},
    },
};

#[cfg(feature = "plus")]
use crate::runner::job::JsonNewRunJob;

#[cfg(feature = "server")]
use crate::{
    JsonNewReport,
    project::{branch::DEFAULT_BRANCH, testbed::DEFAULT_TESTBED},
};

#[derive(Debug, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonNewRun {
    /// Project UUID or slug.
    /// If the project is not provided or does not exist, it will be created at BMF version 1.
    pub project: Option<ProjectResourceId>,
    /// Optional idempotency key for deduplicating run submissions.
    /// If provided, a duplicate submission with the same key within the same project
    /// will return the existing report instead of creating a new one.
    /// While an earlier submission with the same key is still in process, the response has the status 503.
    /// Send the submission again later to get the whole report.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub idempotency_key: Option<ReportIdempotencyKey>,
    /// Branch UUID, slug, or name.
    /// If the branch is not provided or does not exist, it will be created.
    pub branch: Option<BranchNameId>,
    /// Full `git` commit hash.
    /// All reports with the same `git` commit hash will be considered part of the same branch version.
    /// This can be useful for tracking the performance of a specific commit across multiple testbeds.
    pub hash: Option<GitHash>,
    /// The start point for the report branch.
    /// If the branch does not exist, the start point will be used to create a new branch.
    /// If the branch already exists and the start point is not provided, the current branch will be used.
    /// If the branch already exists and the start point provided is different, a new branch head will be created from the new start point.
    /// If a new branch or new branch head is created with a start point,
    /// historical branch versions from the start point branch will be shallow copied over to the new branch.
    /// That is, historical metrics data for the start point branch will appear in queries for the branch.
    /// For example, pull request branches often use their base branch as their start point branch.
    /// If a new branch is created, it is not kept in sync with the start point branch.
    pub start_point: Option<JsonUpdateStartPoint>,
    /// Testbed UUID, slug, or name.
    /// If the testbed is not provided or does not exist, it will be created.
    pub testbed: Option<TestbedNameId>,
    /// When set to `true`, clear the hardware spec from the testbed.
    #[cfg(feature = "plus")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spec_reset: Option<bool>,
    /// Thresholds to use for the branch, testbed, and measures in the report.
    /// If a threshold does not exist, it will be created.
    /// If a threshold exists and the model is different, it will be updated with the new model.
    /// If a measure name or slug is provided, the measure will be created if it does not exist.
    pub thresholds: Option<JsonReportThresholds>,
    /// Start time for the report. Must be an ISO 8601 formatted string.
    pub start_time: DateTime,
    /// End time for the report. Must be an ISO 8601 formatted string.
    pub end_time: DateTime,
    /// Benchmark harness output, or BMF for the `json` adapters, read at the report's BMF version.
    /// Each item is an iteration.
    /// A report stores its first 1,024 iterations, counted after a `fold`, and at most 65,536 rows,
    /// where each metric is 1 row and each threshold that checks it is 1 more.
    /// The rest is skipped with a `metric` report warning.
    pub results: Vec<String>,
    /// The Bencher Metric Format (BMF) version these results are written in.
    /// The accepted versions are 0 or 1.
    /// If no version is specified, then the project's `bmf_version` is used.
    pub bmf_version: Option<BmfVersion>,
    /// Settings for how to handle the results.
    pub settings: Option<JsonReportSettings>,
    /// Context for the report.
    pub context: Option<RunContext>,
    /// Runner job configuration. When present, the run is executed
    /// on a remote bare metal runner instead of locally.
    #[cfg(feature = "plus")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job: Option<JsonNewRunJob>,
}

#[cfg(feature = "server")]
impl From<JsonNewRun> for JsonNewReport {
    fn from(run: JsonNewRun) -> Self {
        let JsonNewRun {
            project: _,
            idempotency_key: _,
            branch,
            hash,
            start_point,
            testbed,
            #[cfg(feature = "plus")]
                spec_reset: _,
            thresholds,
            start_time,
            end_time,
            results,
            bmf_version,
            settings,
            context,
            #[cfg(feature = "plus")]
                job: _,
        } = run;
        let branch = branch
            .or_else(|| {
                context
                    .as_ref()
                    .and_then(|ctx| ctx.branch_ref_name().and_then(|branch| branch.parse().ok()))
            })
            .unwrap_or_else(|| DEFAULT_BRANCH.clone());
        let hash = hash.or_else(|| {
            context
                .as_ref()
                .and_then(|ctx| ctx.branch_hash().and_then(|hash| hash.parse().ok()))
        });
        let testbed = testbed
            .or_else(|| {
                context
                    .as_ref()
                    .and_then(|ctx| ctx.testbed_os().and_then(|testbed| testbed.parse().ok()))
            })
            .unwrap_or_else(|| DEFAULT_TESTBED.clone());
        // TODO eventually there should be a `ReportContext` type
        // this type should include user defined context and system context
        // Some of the Bencher provided context should be filtered out, like the full fingerprint
        Self {
            branch,
            hash,
            start_point,
            testbed,
            thresholds,
            start_time,
            end_time,
            results,
            bmf_version,
            settings,
        }
    }
}
