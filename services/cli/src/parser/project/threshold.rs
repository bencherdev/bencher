use bencher_json::{
    Boundary, BranchNameId, Confirmations, MeasureNameId, MetricName, ModelUuid, ParameterSet,
    ProjectResourceId, SampleSize, Significance, TestbedNameId, ThresholdUuid, Window,
};
use clap::{ArgGroup, Args, Parser, Subcommand, ValueEnum};

use crate::parser::{CliBackend, CliPagination};

#[derive(Subcommand, Debug)]
pub enum CliThreshold {
    /// List thresholds
    #[clap(alias = "ls")]
    List(CliThresholdList),
    /// Create a threshold
    #[clap(alias = "add")]
    Create(CliThresholdCreate),
    /// View a threshold
    #[clap(alias = "get")]
    View(CliThresholdView),
    /// Update a threshold
    #[clap(alias = "edit")]
    Update(CliThresholdUpdate),
    /// Delete a threshold
    #[clap(alias = "rm")]
    Delete(CliThresholdDelete),
}

#[derive(Parser, Debug)]
pub struct CliThresholdList {
    /// Project slug or UUID
    pub project: ProjectResourceId,

    /// Branch name, slug, or UUID
    #[clap(long)]
    pub branch: Option<BranchNameId>,

    /// Testbed name, slug, or UUID
    #[clap(long)]
    pub testbed: Option<TestbedNameId>,

    /// Measure name, slug, or UUID
    #[clap(long)]
    pub measure: Option<MeasureNameId>,

    #[clap(flatten)]
    pub pagination: CliPagination<CliThresholdsSort>,

    /// Filter for thresholds with an archived branch, testbed, or measure
    #[clap(long)]
    pub archived: bool,

    #[clap(flatten)]
    pub backend: CliBackend,
}

#[derive(ValueEnum, Debug, Clone)]
#[clap(rename_all = "snake_case")]
pub enum CliThresholdsSort {
    /// Creation date time of the threshold
    Created,
    /// Modification date time of the threshold
    Modified,
}

#[derive(Parser, Debug)]
pub struct CliThresholdCreate {
    /// Project slug or UUID
    pub project: ProjectResourceId,

    /// Branch name, slug, or UUID
    #[clap(long)]
    pub branch: BranchNameId,

    /// Testbed name, slug, or UUID
    #[clap(long)]
    pub testbed: TestbedNameId,

    /// Measure name, slug, or UUID
    #[clap(long)]
    pub measure: MeasureNameId,

    /// The metric to check, by name.
    /// If not set, the threshold checks the `value` metric.
    #[clap(long)]
    pub metric: Option<MetricName>,

    /// The variants to check, as a JSON object of the parameters a variant must have (ex: `{"size": 64}`).
    /// If not set, the threshold checks every variant.
    #[clap(long, value_name = "JSON")]
    pub parameters: Option<ParameterSet>,

    #[clap(flatten)]
    pub model: CliModel,

    #[clap(flatten)]
    pub changepoint_model: CliChangepointModel,

    #[clap(flatten)]
    pub backend: CliBackend,
}

#[derive(Parser, Debug)]
pub struct CliModel {
    /// Threshold model test, required without `--changepoint-test`
    #[clap(value_enum, long)]
    pub test: Option<CliModelTest>,

    /// Min historical sample size
    #[clap(long, requires = "test", value_name = "SAMPLE_SIZE")]
    pub min_sample_size: Option<SampleSize>,

    /// Max historical sample size
    #[clap(long, requires = "test", value_name = "SAMPLE_SIZE")]
    pub max_sample_size: Option<SampleSize>,

    /// Window size (seconds)
    #[clap(long, requires = "test", value_name = "SECONDS")]
    pub window: Option<Window>,

    /// Lower boundary
    #[clap(long, requires = "test", value_name = "BOUNDARY")]
    pub lower_boundary: Option<Boundary>,

    /// Upper boundary
    #[clap(long, requires = "test", value_name = "BOUNDARY")]
    pub upper_boundary: Option<Boundary>,
}

/// Supported threshold model tests
#[derive(ValueEnum, Debug, Clone, Copy)]
#[clap(rename_all = "snake_case")]
pub enum CliModelTest {
    /// Static value
    Static,
    /// Percentage change from mean
    Percentage,
    /// z-score (normal distribution)
    #[clap(alias = "z")]
    ZScore,
    /// t-test (normal distribution)
    #[clap(alias = "t")]
    TTest,
    /// Log normal distribution
    LogNormal,
    /// Interquartile range (IQR)
    Iqr,
    /// Delta interquartile range (ΔIQR)
    DeltaIqr,
    /// Changepoint detection on a line
    Changepoint,
}

#[derive(Args, Debug)]
pub struct CliChangepointModel {
    /// Changepoint model test
    #[clap(value_enum, id = "changepoint_test", long = "changepoint-test")]
    pub test: Option<CliChangepointTest>,

    /// Changepoint model min points on a line
    #[clap(
        id = "changepoint_min_sample_size",
        long = "changepoint-min-sample-size",
        requires = "changepoint_test",
        value_name = "SAMPLE_SIZE"
    )]
    pub min_sample_size: Option<SampleSize>,

    /// Changepoint model window of points
    #[clap(
        id = "changepoint_max_sample_size",
        long = "changepoint-max-sample-size",
        requires = "changepoint_test",
        value_name = "SAMPLE_SIZE"
    )]
    pub max_sample_size: Option<SampleSize>,

    /// Changepoint model lower boundary, as a relative change
    #[clap(
        id = "changepoint_lower_boundary",
        long = "changepoint-lower-boundary",
        requires = "changepoint_test",
        value_name = "BOUNDARY"
    )]
    pub lower_boundary: Option<Boundary>,

    /// Changepoint model upper boundary, as a relative change
    #[clap(
        id = "changepoint_upper_boundary",
        long = "changepoint-upper-boundary",
        requires = "changepoint_test",
        value_name = "BOUNDARY"
    )]
    pub upper_boundary: Option<Boundary>,

    /// Changepoint model significance, the chance of a false alarm
    #[clap(
        id = "changepoint_significance",
        long = "changepoint-significance",
        requires = "changepoint_test",
        value_name = "SIGNIFICANCE"
    )]
    pub significance: Option<Significance>,

    /// Changepoint model count of scans of a line with new data that confirm a changepoint (default 5)
    #[clap(
        id = "changepoint_confirmations",
        long = "changepoint-confirmations",
        requires = "changepoint_test",
        value_name = "CONFIRMATIONS"
    )]
    pub confirmations: Option<Confirmations>,
}

/// Supported changepoint model tests
#[derive(ValueEnum, Debug, Clone, Copy)]
#[clap(rename_all = "snake_case")]
pub enum CliChangepointTest {
    /// Changepoint detection on a line
    Changepoint,
}

#[derive(Parser, Debug)]
pub struct CliThresholdView {
    /// Project slug or UUID
    pub project: ProjectResourceId,

    /// Threshold UUID
    pub threshold: ThresholdUuid,

    /// Specify the threshold model to view
    #[clap(long)]
    pub model: Option<ModelUuid>,

    #[clap(flatten)]
    pub backend: CliBackend,
}

#[derive(Parser, Debug)]
pub struct CliThresholdUpdate {
    /// Project slug or UUID
    pub project: ProjectResourceId,

    /// Threshold UUID
    pub threshold: ThresholdUuid,

    #[clap(flatten)]
    pub model: CliUpdateModel,

    #[clap(flatten)]
    pub changepoint_model: CliChangepointModel,

    /// Remove the threshold changepoint model
    #[clap(long, conflicts_with = "changepoint_test")]
    pub changepoint_remove: bool,

    #[clap(flatten)]
    pub backend: CliBackend,
}

#[derive(Parser, Debug)]
#[clap(group(
    ArgGroup::new("update_model")
        .required(true)
        .multiple(false)
        .args(&["test", "remove_model"]),
))]
pub struct CliUpdateModel {
    /// Threshold model test
    #[clap(value_enum, long)]
    pub test: Option<CliModelTest>,

    /// Min sample size
    #[clap(long, requires = "test", value_name = "SAMPLE_SIZE")]
    pub min_sample_size: Option<SampleSize>,

    /// Max sample size
    #[clap(long, requires = "test", value_name = "SAMPLE_SIZE")]
    pub max_sample_size: Option<SampleSize>,

    /// Window size (seconds)
    #[clap(long, requires = "test", value_name = "SECONDS")]
    pub window: Option<Window>,

    /// Lower boundary
    #[clap(long, requires = "test", value_name = "BOUNDARY")]
    pub lower_boundary: Option<Boundary>,

    /// Upper boundary
    #[clap(long, requires = "test", value_name = "BOUNDARY")]
    pub upper_boundary: Option<Boundary>,

    /// Remove the threshold model
    #[clap(long)]
    pub remove_model: bool,
}

#[derive(Parser, Debug)]
pub struct CliThresholdDelete {
    /// Project slug or UUID
    pub project: ProjectResourceId,

    /// Threshold UUID
    pub threshold: ThresholdUuid,

    #[clap(flatten)]
    pub backend: CliBackend,
}
