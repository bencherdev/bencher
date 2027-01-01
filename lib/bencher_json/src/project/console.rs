//! What the console reads to draw its pages.
//!
//! These shapes are unpublished: they follow the console and change with it.
//! Dimensions and threshold models appear once per response in tables, and lines
//! refer to them by index. Points are columns aligned to one shared x.

use std::collections::BTreeMap;

use bencher_valid::{
    BenchmarkName, BmfVersion, Boundary, BranchName, CommitTitle, DateTimeMillis, GitHash,
    MetricName, ModelTest, ResourceName, SampleSize, Scale, Window,
};
#[cfg(feature = "schema")]
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use url::Url;

#[cfg(feature = "plus")]
use bencher_valid::{Architecture, Cpu, DateTime, Disk, Memory, OperatingSystem};

use crate::{
    AlertUuid, BenchmarkSlug, BenchmarkUuid, BranchNameId, BranchSlug, BranchUuid, FormulaBinding,
    HeadUuid, JsonFormula, JsonNewFormula, JsonPerfQuery, MAX_METRIC_NAMES, MeasureBetter,
    MeasureSlug, MeasureUuid, ModelUuid, ParameterSet, ProjectSlug, ReportUuid, TestbedNameId,
    TestbedSlug, TestbedUuid, ThresholdUuid, VariantUuid, VersionUuid,
    urlencoded::{UrlEncodedError, from_urlencoded, from_urlencoded_list},
};
#[cfg(feature = "plus")]
use crate::{ChangepointUuid, JobStatus, JsonArtifact, SpecSlug, SpecUuid};

use super::{
    alert::AlertStatus,
    boundary::BoundaryLimit,
    head::{JsonVersion, VersionNumber},
    perf::{JsonPerfQueryParams, perf_query},
    plot::{JsonPlot, PlotUuid},
    report::{
        Adapter, Iteration, JsonReportAlertsCounts, JsonReportWarning, ParseOutcome, ReportAlerts,
    },
};
#[cfg(feature = "plus")]
use super::{
    changepoint::{ChangepointStatus, JsonChangepoint, UpdateChangepointStatus},
    profile::JsonReportProfile,
};

/// How many lines a report page returns when the request does not say.
pub const DEFAULT_CONSOLE_LINES_PER_PAGE: u8 = 32;

/// The most reports a report page's history reaches back over: the newest are
/// kept, and the window's start moves up to the oldest of them.
pub const MAX_CONSOLE_HISTORY_REPORTS: usize = 256;

/// The longest window a report page asks for in days.
pub const MAX_CONSOLE_WINDOW_DAYS: u16 = 366;

/// The size a line's history is thinned to when the request does not say.
pub const DEFAULT_CONSOLE_HISTORY_POINTS: u16 = 64;

/// The largest size a request may ask a line's history to be thinned to.
pub const MAX_CONSOLE_HISTORY_POINTS: u16 = 256;

#[derive(Debug, Clone, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonConsoleReportQueryParams {
    /// The start of the history window, in milliseconds.
    /// The window ends with the report, and a start after the report is the report's.
    /// Defaults to four weeks before the report.
    pub start_time: Option<DateTimeMillis>,
    /// The history window in whole days before the report's start, from 1 to 366,
    /// instead of a `start_time`.
    pub window: Option<u16>,
    /// Only the lines whose benchmark name, variant parameters, measure name, or
    /// metric name contain this text, ignoring case.
    pub search: Option<String>,
    /// Only the lines of this measure.
    pub measure: Option<MeasureUuid>,
    /// Only the lines of this metric name.
    pub metric: Option<MetricName>,
    /// Only the lines whose variant carries every key and value of this JSON
    /// parameter set.
    pub parameters: Option<String>,
    /// The size to thin each line's history to, from 2 to 256.
    /// A longer history keeps the lowest and highest value of each stretch of it,
    /// plus every alerting point and the report's own point, which can take it past
    /// this size.
    /// Defaults to 64.
    pub points: Option<u16>,
    /// How to group the lines.
    pub group: Option<ConsoleLineGroup>,
    /// How to order the lines inside each group.
    pub sort: Option<ConsoleLineSort>,
    /// The page of lines to return, starting at 1.
    pub page: Option<u32>,
    /// The number of lines per page. Zero returns no lines, only the report and
    /// its counts.
    pub per_page: Option<u8>,
}

#[typeshare::typeshare]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum ConsoleLineGroup {
    #[default]
    Benchmark,
    Measure,
}

#[typeshare::typeshare]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum ConsoleLineSort {
    /// Groups with an alert first, and inside a group alerting lines first,
    /// then by benchmark, variant parameters, measure, and metric name.
    #[default]
    Name,
    /// Groups and lines by their delta toward the side their threshold guards,
    /// worst first, with lines that no threshold checked last.
    Delta,
}

/// One report as the console's report page draws it: its identity, and one page
/// of its lines in drawing order, each with its history over the window that ends
/// at the report.
#[typeshare::typeshare]
#[derive(Debug, Clone, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonConsoleReport {
    pub uuid: ReportUuid,
    pub branch: JsonConsoleReportBranch,
    pub testbed: JsonConsoleTestbed,
    pub version: JsonVersion,
    /// The title of the version's commit, once GitHub has given it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<CommitTitle>,
    pub start_time: DateTimeMillis,
    pub end_time: DateTimeMillis,
    /// The BMF version the report's results were read at.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bmf_version: Option<BmfVersion>,
    pub adapter: Adapter,
    /// The leaf adapter that parsed a version 1 report's results.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_adapter: Option<Adapter>,
    /// How the report's results parsed, once they are processed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parse_outcome: Option<ParseOutcome>,
    pub counts: JsonConsoleReportCounts,
    /// Whether the report has more metrics than one request reads. The counts, the groups, and
    /// the lines are then those of its last iterations. Absent when every metric is read.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub cut: bool,
    /// Its runner job, until the job's results are in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job: Option<JsonConsoleJob>,
    /// The spec its runner job ran on.
    #[cfg(feature = "plus")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spec: Option<JsonConsoleSpec>,
    /// The run the report belongs to, on the first page only, and absent when
    /// the runs list leaves the run out: every one of its reports is on an
    /// archived branch or testbed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<JsonConsoleReportRun>,
    /// What the report skipped or ignored, by resource and action, on the first
    /// page only, and absent when it has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warnings: Option<Vec<JsonReportWarning>>,
    /// The output files stored with the report, evicted ones included, on the first page only,
    /// and absent when it has none.
    #[cfg(feature = "plus")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifacts: Option<Vec<JsonArtifact>>,
    /// The profile that Bencher took of the report's job, with the one to compare it with, on the
    /// first page only, and absent when it took none.
    #[cfg(feature = "plus")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<JsonReportProfile>,
    /// Whether the server runs changepoint models. A server without Bencher Plus only stores them.
    #[cfg(feature = "plus")]
    #[serde(default)]
    pub changepoint_models: bool,
    /// The history window, which ends at this report.
    pub window: JsonConsoleWindow,
    /// The number of lines in the report that match the search and filters.
    pub total: u32,
    /// Every group of those lines in drawing order, on the first page only.
    pub groups: Vec<JsonConsoleLineGroup>,
    /// The page of lines, in drawing order.
    pub lines: Vec<JsonConsoleReportLine>,
    pub points: JsonConsolePoints,
    pub reports: Vec<JsonConsolePointReport>,
    pub benchmarks: Vec<JsonConsoleBenchmark>,
    pub variants: Vec<JsonConsoleVariant>,
    pub measures: Vec<JsonConsoleMeasure>,
    pub models: Vec<JsonConsoleModel>,
}

#[typeshare::typeshare]
#[derive(Debug, Clone, Copy, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonConsoleReportCounts {
    pub benchmarks: u32,
    pub variants: u32,
    pub measures: u32,
    /// The distinct metric names of the report's lines.
    pub metrics: u32,
    /// The most iterations any of the report's lines ran.
    pub iterations: u32,
    pub alerts: JsonReportAlertsCounts,
}

/// Where a runner job's report stands until its results are in. A report its own
/// CI job posted has no job.
#[typeshare::typeshare]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum ConsoleJobStatus {
    /// Waiting for a runner.
    Queued,
    /// On a runner, or ran and its results not yet processed.
    Running,
    Failed,
    Canceled,
}

/// A runner job whose report is not finished, with the times its status shows.
#[typeshare::typeshare]
#[derive(Debug, Clone, Copy, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonConsoleJob {
    pub status: ConsoleJobStatus,
    /// When it was submitted.
    pub created: DateTimeMillis,
    /// When a runner started it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started: Option<DateTimeMillis>,
    /// When it ended.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completed: Option<DateTimeMillis>,
}

#[cfg(feature = "plus")]
impl JsonConsoleJob {
    /// A runner job as the console shows it, or none once its results are in.
    pub fn unfinished(
        status: JobStatus,
        created: DateTime,
        started: Option<DateTime>,
        completed: Option<DateTime>,
    ) -> Option<Self> {
        let status = match status {
            JobStatus::Pending | JobStatus::Claimed => ConsoleJobStatus::Queued,
            // A job whose runner went quiet still takes its results until its deadline cancels it.
            JobStatus::Running | JobStatus::Completed | JobStatus::Unknown => {
                ConsoleJobStatus::Running
            },
            JobStatus::Failed => ConsoleJobStatus::Failed,
            JobStatus::Canceled => ConsoleJobStatus::Canceled,
            JobStatus::Processed => return None,
        };
        Some(Self {
            status,
            created: created.into(),
            started: started.map(Into::into),
            completed: completed.map(Into::into),
        })
    }
}

/// A run's reports whose runner jobs are not finished, by status.
#[typeshare::typeshare]
#[derive(Debug, Clone, Copy, Default, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonConsoleRunJobs {
    pub queued: u32,
    pub running: u32,
    pub failed: u32,
    pub canceled: u32,
    /// While any is queued or running, the earliest of their starts, taking the
    /// submission of one not yet started.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since: Option<DateTimeMillis>,
}

/// The spec a runner job ran on.
#[cfg(feature = "plus")]
#[typeshare::typeshare]
#[derive(Debug, Clone, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonConsoleSpec {
    pub name: ResourceName,
    pub slug: SpecSlug,
    pub os: OperatingSystem,
    pub architecture: Architecture,
    pub cpu: Cpu,
    pub memory: Memory,
    pub disk: Disk,
}

/// A report's run: the reports with its version that the run page lists.
#[typeshare::typeshare]
#[derive(Debug, Clone, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonConsoleReportRun {
    /// The run's version.
    pub uuid: VersionUuid,
    /// The report's place in the run by start, from 1, absent when the run
    /// leaves the report out: it is on an archived testbed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order: Option<u32>,
    /// Every report in the run.
    pub total: u32,
    /// The run's report that started before this one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous: Option<JsonConsoleRunReportLink>,
    /// The run's report that started after this one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next: Option<JsonConsoleRunReportLink>,
}

/// A report of a run, with what a Previous or Next control through the run shows.
#[typeshare::typeshare]
#[derive(Debug, Clone, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonConsoleRunReportLink {
    pub uuid: ReportUuid,
    /// Its place in the run by start, from 1.
    pub order: u32,
    pub testbed: ResourceName,
    pub start_time: DateTimeMillis,
}

/// A report, with what a link to it shows: the report that raised an alert.
#[typeshare::typeshare]
#[derive(Debug, Clone, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonConsoleReportLink {
    pub uuid: ReportUuid,
    pub start_time: DateTimeMillis,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hash: Option<GitHash>,
    pub adapter: Adapter,
}

/// The window a response read, after any clamp.
#[typeshare::typeshare]
#[derive(Debug, Clone, Copy, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonConsoleWindow {
    pub start_time: DateTimeMillis,
    pub end_time: DateTimeMillis,
    /// Whether the requested start was moved later: a report's history holds a
    /// bounded number of reports, and an unauthenticated plot reads at most
    /// three months.
    pub clamped: bool,
    /// Whether the lines may leave out points of the window, since one request reads a limited
    /// number of them and looks for them in a limited number of reports. The points that a line has
    /// are its newest. Absent when no point is left out.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub cut: bool,
}

/// A group of lines and its totals, which hold whichever page is loaded.
#[typeshare::typeshare]
#[derive(Debug, Clone, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonConsoleLineGroup {
    /// The group's benchmark or measure, an index into `benchmarks` or `measures`.
    pub key: u32,
    pub lines: u32,
    pub variants: u32,
    /// The number of its lines that alerted.
    pub alerts: u32,
    /// A benchmark group's measures in name order, indices into `measures`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub measures: Option<Vec<u32>>,
}

/// One line of a report: one metric name of one measure of one variant.
#[typeshare::typeshare]
#[derive(Debug, Clone, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonConsoleReportLine {
    /// An index into `benchmarks`.
    pub benchmark: u32,
    /// An index into `variants`.
    pub variant: u32,
    /// An index into `measures`.
    pub measure: u32,
    pub metric: MetricName,
    /// The value in this report.
    pub value: f64,
    /// The iteration the value is from: the one that alerted, and otherwise the last.
    /// Absent when it is the first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub iteration: Option<Iteration>,
    /// How many iterations of the report the line ran, absent when one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub iterations: Option<u32>,
    /// The model of the threshold that checked the value, an index into `models`.
    /// Absent when no threshold checked it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<u32>,
    /// The changepoint model that watches the line now, an index into `models`, the first by
    /// threshold UUID when several do.
    /// Absent when a threshold checked the line, when no changepoint model watches it, or when
    /// the lines' branches and testbeds have more thresholds, or filters of more keys, than one
    /// request reads.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changepoint_model: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub baseline: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lower_limit: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upper_limit: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alert: Option<JsonConsoleAlert>,
    /// The line over the window, aligned to `points`.
    pub history: JsonConsoleSeries,
    /// The line's active and dismissed changepoints on a version it has a point at in its
    /// history, in version order.
    #[cfg(feature = "plus")]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changepoints: Vec<JsonConsoleLineChangepoint>,
}

#[typeshare::typeshare]
#[derive(Debug, Clone, Copy, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonConsoleAlert {
    pub uuid: AlertUuid,
    pub limit: BoundaryLimit,
    pub status: AlertStatus,
}

/// The shared x of every series in a response: one point per report and
/// iteration, in report order.
#[typeshare::typeshare]
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonConsolePoints {
    /// The report start time of each point, in milliseconds.
    pub x: Vec<DateTimeMillis>,
    /// The report of each point, an index into `reports`.
    pub report: Vec<u32>,
    /// The iteration of each point, absent when every point is the first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub iteration: Option<Vec<Iteration>>,
}

#[typeshare::typeshare]
#[derive(Debug, Clone, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonConsolePointReport {
    pub uuid: ReportUuid,
    pub version: VersionNumber,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hash: Option<GitHash>,
    /// The title of the hash's commit, once GitHub has given it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<CommitTitle>,
}

/// One line's values, aligned to `points` with null where the line has no
/// point, or, for a thinned line, one per position in `index`.
#[typeshare::typeshare]
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonConsoleSeries {
    /// The position in `points` of each value, present only when the line was
    /// thinned.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub index: Option<Vec<u32>>,
    #[typeshare(typescript(type = "(number | null)[]"))]
    pub y: Vec<Option<f64>>,
    /// The baseline each point was compared with: by the threshold the line follows,
    /// or where it has none, by a threshold on another branch with the same dimensions.
    /// Absent when there is none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[typeshare(typescript(type = "(number | null)[]"))]
    pub baseline: Option<Vec<Option<f64>>>,
    /// Absent when there is no lower limit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[typeshare(typescript(type = "(number | null)[]"))]
    pub lower: Option<Vec<Option<f64>>>,
    /// Absent when there is no upper limit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[typeshare(typescript(type = "(number | null)[]"))]
    pub upper: Option<Vec<Option<f64>>>,
    /// The points that alerted, in point order.
    pub alerts: Vec<JsonConsoleAlertPoint>,
}

#[typeshare::typeshare]
#[derive(Debug, Clone, Copy, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonConsoleAlertPoint {
    /// A position in the series' columns.
    pub index: u32,
    pub uuid: AlertUuid,
    pub limit: BoundaryLimit,
    pub status: AlertStatus,
}

#[typeshare::typeshare]
#[derive(Debug, Clone, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonConsoleBranch {
    pub uuid: BranchUuid,
    pub name: BranchName,
    pub slug: BranchSlug,
    /// The head the lines come from: a report's own, or the one a plot read.
    pub head: HeadUuid,
}

/// The branch of the console's report page.
#[typeshare::typeshare]
#[derive(Debug, Clone, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonConsoleReportBranch {
    pub uuid: BranchUuid,
    pub name: BranchName,
    pub slug: BranchSlug,
    /// The report's own head, which the branch may have replaced since.
    pub head: HeadUuid,
    /// The name of the branch that this branch's current head started from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_point: Option<BranchName>,
}

#[typeshare::typeshare]
#[derive(Debug, Clone, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonConsoleTestbed {
    pub uuid: TestbedUuid,
    pub name: ResourceName,
    pub slug: TestbedSlug,
    /// The spec a plot read this testbed's runs on, when the query named one.
    #[cfg(feature = "plus")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spec: Option<SpecUuid>,
}

#[typeshare::typeshare]
#[derive(Debug, Clone, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonConsoleBenchmark {
    pub uuid: BenchmarkUuid,
    pub name: BenchmarkName,
    pub slug: BenchmarkSlug,
}

#[typeshare::typeshare]
#[derive(Debug, Clone, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonConsoleVariant {
    pub uuid: VariantUuid,
    /// An index into `benchmarks`.
    pub benchmark: u32,
    pub parameters: ParameterSet,
}

#[typeshare::typeshare]
#[derive(Debug, Clone, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonConsoleMeasure {
    pub uuid: MeasureUuid,
    pub name: ResourceName,
    pub slug: MeasureSlug,
    pub units: ResourceName,
    /// Which direction of the measure's values is better, absent when it is unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub better: Option<MeasureBetter>,
    /// The units the measure's values print in besides its own, or `[]` when there are none.
    /// An older server sends no scale, which reads as the default for the units.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scale: Option<Scale>,
}

/// A threshold model, which the line or series it checked refers to by index.
#[typeshare::typeshare]
#[derive(Debug, Clone, Copy, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonConsoleModel {
    pub uuid: ModelUuid,
    pub threshold: ThresholdUuid,
    pub test: ModelTest,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_sample_size: Option<SampleSize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_sample_size: Option<SampleSize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window: Option<Window>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lower_boundary: Option<Boundary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upper_boundary: Option<Boundary>,
}

/// How many alerts a page of alerts holds when the request does not say.
pub const DEFAULT_CONSOLE_ALERTS_PER_PAGE: u8 = 32;

/// The most alerts a page of alerts holds.
pub const MAX_CONSOLE_ALERTS_PER_PAGE: u8 = 64;

#[derive(Debug, Clone, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonConsoleAlertsQueryParams {
    /// The alerts to list by their status now.
    /// Defaults to `active`.
    pub status: Option<ConsoleAlertStatus>,
    /// A comma separated list of the branch UUIDs the alerts were raised on.
    pub branches: Option<String>,
    /// A comma separated list of the testbed UUIDs the alerts were raised on.
    pub testbeds: Option<String>,
    /// A comma separated list of the measure UUIDs the alerts were raised on.
    pub measures: Option<String>,
    /// A comma separated list of the threshold UUIDs that raised the alerts.
    pub thresholds: Option<String>,
    /// A comma separated list of the report UUIDs that raised the alerts.
    pub reports: Option<String>,
    /// The earliest time an alert was raised, in milliseconds, inclusive.
    pub start_time: Option<DateTimeMillis>,
    /// The latest time an alert was raised, in milliseconds.
    /// Times are kept to the second, so an alert of a second that ends after this time is
    /// left out.
    pub end_time: Option<DateTimeMillis>,
    /// Each alert's history window in whole days before its report's start, from 1 to 366.
    /// Defaults to four weeks.
    pub window: Option<u16>,
    /// The size to thin each alert's history to, from 2 to 256, as a report's lines are.
    /// Defaults to 64.
    pub points: Option<u16>,
    /// The page of alerts to return, starting at 1.
    pub page: Option<u32>,
    /// The number of alerts to skip before the page, in place of `page`, for a list whose
    /// alerts leave it as their status changes.
    pub offset: Option<u32>,
    /// The number of alerts per page, at most 64. Zero returns only the counts.
    pub per_page: Option<u8>,
}

#[typeshare::typeshare]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum ConsoleAlertStatus {
    #[default]
    Active,
    /// Dismissed or silenced.
    Dismissed,
    All,
}

/// A page of a project's alerts, grouped by the report that raised them, newest
/// report first.
#[typeshare::typeshare]
#[derive(Debug, Clone, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonConsoleAlerts {
    /// The number of alerts that match the filters and the status, over every page.
    pub total: u32,
    /// The number of alerts that match the filters, by their status now, whatever
    /// status the request asked for.
    pub counts: JsonConsoleAlertsCounts,
    /// When the API read the alerts. Dismiss all takes it as the end of its window, so it
    /// changes no alert raised after the list was read.
    pub read_time: DateTimeMillis,
    pub groups: Vec<JsonConsoleAlertGroup>,
    /// The reports of every group's points.
    pub reports: Vec<JsonConsolePointReport>,
    pub branches: Vec<JsonConsoleBranch>,
    pub testbeds: Vec<JsonConsoleTestbed>,
    pub benchmarks: Vec<JsonConsoleBenchmark>,
    pub variants: Vec<JsonConsoleVariant>,
    pub measures: Vec<JsonConsoleMeasure>,
    pub models: Vec<JsonConsoleModel>,
}

#[typeshare::typeshare]
#[derive(Debug, Clone, Copy, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonConsoleAlertsCounts {
    pub active: u32,
    pub dismissed: u32,
    pub silenced: u32,
}

/// The alerts on a page that one report raised, each with its history over a
/// window that ends at the report.
#[typeshare::typeshare]
#[derive(Debug, Clone, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonConsoleAlertGroup {
    /// The report that raised the alerts.
    pub uuid: ReportUuid,
    /// The report's place in its run by start, from 1, in a run's alerts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order: Option<u32>,
    /// An index into `branches`.
    pub branch: u32,
    /// An index into `testbeds`.
    pub testbed: u32,
    pub version: JsonVersion,
    pub start_time: DateTimeMillis,
    pub end_time: DateTimeMillis,
    /// When the API took the report.
    pub created: DateTimeMillis,
    pub adapter: Adapter,
    /// The number of the report's alerts that match the filters and the status,
    /// over every page.
    pub total: u32,
    /// The history window, which ends at the report.
    pub window: JsonConsoleWindow,
    /// The shared x of the group's histories, whose reports index into `reports`.
    pub points: JsonConsolePoints,
    /// The group's alerts on this page, in the order the report's lines are drawn.
    pub alerts: Vec<JsonConsoleAlertLine>,
}

/// An alert as the line it raised on, the way the report draws that line.
#[typeshare::typeshare]
#[derive(Debug, Clone, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonConsoleAlertLine {
    /// The line, following the threshold that raised the alert.
    pub line: JsonConsoleReportLine,
    /// When the alert last changed status, or was raised.
    pub modified: DateTimeMillis,
}

/// One alert as the console's alert page draws it: the alert, the report that
/// raised it, and its line over the window that ends at the report.
#[typeshare::typeshare]
#[derive(Debug, Clone, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonConsoleAlertDetail {
    pub uuid: AlertUuid,
    pub limit: BoundaryLimit,
    pub status: AlertStatus,
    /// When the alert was raised: when its report was created, or for a job's report, when the
    /// job's results were complete.
    pub created: DateTimeMillis,
    /// When the alert last changed status, or was raised.
    pub modified: DateTimeMillis,
    /// The report that raised the alert.
    pub report: JsonConsoleReportLink,
    /// The value that alerted.
    pub value: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub baseline: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lower_limit: Option<f64>,
    /// The level the lower side was tested at, where its report's family corrected it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lower_level: Option<Boundary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upper_limit: Option<f64>,
    /// The level the upper side was tested at, where its report's family corrected it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upper_level: Option<Boundary>,
    /// The line the alert raised on over the window that ends at the report,
    /// following the threshold that raised the alert: its one line names the
    /// branch, testbed, benchmark, variant, measure, and the threshold's model.
    pub perf: JsonConsolePerf,
}

/// How many changepoints a page of changepoints holds when the request does not say.
#[cfg(feature = "plus")]
pub const DEFAULT_CONSOLE_CHANGEPOINTS_PER_PAGE: u8 = 32;

/// The most changepoints a page of changepoints holds.
#[cfg(feature = "plus")]
pub const MAX_CONSOLE_CHANGEPOINTS_PER_PAGE: u8 = 64;

#[cfg(feature = "plus")]
#[derive(Debug, Clone, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonConsoleChangepointsQueryParams {
    /// The changepoints to list by their status now.
    /// Defaults to `active`.
    pub status: Option<ChangepointStatus>,
    /// The branch the changepoints are on.
    pub branch: Option<BranchUuid>,
    /// The testbed the changepoints are on.
    pub testbed: Option<TestbedUuid>,
    /// The measure the changepoints are on.
    pub measure: Option<MeasureUuid>,
    /// The version the changepoints are at.
    pub version: Option<VersionUuid>,
    /// The number of changepoints to skip before the page, for a list whose changepoints leave
    /// it as their status changes.
    pub offset: Option<u32>,
    /// The number of changepoints per page, at most 64. Zero returns only the counts.
    pub per_page: Option<u8>,
}

/// A page of a project's changepoints, the last confirmed first. A changepoint that a newer
/// one supersedes is not listed apart: its successor's page shows it.
#[cfg(feature = "plus")]
#[typeshare::typeshare]
#[derive(Debug, Clone, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonConsoleChangepoints {
    /// The number of changepoints that match the filters and the status, over every page.
    pub total: u32,
    /// The number of changepoints that match the filters, by their status now, whatever
    /// status the request asked for.
    pub counts: JsonConsoleChangepointsCounts,
    /// When the API read the changepoints. Dismiss all takes it as the end of its window, so
    /// it changes no changepoint confirmed or changed after the list was read.
    pub read_time: DateTimeMillis,
    /// The version the list is filtered to, when the filter names one of the project's versions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<JsonVersion>,
    pub changepoints: Vec<JsonConsoleChangepoint>,
}

#[cfg(feature = "plus")]
#[typeshare::typeshare]
#[derive(Debug, Clone, Copy, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonConsoleChangepointsCounts {
    pub active: u32,
    pub dismissed: u32,
    pub silenced: u32,
    pub withdrawn: u32,
}

/// A changepoint, with when the scan that confirmed it ran.
#[cfg(feature = "plus")]
#[typeshare::typeshare]
#[derive(Debug, Clone, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonConsoleChangepoint {
    pub changepoint: JsonChangepoint,
    pub confirmed: DateTimeMillis,
}

/// One changepoint as the console's changepoint page draws it: the changepoint with its scans,
/// the changepoints it supersedes, the one that supersedes it, and its line around its version.
#[cfg(feature = "plus")]
#[typeshare::typeshare]
#[derive(Debug, Clone, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonConsoleChangepointDetail {
    pub changepoint: JsonConsoleChangepoint,
    /// The withdrawn changepoints this one supersedes, newest first: the one it names, the one
    /// that one names, and on, at most 64.
    pub supersedes: Vec<JsonConsoleChangepoint>,
    /// The changepoint that supersedes this one, once it is withdrawn and its step moved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub superseded_by: Option<JsonConsoleChangepoint>,
    /// The line from four weeks before the version's first report on it to four weeks after,
    /// or to when the API read it if that is sooner: its one line names the branch, testbed,
    /// benchmark, variant, and measure.
    pub perf: JsonConsolePerf,
}

/// The most changepoints a changepoint's page lists as the ones it supersedes.
#[cfg(feature = "plus")]
pub const MAX_CONSOLE_SUPERSEDED: usize = 64;

/// A status change for many changepoints at once, selected by a filter.
///
/// Only an active or a dismissed changepoint changes, and one already in the new status is
/// left as it is.
#[cfg(feature = "plus")]
#[typeshare::typeshare]
#[derive(Debug, Clone, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonUpdateChangepoints {
    /// The new status of the changepoints.
    pub status: UpdateChangepointStatus,
    /// Change every changepoint that matches.
    pub filter: JsonChangepointsFilter,
}

/// The changepoints that match every given field.
#[cfg(feature = "plus")]
#[typeshare::typeshare]
#[derive(Debug, Clone, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonChangepointsFilter {
    /// The current status of the changepoints.
    #[serde(default)]
    pub status: Option<UpdateChangepointStatus>,
    /// The branch the changepoints are on.
    #[serde(default)]
    pub branch: Option<BranchUuid>,
    /// The testbed the changepoints are on.
    #[serde(default)]
    pub testbed: Option<TestbedUuid>,
    /// The measure the changepoints are on.
    #[serde(default)]
    pub measure: Option<MeasureUuid>,
    /// The version the changepoints are at.
    #[serde(default)]
    pub version: Option<VersionUuid>,
    /// The latest time a changepoint was confirmed or last changed status, in milliseconds.
    /// Times are kept to the second, so a changepoint of a second that ends after this time is
    /// left out.
    #[serde(default)]
    pub end_time: Option<DateTimeMillis>,
}

#[cfg(feature = "plus")]
#[typeshare::typeshare]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonUpdatedChangepoints {
    /// The number of changepoints whose status changed.
    pub changed: u32,
}

/// The most lines a plot draws.
pub const MAX_CONSOLE_PLOT_LINES: usize = 64;

/// The plot query: the perf query's boxes, the formulas, and the metric names to draw.
///
/// `F` is how the formulas arrive: text in a query string, and the formulas themselves in JSON.
#[derive(Debug, Clone, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonConsolePerfQueryParams<F = String> {
    /// A comma separated list of branch UUIDs to query.
    /// Only the first 8 branches are queried.
    pub branches: String,
    /// An optional comma separated list of branch head UUIDs.
    /// To not specify a particular branch head leave an empty entry in the list.
    pub heads: Option<String>,
    /// A comma separated list of testbed UUIDs to query.
    /// Only the first 8 testbeds are queried.
    pub testbeds: String,
    /// An optional comma separated list of testbed spec UUIDs.
    /// To not specify a particular testbed spec leave an empty entry in the list.
    pub specs: Option<String>,
    /// A comma separated list of benchmark UUIDs to query.
    /// Only the first 8 benchmarks are queried.
    pub benchmarks: String,
    /// An optional comma separated list of URL encoded parameters to filter on.
    /// A variant is queried when at least one of them is a subset of its parameters.
    /// Only the first 8 are read.
    pub parameters: Option<String>,
    /// A comma separated list of measure UUIDs to query.
    /// Only the first 8 measures are queried.
    /// Required without `formulas`.
    pub measures: Option<String>,
    /// The formulas to draw after `measures`, such as `1e9 / latency` in `operations / second (ops/s)`.
    /// A formula that is only a measure draws its lines, and any other draws lines calculated from
    /// the metrics of each report.
    /// Together with `measures`, at most 8 different ones that read at most 8 measures.
    /// In a URL, a comma separated list of URL encoded JSON objects.
    pub formulas: Option<F>,
    /// An optional comma separated list of URL encoded metric names to draw.
    /// Leaving this off draws each branch, testbed, variant, and measure with every
    /// metric name it reported in the window.
    /// Only the first 32 are read.
    pub metrics: Option<String>,
    /// The start of the window in milliseconds.
    /// Defaults to four weeks before its end.
    pub start_time: Option<DateTimeMillis>,
    /// The end of the window in milliseconds.
    /// Defaults to now.
    pub end_time: Option<DateTimeMillis>,
}

/// The validated plot query.
///
/// A formula is a [`JsonFormula`] once its variables are bound, and each of the query's measures
/// is one then too.
#[derive(Debug, Clone)]
pub struct JsonConsolePerfQuery<F = JsonNewFormula> {
    pub perf: JsonPerfQuery,
    pub formulas: Vec<F>,
    /// `None` draws each branch, testbed, variant, and measure with every metric
    /// name it reported in the window.
    pub metrics: Option<Vec<MetricName>>,
}

impl TryFrom<JsonConsolePerfQueryParams> for JsonConsolePerfQuery {
    type Error = UrlEncodedError;

    fn try_from(query_params: JsonConsolePerfQueryParams) -> Result<Self, Self::Error> {
        let JsonConsolePerfQueryParams {
            branches,
            heads,
            testbeds,
            specs,
            benchmarks,
            parameters,
            measures,
            formulas,
            metrics,
            start_time,
            end_time,
        } = query_params;
        // An empty string is no list at all, the way the perf query reads its parameters.
        let formulas = if let Some(formulas) = formulas.as_deref()
            && !formulas.is_empty()
        {
            from_urlencoded_list::<String>(formulas)?
                .iter()
                .zip(1..)
                .map(|(formula, place)| {
                    serde_json::from_str(formula)
                        .map_err(|error| UrlEncodedError::Formula(place, error))
                })
                .collect::<Result<Vec<_>, _>>()?
        } else {
            Vec::new()
        };
        JsonConsolePerfQueryParams {
            branches,
            heads,
            testbeds,
            specs,
            benchmarks,
            parameters,
            measures,
            formulas: Some(formulas),
            metrics,
            start_time,
            end_time,
        }
        .try_into()
    }
}

impl TryFrom<JsonConsolePerfQueryParams<Vec<JsonNewFormula>>> for JsonConsolePerfQuery {
    type Error = UrlEncodedError;

    fn try_from(
        query_params: JsonConsolePerfQueryParams<Vec<JsonNewFormula>>,
    ) -> Result<Self, Self::Error> {
        let JsonConsolePerfQueryParams {
            branches,
            heads,
            testbeds,
            specs,
            benchmarks,
            parameters,
            measures,
            formulas,
            metrics,
            start_time,
            end_time,
        } = query_params;
        let perf = perf_query(JsonPerfQueryParams {
            branches,
            heads,
            testbeds,
            specs,
            benchmarks,
            parameters,
            measures: measures.unwrap_or_default(),
            start_time,
            end_time,
        })?;
        let formulas = formulas.unwrap_or_default();
        if perf.measures.is_empty() && formulas.is_empty() {
            return Err(UrlEncodedError::EmptyFormulas);
        }
        // An empty string is no list at all, the way the perf query reads its parameters.
        let metrics = if let Some(metrics) = metrics.as_deref()
            && !metrics.is_empty()
        {
            let mut metrics: Vec<MetricName> = from_urlencoded_list(metrics)?;
            metrics.truncate(MAX_METRIC_NAMES);
            Some(metrics)
        } else {
            None
        };
        Ok(Self {
            perf,
            formulas,
            metrics,
        })
    }
}

impl JsonConsolePerfQuery<JsonFormula> {
    /// The console page that draws this query, as [`JsonPerfQuery::to_console_url`] writes it.
    ///
    /// The measures that come before any other formula are written as `measures`, which keeps the
    /// link short, and each formula from there on is a pair of its own.
    pub fn to_console_url(
        &self,
        console_url: &Url,
        project: &ProjectSlug,
        public: bool,
    ) -> Result<Url, serde_json::Error> {
        let measures = self
            .formulas
            .iter()
            .map_while(JsonFormula::plain_measure)
            .collect::<Vec<_>>();
        let formulas = self.formulas.get(measures.len()..).unwrap_or_default();
        let perf = JsonPerfQuery {
            measures,
            ..self.perf.clone()
        };
        let metrics = self.metrics.as_deref().unwrap_or_default();
        let mut url = perf.to_console_url(console_url, project, public, metrics, None);
        for formula in formulas {
            url.query_pairs_mut()
                .append_pair("formulas", &serde_json::to_string(formula)?);
        }
        Ok(url)
    }
}

/// The lines of a plot query, drawn as columns aligned to one shared x.
#[typeshare::typeshare]
#[derive(Debug, Clone, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonConsolePerf {
    /// The window the query read, after any clamp.
    pub window: JsonConsoleWindow,
    /// The number of lines the query names: the product of its boxes.
    /// More than `lines` holds when the line cap cut some off.
    pub total: u32,
    /// Whether the query may name more lines than `total`: its benchmarks have more variants, or
    /// its window more metrics or reports, than one request reads. Absent when `total` is every
    /// line.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub more: bool,
    /// The lines in the order the boxes name them: branch, testbed, benchmark,
    /// variant, formula, and metric. A line with no point in the window has only
    /// nulls.
    pub lines: Vec<JsonConsolePerfLine>,
    pub points: JsonConsolePoints,
    pub reports: Vec<JsonConsolePointReport>,
    pub branches: Vec<JsonConsoleBranch>,
    pub testbeds: Vec<JsonConsoleTestbed>,
    pub benchmarks: Vec<JsonConsoleBenchmark>,
    pub variants: Vec<JsonConsoleVariant>,
    pub measures: Vec<JsonConsoleMeasure>,
    /// What the plot draws, in order: each measure of the query as a formula that is only that
    /// measure, then its formulas. One that reads a measure the project does not have is left
    /// out, and so is a formula that is the same as one before it.
    pub formulas: Vec<JsonConsoleFormula>,
    pub models: Vec<JsonConsoleModel>,
}

/// A formula as a plot draws it.
#[typeshare::typeshare]
#[derive(Debug, Clone, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonConsoleFormula {
    /// The name of the formula.
    /// Absent when it has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<ResourceName>,
    /// The expression of the formula over its variables.
    pub expression: String,
    /// What each variable of the expression reads.
    #[typeshare(typescript(
        type = "Record<string, { measure: Uuid; metric?: string } | { parameter: string }>"
    ))]
    pub variables: BTreeMap<String, FormulaBinding>,
    /// The units of its lines, which are its measure's when it is only a measure.
    pub units: ResourceName,
    /// The units its lines print in besides `units`, or `[]` when there are none.
    pub scale: Scale,
}

/// One line of a plot: one metric name of one measure of one variant, on one
/// branch and one testbed, or what a formula calculates there.
#[typeshare::typeshare]
#[derive(Debug, Clone, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonConsolePerfLine {
    /// An index into `branches`.
    pub branch: u32,
    /// An index into `testbeds`.
    pub testbed: u32,
    /// An index into `benchmarks`.
    pub benchmark: u32,
    /// An index into `variants`.
    pub variant: u32,
    /// An index into `formulas`.
    pub formula: u32,
    /// An index into `measures`. Absent when the line is calculated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub measure: Option<u32>,
    /// The metric name the line reads. A calculated line has the one its measures are paired by,
    /// or else the only one it reads, and none when it reads more than one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metric: Option<MetricName>,
    /// The model of the threshold that checked the line's latest checked point,
    /// an index into `models`. Absent when no threshold checked it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<u32>,
    /// The changepoint model that watches the line now, an index into `models`, the first by
    /// threshold UUID when several do.
    /// Absent when a threshold checked the line, when no changepoint model watches it, or when
    /// the lines' branches and testbeds have more thresholds, or filters of more keys, than one
    /// request reads.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changepoint_model: Option<u32>,
    pub series: JsonConsoleSeries,
    /// The line's active and dismissed changepoints on a version it has a point at in the
    /// window, in version order.
    #[cfg(feature = "plus")]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changepoints: Vec<JsonConsoleLineChangepoint>,
}

/// A changepoint as a plot marks it on its line.
#[cfg(feature = "plus")]
#[typeshare::typeshare]
#[derive(Debug, Clone, Copy, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonConsoleLineChangepoint {
    pub uuid: ChangepointUuid,
    /// The version the line stepped at.
    pub version: VersionNumber,
    /// The mean of the points before the changepoint.
    pub mean_before: f64,
    /// The mean of the points from the changepoint on.
    pub mean_after: f64,
    /// Active or dismissed: a plot draws no silenced or withdrawn changepoint.
    pub status: ChangepointStatus,
}

/// How many pinned plots a page of Plots holds when the request does not say.
pub const DEFAULT_CONSOLE_PLOTS_PER_PAGE: u8 = 8;

#[derive(Debug, Clone, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonConsolePlotsQueryParams {
    /// The page of plots to draw, starting at 1.
    pub page: Option<u32>,
    /// The number of plots per page, 8 when not given.
    /// Zero draws none and returns only the order of every plot.
    pub per_page: Option<u8>,
    /// The start of the window every plot on the page draws, in milliseconds.
    /// Defaults to each plot's own window before the end.
    pub start_time: Option<DateTimeMillis>,
    /// The end of the window every plot on the page draws, in milliseconds.
    /// Defaults to now.
    pub end_time: Option<DateTimeMillis>,
}

/// A page of a project's pinned plots, each with its lines, and the order of
/// every pinned plot.
#[typeshare::typeshare]
#[derive(Debug, Clone, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonConsolePlots {
    /// Every pinned plot of the project, top first.
    pub order: Vec<JsonConsolePlotTitle>,
    /// The page's plots, top first.
    pub plots: Vec<JsonConsolePlot>,
}

#[typeshare::typeshare]
#[derive(Debug, Clone, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonConsolePlotTitle {
    pub uuid: PlotUuid,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<ResourceName>,
}

/// A pinned plot as saved, with the lines it draws.
#[typeshare::typeshare]
#[derive(Debug, Clone, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonConsolePlot {
    pub plot: JsonPlot,
    pub perf: JsonConsolePerf,
}

/// How many runs, or reports of a run, a page holds when the request does not say.
pub const DEFAULT_CONSOLE_RUNS_PER_PAGE: u8 = 32;

/// The most testbeds, adapters, or authors a run in the list names; its counts
/// say how many it has.
pub const MAX_CONSOLE_RUN_NAMES: usize = 8;

#[derive(Debug, Clone, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonConsoleRunsQueryParams {
    /// Only the runs on this branch, by UUID, slug, or name.
    pub branch: Option<String>,
    /// Only the runs with a report on this testbed, by UUID, slug, or name.
    pub testbed: Option<String>,
    /// Only the runs with a report from this adapter, as reports list it.
    pub adapter: Option<Adapter>,
    /// If set to `active`, only the runs with an active alert.
    pub alerts: Option<ReportAlerts>,
    /// Only the runs whose first report started at or after this time, in milliseconds.
    pub start_time: Option<DateTimeMillis>,
    /// Only the runs whose first report started at or before this time, in milliseconds.
    pub end_time: Option<DateTimeMillis>,
    /// The page of runs to return, starting at 1.
    pub page: Option<u32>,
    /// The number of runs per page.
    pub per_page: Option<u8>,
}

#[derive(Debug, Clone)]
pub struct JsonConsoleRunsQuery {
    pub branch: Option<BranchNameId>,
    pub testbed: Option<TestbedNameId>,
    pub adapter: Option<Adapter>,
    pub alerts: Option<ReportAlerts>,
    pub start_time: Option<DateTimeMillis>,
    pub end_time: Option<DateTimeMillis>,
    pub page: Option<u32>,
    pub per_page: Option<u8>,
}

impl TryFrom<JsonConsoleRunsQueryParams> for JsonConsoleRunsQuery {
    type Error = UrlEncodedError;

    fn try_from(query_params: JsonConsoleRunsQueryParams) -> Result<Self, Self::Error> {
        let JsonConsoleRunsQueryParams {
            branch,
            testbed,
            adapter,
            alerts,
            start_time,
            end_time,
            page,
            per_page,
        } = query_params;
        Ok(Self {
            branch: branch.as_deref().map(from_urlencoded).transpose()?,
            testbed: testbed.as_deref().map(from_urlencoded).transpose()?,
            adapter,
            alerts,
            start_time,
            end_time,
            page,
            per_page,
        })
    }
}

/// A page of a project's runs, newest first by their first report's start. A
/// run is every report with one version, which one branch head made.
#[typeshare::typeshare]
#[derive(Debug, Clone, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonConsoleRuns {
    /// Every run that matches, across pages.
    pub total: u32,
    pub runs: Vec<JsonConsoleRunSummary>,
}

#[typeshare::typeshare]
#[derive(Debug, Clone, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonConsoleRunSummary {
    /// The run's version.
    pub uuid: VersionUuid,
    pub number: VersionNumber,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hash: Option<GitHash>,
    pub branch: JsonConsoleBranch,
    /// When its first report started.
    pub start_time: DateTimeMillis,
    /// When its last report ended, a failed or canceled runner job ending with its job.
    pub end_time: DateTimeMillis,
    pub reports: u32,
    /// Its testbeds in the order its reports first ran on them, at most
    /// [`MAX_CONSOLE_RUN_NAMES`].
    pub testbeds: Vec<ResourceName>,
    pub testbed_count: u32,
    /// Its adapters in the order its reports first used them, at most
    /// [`MAX_CONSOLE_RUN_NAMES`].
    pub adapters: Vec<Adapter>,
    pub adapter_count: u32,
    /// Who sent its reports in the order they first did, at most
    /// [`MAX_CONSOLE_RUN_NAMES`].
    pub authors: Vec<JsonConsoleAuthor>,
    pub author_count: u32,
    /// The sum of its reports' lines.
    pub lines: u32,
    pub alerts: JsonReportAlertsCounts,
    /// Its reports whose runner jobs are not finished, absent when there are none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub jobs: Option<JsonConsoleRunJobs>,
}

/// Who sent a report: the project key that created it, else the CI access, else the person.
#[typeshare::typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Hash, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonConsoleAuthor {
    pub kind: ConsoleAuthorKind,
    pub name: String,
}

#[typeshare::typeshare]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum ConsoleAuthorKind {
    User,
    Key,
    /// A job with a CI access, always named `GitHub Actions`.
    Ci,
}

#[derive(Debug, Clone, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonConsoleRunQueryParams {
    /// The page of reports to return, starting at 1.
    pub page: Option<u32>,
    /// The number of reports per page.
    pub per_page: Option<u8>,
}

/// One run as the console's run page draws it: its heading's facts and one page
/// of its reports in start order.
#[typeshare::typeshare]
#[derive(Debug, Clone, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonConsoleRun {
    /// The run's version.
    pub uuid: VersionUuid,
    pub number: VersionNumber,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hash: Option<GitHash>,
    /// The title of the hash's commit, once GitHub has given it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<CommitTitle>,
    pub branch: JsonConsoleBranch,
    /// When its first report started.
    pub start_time: DateTimeMillis,
    /// When its last report ended, a failed or canceled runner job ending with its job.
    pub end_time: DateTimeMillis,
    /// Every report in the run, across pages.
    pub total: u32,
    pub testbeds: u32,
    /// The sum of its reports' lines.
    pub lines: u32,
    pub alerts: JsonReportAlertsCounts,
    /// Its reports whose runner jobs are not finished, absent when there are none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub jobs: Option<JsonConsoleRunJobs>,
    /// The run before this one on its branch, as the runs list orders them, on
    /// the first page only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous: Option<JsonConsoleRunLink>,
    /// The run after this one on its branch, on the first page only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next: Option<JsonConsoleRunLink>,
    /// The alerts its reports raised, grouped by report in start order, as the
    /// alerts list draws them, on the first page of a run that raised any:
    /// `total` counts every one, and the groups hold at most
    /// [`MAX_CONSOLE_ALERTS_PER_PAGE`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alerting: Option<JsonConsoleAlerts>,
    /// What its reports skipped or ignored, on the first page of a run whose
    /// reports have any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warnings: Option<JsonConsoleRunWarnings>,
    pub reports: Vec<JsonConsoleRunReport>,
}

/// The most reports whose warnings a run's first page holds.
pub const MAX_CONSOLE_RUN_WARNING_REPORTS: usize = 64;

/// A run's warnings, grouped by report in start order.
#[typeshare::typeshare]
#[derive(Debug, Clone, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonConsoleRunWarnings {
    /// What every report's warnings count, over the whole run.
    pub total: u32,
    /// The first reports with warnings, at most [`MAX_CONSOLE_RUN_WARNING_REPORTS`].
    pub groups: Vec<JsonConsoleWarningGroup>,
}

/// One report's warnings in its run, by resource and action.
#[typeshare::typeshare]
#[derive(Debug, Clone, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonConsoleWarningGroup {
    /// The report's place in the run by start, from 1.
    pub order: u32,
    pub uuid: ReportUuid,
    pub testbed: JsonConsoleTestbed,
    pub warnings: Vec<JsonReportWarning>,
}

/// A run, with what a link to it shows: the run page's Previous or Next control.
#[typeshare::typeshare]
#[derive(Debug, Clone, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonConsoleRunLink {
    /// The run's version.
    pub uuid: VersionUuid,
    pub number: VersionNumber,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hash: Option<GitHash>,
    /// When its first report started.
    pub start_time: DateTimeMillis,
}

#[typeshare::typeshare]
#[derive(Debug, Clone, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonConsoleRunReport {
    /// Its place in the run by start, from 1.
    pub order: u32,
    pub uuid: ReportUuid,
    pub testbed: JsonConsoleTestbed,
    /// The BMF version the report's results were read at.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bmf_version: Option<BmfVersion>,
    pub adapter: Adapter,
    /// The leaf adapter that parsed a version 1 report's results.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_adapter: Option<Adapter>,
    /// How the report's results parsed, once they are processed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parse_outcome: Option<ParseOutcome>,
    pub start_time: DateTimeMillis,
    pub end_time: DateTimeMillis,
    /// The most lines any of its iterations reported.
    pub lines: u32,
    pub alerts: JsonReportAlertsCounts,
    /// Its runner job, until the job's results are in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job: Option<JsonConsoleJob>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<JsonConsoleAuthor>,
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;
    use serde_json::json;

    use super::{JsonConsolePerfQuery, JsonConsolePerfQueryParams};
    use crate::{
        BenchmarkUuid, BranchUuid, JsonFormula, MAX_METRIC_NAMES, MeasureUuid, TestbedUuid,
        urlencoded::to_urlencoded_element_list,
    };

    fn query_params(metrics: Option<String>) -> JsonConsolePerfQueryParams {
        JsonConsolePerfQueryParams {
            branches: BranchUuid::new().to_string(),
            heads: None,
            testbeds: TestbedUuid::new().to_string(),
            specs: None,
            benchmarks: BenchmarkUuid::new().to_string(),
            parameters: None,
            measures: Some(MeasureUuid::new().to_string()),
            formulas: None,
            metrics,
            start_time: None,
            end_time: None,
        }
    }

    // Kills a metrics list cut at the other boxes' cap rather than a measure's.
    #[test]
    fn truncates_the_metrics_list() {
        let metrics = (0..MAX_METRIC_NAMES + 2)
            .map(|index| format!("p{index}"))
            .collect::<Vec<_>>()
            .join(",");

        let query = JsonConsolePerfQuery::try_from(query_params(Some(metrics)))
            .expect("Failed to read the params");

        assert_eq!(
            query.metrics.map(|metrics| metrics.len()),
            Some(MAX_METRIC_NAMES)
        );
    }

    // An empty value has no list form, so it means every metric name rather than none.
    #[test]
    fn empty_metrics_draws_every_name() {
        let query = JsonConsolePerfQuery::try_from(query_params(Some(String::new())))
            .expect("Failed to read the params");

        assert!(query.metrics.is_none());
    }

    #[test]
    fn formulas_are_a_list_of_encoded_json() {
        let formulas = [
            json!({ "expression": "1e9 * n / t", "units": "bytes, really (B)", "name": "100%" }),
            json!({ "expression": "t+1", "variables": { "t": { "parameter": "a,b" } } }),
        ];
        let query = JsonConsolePerfQuery::try_from(JsonConsolePerfQueryParams {
            measures: None,
            formulas: Some(to_urlencoded_element_list(&formulas)),
            ..query_params(None)
        })
        .expect("Failed to read the params");

        assert_eq!(query.perf.measures, []);
        assert_eq!(
            serde_json::to_value(query.formulas).unwrap(),
            json!(formulas)
        );
    }

    #[test]
    fn a_formula_that_is_not_one_says_which_and_why() {
        let formulas = [
            json!({ "expression": "1 / t" }),
            json!({ "expression": "1 / (t" }),
        ];
        let error = JsonConsolePerfQuery::try_from(JsonConsolePerfQueryParams {
            formulas: Some(to_urlencoded_element_list(&formulas)),
            ..query_params(None)
        })
        .expect_err("Read a formula with no end")
        .to_string();

        assert!(
            error.starts_with("Formula 2: Failed to validate expression: unexpected end"),
            "{error}"
        );
    }

    #[test]
    fn a_query_needs_a_measure_or_a_formula() {
        for (measures, formulas) in [(None, None), (Some(""), Some(""))] {
            let error = JsonConsolePerfQuery::try_from(JsonConsolePerfQueryParams {
                measures: measures.map(str::to_owned),
                formulas: formulas.map(str::to_owned),
                ..query_params(None)
            })
            .expect_err("Read a query of nothing");
            assert_eq!(
                error.to_string(),
                "Empty `measures` and `formulas` parameters"
            );
        }
    }

    // Kills a plain measure that is lost after another formula, a `measures` pair for none, and a
    // `+` that reads back as a space.
    #[test]
    fn console_url_carries_every_formula_in_order() {
        let [latency, size, cycles] = [(); 3].map(|()| MeasureUuid::new());
        let sum = json!({
            "name": "Sum",
            "expression": "t + n",
            "variables": { "n": { "parameter": "a,b" }, "t": { "measure": latency } },
            "units": "100% (x)",
        });
        let plain = |measure| JsonFormula::of_measure(measure, None);
        let sum_formula = || serde_json::from_value::<JsonFormula>(sum.clone()).unwrap();
        let written = |formulas: Vec<JsonFormula>| {
            let JsonConsolePerfQuery { perf, metrics, .. } =
                JsonConsolePerfQuery::try_from(query_params(None)).unwrap();
            let url = JsonConsolePerfQuery {
                perf,
                formulas,
                metrics,
            }
            .to_console_url(
                &"https://bencher.example.com".parse().unwrap(),
                &"my-project".parse().unwrap(),
                true,
            )
            .unwrap();
            url.query_pairs()
                .filter(|(key, _)| key == "measures" || key == "formulas")
                .map(|(key, value)| (key.into_owned(), value.into_owned()))
                .collect::<Vec<_>>()
        };
        let formula = |value: &serde_json::Value| {
            let formula = serde_json::from_value::<JsonFormula>(value.clone()).unwrap();
            (
                "formulas".to_owned(),
                serde_json::to_string(&formula).unwrap(),
            )
        };

        assert_eq!(
            written(vec![
                plain(latency),
                plain(size),
                sum_formula(),
                plain(cycles)
            ]),
            [
                ("measures".to_owned(), format!("{latency},{size}")),
                formula(&sum),
                formula(&json!({ "expression": "m", "variables": { "m": { "measure": cycles } } })),
            ]
        );
        assert_eq!(written(vec![sum_formula()]), [formula(&sum)]);
        // A measure with a name of its own keeps it.
        let clock = json!({
            "name": "Clock",
            "expression": "m",
            "variables": { "m": { "measure": cycles } },
        });
        let clock_formula = serde_json::from_value(clock.clone()).unwrap();
        assert_eq!(written(vec![clock_formula]), [formula(&clock)]);
    }
}
