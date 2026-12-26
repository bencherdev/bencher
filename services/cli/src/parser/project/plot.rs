use bencher_json::{
    BenchmarkUuid, BranchUuid, Index, JsonNewFormula, MeasureUuid, MetricName, ParameterSet,
    PlotUuid, ProjectResourceId, ResourceName, TestbedUuid, Window,
};
use clap::{Parser, Subcommand, ValueEnum};

use crate::parser::{CliBackend, CliPagination, ElidedOption};

#[derive(Subcommand, Debug)]
pub enum CliPlot {
    /// List plots
    #[clap(alias = "ls")]
    List(CliPlotList),
    /// Create a plot
    #[clap(alias = "add")]
    Create(CliPlotCreate),
    /// View a plot
    #[clap(alias = "get")]
    View(CliPlotView),
    /// Update a plot
    #[clap(alias = "edit")]
    Update(CliPlotUpdate),
    /// Delete a plot
    #[clap(alias = "rm")]
    Delete(CliPlotDelete),
}

#[derive(Parser, Debug)]
pub struct CliPlotList {
    /// Project slug or UUID
    pub project: ProjectResourceId,

    /// Plot title
    #[clap(long)]
    pub title: Option<ResourceName>,

    /// Plot search string
    #[clap(long, value_name = "QUERY")]
    pub search: Option<String>,

    #[clap(flatten)]
    pub pagination: CliPagination<CliPlotsSort>,

    #[clap(flatten)]
    pub backend: CliBackend,
}

#[derive(ValueEnum, Debug, Clone)]
#[clap(rename_all = "snake_case")]
pub enum CliPlotsSort {
    /// Index of the plot
    Index,
    /// Title of the plot
    Title,
}

#[derive(Parser, Debug)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "each bool is an independent user flag"
)]
pub struct CliPlotCreate {
    /// Project slug or UUID
    pub project: ProjectResourceId,

    /// The index of the plot.
    /// Maximum index is 64.
    #[clap(long)]
    pub index: Option<Index>,

    /// The title of the plot.
    /// Maximum length is 64 characters.
    #[clap(long)]
    pub title: Option<ResourceName>,

    /// Display metric lower values.
    #[clap(long)]
    pub lower_value: bool,

    /// Display metric upper values.
    #[clap(long)]
    pub upper_value: bool,

    /// Display lower boundary limits.
    #[clap(long)]
    pub lower_boundary: bool,

    /// Display upper boundary limits.
    #[clap(long)]
    pub upper_boundary: bool,

    /// The x-axis to use for the plot.
    #[clap(long)]
    pub x_axis: CliXAxis,

    /// The y-axis scale to use for the plot.
    #[clap(long, default_value = "auto")]
    pub y_axis: CliYAxis,

    /// What the plot draws of each line.
    #[clap(long, default_value = "reports")]
    pub points: CliPlotPoints,

    /// The window of time for the plot, in seconds.
    /// Metrics outside of this window will be omitted.
    #[clap(long, value_name = "SECONDS")]
    pub window: Window,

    /// The UUID of a branch to include in the plot.
    /// Repeat the option to include more than one branch.
    /// At least one branch must be specified.
    #[clap(long, required = true, value_name = "BRANCH")]
    pub branches: Vec<BranchUuid>,

    /// The UUID of a testbed to include in the plot.
    /// Repeat the option to include more than one testbed.
    /// At least one testbed must be specified.
    #[clap(long, required = true, value_name = "TESTBED")]
    pub testbeds: Vec<TestbedUuid>,

    /// The UUID of a benchmark to include in the plot.
    /// Repeat the option to include more than one benchmark.
    /// At least one benchmark must be specified.
    #[clap(long, required = true, value_name = "BENCHMARK")]
    pub benchmarks: Vec<BenchmarkUuid>,

    /// The variants to include in the plot, as a JSON object of the parameters a variant must have (ex: `{"size": 64}`).
    /// Repeat the option to include the variants that match any of the sets.
    /// If not set, the plot includes every variant.
    #[clap(long, value_name = "JSON")]
    pub parameters: Vec<ParameterSet>,

    /// The UUID of a measure to include in the plot, before its formulas.
    /// Repeat the option to include more than one measure.
    /// At least one measure or formula must be specified.
    #[clap(long, required_unless_present = "formula", value_name = "MEASURE")]
    pub measures: Vec<MeasureUuid>,

    /// The formulas to include in the plot, as a JSON object (ex: `{"expression": "1e9 / latency", "units": "operations / second (ops/s)"}`).
    /// A name in the expression reads the measure with that slug, or else the parameter with that key.
    /// To read anything else, bind the name in `variables` (ex: `{"t": {"measure": "<UUID>", "metric": "p99"}}`).
    /// Repeat the option to include more than one formula.
    #[clap(long, value_name = "JSON")]
    pub formula: Vec<JsonNewFormula>,

    /// The metrics to draw, by name.
    /// Repeat the option to draw more than one metric.
    /// If not set, the plot draws every metric.
    #[clap(long, value_name = "METRIC")]
    pub metric: Vec<MetricName>,

    #[clap(flatten)]
    pub backend: CliBackend,
}

/// Supported X-Axises
#[derive(ValueEnum, Debug, Clone)]
#[clap(rename_all = "snake_case")]
pub enum CliXAxis {
    DateTime,
    Version,
}

/// Supported Y-Axis scales
#[derive(ValueEnum, Debug, Clone)]
#[clap(rename_all = "snake_case")]
pub enum CliYAxis {
    Auto,
    Linear,
    Log,
}

/// What a plot draws of each line
#[derive(ValueEnum, Debug, Clone)]
#[clap(rename_all = "snake_case")]
pub enum CliPlotPoints {
    /// Each report's point
    Reports,
    /// The median of each version's points
    Median,
}

#[derive(Parser, Debug)]
pub struct CliPlotView {
    /// Project slug or UUID
    pub project: ProjectResourceId,

    /// Plot UUID
    pub plot: PlotUuid,

    #[clap(flatten)]
    pub backend: CliBackend,
}

#[derive(Parser, Debug)]
pub struct CliPlotUpdate {
    /// Project slug or UUID
    pub project: ProjectResourceId,

    /// Plot UUID
    pub plot: PlotUuid,

    /// The new index for the plot.
    /// Maximum index is 64.
    #[clap(long)]
    pub index: Option<Index>,

    /// The new title of the plot.
    /// Maximum length is 64 characters.
    /// To remove the current title without replacing it, use an underscore (`_`).
    #[clap(long)]
    pub title: Option<ElidedOption<ResourceName>>,

    /// Display metric lower values.
    #[clap(long, value_name = "BOOL")]
    pub lower_value: Option<bool>,

    /// Display metric upper values.
    #[clap(long, value_name = "BOOL")]
    pub upper_value: Option<bool>,

    /// Display lower boundary limits.
    #[clap(long, value_name = "BOOL")]
    pub lower_boundary: Option<bool>,

    /// Display upper boundary limits.
    #[clap(long, value_name = "BOOL")]
    pub upper_boundary: Option<bool>,

    /// The x-axis to use for the plot.
    #[clap(long)]
    pub x_axis: Option<CliXAxis>,

    /// The y-axis scale to use for the plot.
    #[clap(long)]
    pub y_axis: Option<CliYAxis>,

    /// What the plot draws of each line.
    #[clap(long)]
    pub points: Option<CliPlotPoints>,

    /// The window of time for the plot, in seconds.
    /// Metrics outside of this window will be omitted.
    #[clap(long, value_name = "SECONDS")]
    pub window: Option<Window>,

    /// The UUID of a branch to include in the plot.
    /// Replaces the current branches for the plot.
    /// Repeat the option to include more than one branch.
    /// At least one branch must be specified.
    #[clap(long, value_name = "BRANCH")]
    pub branches: Option<Vec<BranchUuid>>,

    /// The UUID of a testbed to include in the plot.
    /// Replaces the current testbeds for the plot.
    /// Repeat the option to include more than one testbed.
    /// At least one testbed must be specified.
    #[clap(long, value_name = "TESTBED")]
    pub testbeds: Option<Vec<TestbedUuid>>,

    /// The UUID of a benchmark to include in the plot.
    /// Replaces the current benchmarks for the plot.
    /// Repeat the option to include more than one benchmark.
    /// At least one benchmark must be specified.
    #[clap(long, value_name = "BENCHMARK")]
    pub benchmarks: Option<Vec<BenchmarkUuid>>,

    /// The variants to include in the plot, as a JSON object of the parameters a variant must have (ex: `{"size": 64}`).
    /// Replaces the current parameters filter for the plot.
    /// Repeat the option to include the variants that match any of the sets.
    /// To include every variant again, use an empty object (`{}`).
    #[clap(long, value_name = "JSON")]
    pub parameters: Option<Vec<ParameterSet>>,

    /// The UUID of a measure to include in the plot, before its formulas.
    /// Replaces the current measures for the plot, and keeps its other formulas unless `--formula` is set.
    /// Repeat the option to include more than one measure.
    #[clap(long, value_name = "MEASURE")]
    pub measures: Option<Vec<MeasureUuid>>,

    /// The formulas to include in the plot, as a JSON object (ex: `{"expression": "1e9 / latency", "units": "operations / second (ops/s)"}`).
    /// Replaces the current measures and formulas for the plot.
    /// Repeat the option to include more than one formula.
    #[clap(long, value_name = "JSON")]
    pub formula: Option<Vec<JsonNewFormula>>,

    /// The metrics to draw, by name.
    /// Replaces the current metrics for the plot.
    /// Repeat the option to draw more than one metric.
    /// To draw every metric again, use an underscore (`_`).
    #[clap(long, value_name = "METRIC")]
    pub metric: Option<Vec<ElidedOption<MetricName>>>,

    #[clap(flatten)]
    pub backend: CliBackend,
}

#[derive(Parser, Debug)]
pub struct CliPlotDelete {
    /// Project slug or UUID
    pub project: ProjectResourceId,

    /// Plot UUID
    pub plot: PlotUuid,

    #[clap(flatten)]
    pub backend: CliBackend,
}
