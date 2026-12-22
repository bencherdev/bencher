use bencher_client::types::{
    JsonReportThresholdEntry, JsonReportThresholdModels, JsonReportThresholds,
};
use bencher_json::{
    BmfVersion, Boundary, Confirmations, MeasureNameId, MetricName, ModelSlot, ParameterFilter,
    ParameterSet, ParameterSetInput, SampleSize, Significance, Window,
};

use super::DeclaredBmfVersion;
use crate::{
    ThresholdError,
    bencher::sub::project::threshold::model::Model,
    parser::{
        ElidedOption,
        project::{report::CliReportThresholds, threshold::CliModelTest},
    },
};

#[derive(Debug, Clone)]
pub struct Thresholds {
    models: Option<Models>,
    reset: bool,
}

#[derive(thiserror::Error, Debug)]
pub enum ThresholdsError {
    #[error(
        "The {0} Measure Threshold is missing its model test. Use the `--threshold-test` option to set the test."
    )]
    MissingTest(MeasureNameId),
    #[error("Failed to validate the model for the {measure} Measure Threshold: {err}")]
    BadModel {
        measure: MeasureNameId,
        err: ThresholdError,
    },
    #[error(
        "The {0} Measure Threshold is missing its metric. Once any Threshold has a metric or parameters, every Threshold needs one. Use the `--threshold-metric` option to set the metric."
    )]
    MissingMetric(MeasureNameId),
    #[error(
        "The {0} Measure Threshold has a changepoint model, which needs a metric and BMF version 1. Use the `--threshold-metric` option to set the metric."
    )]
    ChangepointMissingMetric(MeasureNameId),
    #[error(
        "The {0} Measure Threshold has a metric or parameters, which need BMF version 1, but this report is read at BMF version 0. A user who can edit the project can move it to BMF version 1 with `bencher project update --bmf-version 1`. Otherwise, remove `--threshold-metric` and `--threshold-parameters`."
    )]
    MetricAtVersion0(MeasureNameId),
    #[error(
        "The {0} Measure Threshold has a metric or parameters, which need BMF version 1, but `--adapter json_v0` reads at BMF version 0. Use `--adapter json_v1`, or remove `--threshold-metric` and `--threshold-parameters`."
    )]
    MetricWithJsonV0(MeasureNameId),
    #[error(
        "The {0} Measure Threshold has a changepoint model, which needs BMF version 1, but this report is read at BMF version 0. A user who can edit the project can move it to BMF version 1 with `bencher project update --bmf-version 1`. Otherwise, remove the Threshold whose `--threshold-test` is `changepoint`."
    )]
    ChangepointAtVersion0(MeasureNameId),
    #[error(
        "The {0} Measure Threshold has a changepoint model, which needs BMF version 1, but `--adapter json_v0` reads at BMF version 0. Use `--adapter json_v1`, or remove the Threshold whose `--threshold-test` is `changepoint`."
    )]
    ChangepointWithJsonV0(MeasureNameId),
    #[error("Failed to send the parameters of the {measure} Measure Threshold: {err}")]
    BadParameters {
        measure: MeasureNameId,
        err: serde_json::Error,
    },
    #[error("There are more metrics than Measures")]
    ExtraMetrics(Vec<ElidedOption<MetricName>>),
    #[error("There are more parameters than Measures")]
    ExtraParameters(Vec<ElidedOption<ParameterSetInput>>),
    #[error("There are more model tests than Measures: {0:?}")]
    ExtraTests(Vec<CliModelTest>),
    #[error("There are more minimum sample sizes than model tests")]
    ExtraMinSampleSizes(Vec<ElidedOption<SampleSize>>),
    #[error("There are more maximum sample sizes than model tests")]
    ExtraMaxSampleSizes(Vec<ElidedOption<SampleSize>>),
    #[error("There are more windows than model tests")]
    ExtraWindows(Vec<ElidedOption<Window>>),
    #[error("There are more lower boundaries than model tests")]
    ExtraLowerBoundaries(Vec<ElidedOption<Boundary>>),
    #[error("There are more upper boundaries than model tests")]
    ExtraUpperBoundaries(Vec<ElidedOption<Boundary>>),
    #[error("There are more significances than model tests")]
    ExtraSignificances(Vec<ElidedOption<Significance>>),
    #[error("There are more confirmations than model tests")]
    ExtraConfirmations(Vec<ElidedOption<Confirmations>>),
}

impl ThresholdsError {
    /// The stable code of the error.
    pub fn code(&self) -> crate::code::CliCode {
        use bencher_json::{CliErrorCode, ErrorCode};

        use crate::code::CliCode;
        match self {
            Self::MissingTest(..) => CliCode::Cli(CliErrorCode::ThresholdTestMissing),
            Self::BadModel { .. } => {
                CliCode::Cli(CliErrorCode::Api(ErrorCode::ThresholdModelInvalid))
            },
            Self::MissingMetric(..) | Self::ChangepointMissingMetric(..) => {
                CliCode::Cli(CliErrorCode::ThresholdMetricMissing)
            },
            Self::MetricAtVersion0(..)
            | Self::MetricWithJsonV0(..)
            | Self::ChangepointAtVersion0(..)
            | Self::ChangepointWithJsonV0(..) => CliCode::Cli(CliErrorCode::ThresholdNeedsBmfV1),
            Self::BadParameters { .. } => CliCode::Cli(CliErrorCode::ParametersInvalid),
            Self::ExtraMetrics(..)
            | Self::ExtraParameters(..)
            | Self::ExtraTests(..)
            | Self::ExtraMinSampleSizes(..)
            | Self::ExtraMaxSampleSizes(..)
            | Self::ExtraWindows(..)
            | Self::ExtraLowerBoundaries(..)
            | Self::ExtraUpperBoundaries(..)
            | Self::ExtraSignificances(..)
            | Self::ExtraConfirmations(..) => CliCode::Cli(CliErrorCode::ThresholdOptionsMismatch),
        }
    }
}

impl TryFrom<CliReportThresholds> for Thresholds {
    type Error = ThresholdsError;

    fn try_from(thresholds: CliReportThresholds) -> Result<Self, Self::Error> {
        let CliReportThresholds {
            threshold_measure,
            threshold_metric,
            threshold_parameters,
            threshold_test,
            threshold_min_sample_size,
            threshold_max_sample_size,
            threshold_window,
            threshold_lower_boundary,
            threshold_upper_boundary,
            threshold_significance,
            threshold_confirmations,
            thresholds_reset,
        } = thresholds;

        let mut declared = Vec::with_capacity(threshold_measure.len());

        let mut metrics = threshold_metric.into_iter();
        let mut parameters = threshold_parameters.into_iter();
        let mut tests = threshold_test.into_iter();
        let mut min_sample_sizes = threshold_min_sample_size.into_iter();
        let mut max_sample_sizes = threshold_max_sample_size.into_iter();
        let mut windows = threshold_window.into_iter();
        let mut lower_boundaries = threshold_lower_boundary.into_iter();
        let mut upper_boundaries = threshold_upper_boundary.into_iter();
        let mut significances = threshold_significance.into_iter();
        let mut confirmations = threshold_confirmations.into_iter();
        for measure in threshold_measure {
            let metric = metrics.next().and_then(Into::into);
            let parameter_set = parameters
                .next()
                .and_then(Option::<ParameterSetInput>::from)
                .map(ParameterSet::from);
            let test = tests
                .next()
                .ok_or(ThresholdsError::MissingTest(measure.clone()))?;
            let min_sample_size = min_sample_sizes.next();
            let max_sample_size = max_sample_sizes.next();
            let window = windows.next();
            let lower_boundary = lower_boundaries.next();
            let upper_boundary = upper_boundaries.next();
            let significance = significances.next();
            let confirmation = confirmations.next();

            let test = bencher_json::ModelTest::from(test);
            let slot = test.slot();
            let json_model = bencher_json::Model {
                test,
                min_sample_size: min_sample_size.and_then(Into::into),
                max_sample_size: max_sample_size.and_then(Into::into),
                window: window.and_then(Into::into),
                lower_boundary: lower_boundary.and_then(Into::into),
                upper_boundary: upper_boundary.and_then(Into::into),
                significance: significance.and_then(Into::into),
                confirmations: confirmation.and_then(Into::into),
            };
            let model = Model::try_from(json_model).map_err(|err| ThresholdsError::BadModel {
                measure: measure.clone(),
                err,
            })?;

            declared.push(Declared {
                measure,
                metric,
                parameters: parameter_set,
                slot,
                model,
            });
        }

        leftover(metrics, ThresholdsError::ExtraMetrics)?;
        leftover(parameters, ThresholdsError::ExtraParameters)?;
        leftover(tests, ThresholdsError::ExtraTests)?;
        leftover(min_sample_sizes, ThresholdsError::ExtraMinSampleSizes)?;
        leftover(max_sample_sizes, ThresholdsError::ExtraMaxSampleSizes)?;
        leftover(windows, ThresholdsError::ExtraWindows)?;
        leftover(lower_boundaries, ThresholdsError::ExtraLowerBoundaries)?;
        leftover(upper_boundaries, ThresholdsError::ExtraUpperBoundaries)?;
        leftover(significances, ThresholdsError::ExtraSignificances)?;
        leftover(confirmations, ThresholdsError::ExtraConfirmations)?;

        Ok(Self {
            models: Models::new(declared)?,
            reset: thresholds_reset,
        })
    }
}

/// Refuse the values of an option that no measure is left to take.
fn leftover<T>(
    values: impl Iterator<Item = T>,
    extra: impl FnOnce(Vec<T>) -> ThresholdsError,
) -> Result<(), ThresholdsError> {
    let values = values.collect::<Vec<_>>();
    if values.is_empty() {
        Ok(())
    } else {
        Err(extra(values))
    }
}

impl Thresholds {
    /// The thresholds of a report read at the version it declares.
    pub fn at(
        &self,
        declared: DeclaredBmfVersion,
    ) -> Result<Option<JsonReportThresholds>, ThresholdsError> {
        let models = self
            .models
            .as_ref()
            .map(|models| models.at(declared))
            .transpose()?;
        Ok(if models.is_none() && !self.reset {
            None
        } else {
            Some(JsonReportThresholds {
                models,
                reset: self.reset.then_some(true),
            })
        })
    }
}

/// The BMF version 1 list once any threshold gives a metric or parameters, or a model that belongs
/// in the changepoint slot, else the version 0 map, whose models all belong in the metric slot and
/// which a report read at version 1 skips with a warning.
#[derive(Debug, Clone)]
enum Models {
    Map(JsonReportThresholdModels),
    /// The list, and the threshold a version 0 refusal names.
    List(JsonReportThresholdModels, NeedsVersion1),
}

/// The threshold that puts the flags in the BMF version 1 list, which a version 0 refusal names.
#[derive(Debug, Clone)]
enum NeedsVersion1 {
    /// The first threshold whose model checks a line, which no version 0 report can hold.
    Changepoint(MeasureNameId),
    /// The first threshold, once any gives a metric or parameters and none checks a line.
    Metric(MeasureNameId),
}

impl Models {
    fn new(declared: Vec<Declared>) -> Result<Option<Self>, ThresholdsError> {
        let Some(first) = declared.first() else {
            return Ok(None);
        };
        if let Some(threshold) = declared.iter().find(|threshold| {
            threshold.slot == ModelSlot::ChangepointModel && threshold.metric.is_none()
        }) {
            return Err(ThresholdsError::ChangepointMissingMetric(
                threshold.measure.clone(),
            ));
        }
        let needs_version_1 = if let Some(threshold) = declared
            .iter()
            .find(|threshold| threshold.slot == ModelSlot::ChangepointModel)
        {
            Some(NeedsVersion1::Changepoint(threshold.measure.clone()))
        } else if declared
            .iter()
            .any(|threshold| threshold.metric.is_some() || threshold.parameters.is_some())
        {
            Some(NeedsVersion1::Metric(first.measure.clone()))
        } else {
            None
        };
        Ok(Some(if let Some(needs_version_1) = needs_version_1 {
            Self::List(
                JsonReportThresholdModels::List(
                    declared
                        .into_iter()
                        .map(Declared::into_entry)
                        .collect::<Result<_, _>>()?,
                ),
                needs_version_1,
            )
        } else {
            Self::Map(JsonReportThresholdModels::Map(
                declared
                    .into_iter()
                    .map(|threshold| (threshold.measure.to_string(), threshold.model.into()))
                    .collect(),
            ))
        }))
    }

    fn at(
        &self,
        declared: DeclaredBmfVersion,
    ) -> Result<JsonReportThresholdModels, ThresholdsError> {
        let (Self::Map(models) | Self::List(models, _)) = self;
        if let Self::List(_, needs_version_1) = self
            && declared.version() != BmfVersion::V1
        {
            return Err(match (needs_version_1.clone(), declared) {
                (NeedsVersion1::Metric(measure), DeclaredBmfVersion::Adapter(_)) => {
                    ThresholdsError::MetricWithJsonV0(measure)
                },
                (NeedsVersion1::Metric(measure), DeclaredBmfVersion::Project(_)) => {
                    ThresholdsError::MetricAtVersion0(measure)
                },
                (NeedsVersion1::Changepoint(measure), DeclaredBmfVersion::Adapter(_)) => {
                    ThresholdsError::ChangepointWithJsonV0(measure)
                },
                (NeedsVersion1::Changepoint(measure), DeclaredBmfVersion::Project(_)) => {
                    ThresholdsError::ChangepointAtVersion0(measure)
                },
            });
        }
        Ok(models.clone())
    }
}

/// One threshold the flags declare.
struct Declared {
    measure: MeasureNameId,
    metric: Option<MetricName>,
    parameters: Option<ParameterSet>,
    /// The server routes a model to its slot by its test, so only the shape of the body needs it.
    slot: ModelSlot,
    model: Model,
}

impl Declared {
    fn into_entry(self) -> Result<JsonReportThresholdEntry, ThresholdsError> {
        let Self {
            measure,
            metric,
            parameters,
            model,
            ..
        } = self;
        let metric = metric.ok_or_else(|| ThresholdsError::MissingMetric(measure.clone()))?;
        // The client spells a filter as plain JSON, so the one set travels through it.
        let parameters = parameters
            .map(|set| {
                serde_json::to_value(ParameterFilter::new(vec![set]))
                    .and_then(serde_json::from_value)
            })
            .transpose()
            .map_err(|err| ThresholdsError::BadParameters {
                measure: measure.clone(),
                err,
            })?;
        Ok(JsonReportThresholdEntry {
            measure: measure.into(),
            metric: metric.into(),
            model: model.into(),
            parameters,
        })
    }
}

#[cfg(test)]
mod tests {
    use clap::Parser as _;

    use bencher_json::{BmfVersion, MAX_PARAMETER_KEYS};

    use super::{DeclaredBmfVersion, Thresholds, ThresholdsError};
    use crate::parser::project::report::CliReportThresholds;

    // Every threshold gives every option, with an underscore for the one it goes without.
    const LATENCY: [&str; 8] = [
        "--threshold-measure",
        "latency",
        "--threshold-test",
        "t_test",
        "--threshold-lower-boundary",
        "_",
        "--threshold-upper-boundary",
        "0.99",
    ];
    const CHANGEPOINT: [&str; 10] = [
        "--threshold-measure",
        "latency",
        "--threshold-test",
        "changepoint",
        "--threshold-lower-boundary",
        "_",
        "--threshold-upper-boundary",
        "0.05",
        "--threshold-max-sample-size",
        "50",
    ];
    const THROUGHPUT: [&str; 8] = [
        "--threshold-measure",
        "throughput",
        "--threshold-test",
        "t_test",
        "--threshold-lower-boundary",
        "0.99",
        "--threshold-upper-boundary",
        "_",
    ];

    // Without a metric the flags send the BMF version 0 map at either version, as they always
    // have, and a report read at version 1 skips it with a warning.
    // Kills: plain flags refused, or sent as a list, at either version.
    #[test]
    fn thresholds_without_a_metric_are_a_map() {
        let flags = [LATENCY.as_slice(), THROUGHPUT.as_slice()].concat();
        for bmf_version in [BmfVersion::V0, BmfVersion::V1] {
            assert_eq!(
                thresholds_at(&flags, bmf_version).unwrap(),
                serde_json::json!({
                    "models": {
                        "latency": model("upper_boundary"),
                        "throughput": model("lower_boundary"),
                    },
                }),
                "{bmf_version}"
            );
        }
    }

    // A report read at BMF version 0 refuses a metric or parameters on any threshold, and names
    // the first threshold and the move to version 1.
    // Kills: no refusal at version 0, a refusal of metrics alone, and a refusal that names another
    // threshold.
    #[test]
    fn thresholds_at_version_0_refuse_a_metric_or_parameters() {
        for (latency, throughput) in [
            (
                ["--threshold-metric", "p99", "--threshold-parameters", "_"],
                ["--threshold-metric", "value", "--threshold-parameters", "_"],
            ),
            (
                ["--threshold-metric", "value", "--threshold-parameters", "_"],
                [
                    "--threshold-metric",
                    "value",
                    "--threshold-parameters",
                    r#"{"size": 1}"#,
                ],
            ),
        ] {
            let flags = [
                LATENCY.as_slice(),
                &latency,
                THROUGHPUT.as_slice(),
                &throughput,
            ]
            .concat();
            let err = thresholds_at(&flags, BmfVersion::V0).unwrap_err();
            assert!(
                matches!(&err, ThresholdsError::MetricAtVersion0(measure) if measure.to_string() == "latency"),
                "{err}"
            );
            assert!(
                err.to_string()
                    .contains("`bencher project update --bmf-version 1`"),
                "{err}"
            );
        }
    }

    // A metric sends the BMF version 1 list, each entry with its own metric and its parameters as
    // a filter of one set, an elided parameters option leaves its entry checking every variant, and
    // the reset flag still travels beside the list.
    #[test]
    fn thresholds_with_a_metric_are_a_list() {
        let flags = [
            LATENCY.as_slice(),
            &[
                "--threshold-metric",
                "p99",
                "--threshold-parameters",
                r#"{"size": 1, "mode": "fast"}"#,
            ],
            THROUGHPUT.as_slice(),
            &[
                "--threshold-metric",
                "value",
                "--threshold-parameters",
                "_",
                "--thresholds-reset",
            ],
        ]
        .concat();
        assert_eq!(
            thresholds(&flags).unwrap(),
            serde_json::json!({
                "models": [
                    {
                        "measure": "latency",
                        "metric": "p99",
                        "parameters": [{ "mode": "fast", "size": 1.0 }],
                        "model": model("upper_boundary"),
                    },
                    {
                        "measure": "throughput",
                        "metric": "value",
                        "model": model("lower_boundary"),
                    },
                ],
                "reset": true,
            })
        );
    }

    // Once any threshold gives a metric or parameters, every threshold needs a metric, and the
    // refusal names the measure that has none, as the flags are read, before the version is known.
    // Kills: a refusal that names another measure, and one deferred until the thresholds are built
    // at a version.
    #[test]
    fn thresholds_in_a_list_each_need_a_metric() {
        for (latency, throughput, missing) in [
            (
                ["--threshold-metric", "p99"],
                ["--threshold-metric", "_"],
                "throughput",
            ),
            (
                ["--threshold-metric", "_"],
                ["--threshold-parameters", r#"{"size": 1}"#],
                "latency",
            ),
        ] {
            let flags = [
                LATENCY.as_slice(),
                &latency,
                THROUGHPUT.as_slice(),
                &throughput,
            ]
            .concat();
            let err = Thresholds::try_from(parse(&flags)).unwrap_err();
            assert!(
                matches!(&err, ThresholdsError::MissingMetric(measure) if measure.to_string() == missing),
                "{err}"
            );
        }
    }

    // A metric or parameters option with no measure left to pair with is refused.
    #[test]
    fn thresholds_refuse_a_dangling_metric_or_parameters() {
        let metrics = [
            LATENCY.as_slice(),
            &["--threshold-metric", "p99", "--threshold-metric", "value"],
        ]
        .concat();
        assert!(matches!(
            thresholds(&metrics),
            Err(ThresholdsError::ExtraMetrics(_))
        ));
        let parameters = [
            LATENCY.as_slice(),
            &[
                "--threshold-metric",
                "p99",
                "--threshold-parameters",
                "_",
                "--threshold-parameters",
                "_",
            ],
        ]
        .concat();
        assert!(matches!(
            thresholds(&parameters),
            Err(ThresholdsError::ExtraParameters(_))
        ));
    }

    // Kills a parameters option read without the key cap: the option is input, so it is refused.
    #[test]
    fn thresholds_refuse_parameters_past_the_key_cap() {
        let set = |count: usize| {
            let keys = (0..count)
                .map(|key| format!(r#""k{key}":{key}"#))
                .collect::<Vec<_>>()
                .join(",");
            format!("{{{keys}}}")
        };
        let (at_the_cap, past_the_cap) = (set(MAX_PARAMETER_KEYS), set(MAX_PARAMETER_KEYS + 1));
        let flags = |set: &str| {
            [LATENCY.as_slice(), &["--threshold-metric", "p99"]]
                .concat()
                .into_iter()
                .map(ToOwned::to_owned)
                .chain(["--threshold-parameters".to_owned(), set.to_owned()])
                .collect::<Vec<String>>()
        };
        let at_the_cap = flags(&at_the_cap);
        thresholds(&at_the_cap.iter().map(String::as_str).collect::<Vec<_>>())
            .expect("Failed to read parameters at the cap");
        assert!(
            Cli::try_parse_from(std::iter::once("bencher".to_owned()).chain(flags(&past_the_cap)))
                .is_err()
        );
    }

    // A group with the changepoint test checks a line, so it sends the BMF version 1 list, with its
    // significance, and a metric group and a changepoint group for one key are two entries.
    #[test]
    fn a_changepoint_group_goes_in_the_list() {
        let flags = [
            LATENCY.as_slice(),
            &[
                "--threshold-metric",
                "p99",
                "--threshold-max-sample-size",
                "_",
                "--threshold-significance",
                "_",
            ],
            CHANGEPOINT.as_slice(),
            &[
                "--threshold-metric",
                "p99",
                "--threshold-significance",
                "0.001",
            ],
        ]
        .concat();
        assert_eq!(
            thresholds(&flags).unwrap(),
            serde_json::json!({
                "models": [
                    {
                        "measure": "latency",
                        "metric": "p99",
                        "model": model("upper_boundary"),
                    },
                    {
                        "measure": "latency",
                        "metric": "p99",
                        "model": {
                            "test": "changepoint",
                            "upper_boundary": 0.05,
                            "max_sample_size": 50,
                            "significance": 0.001,
                        },
                    },
                ],
            })
        );
    }

    // A report read at BMF version 0 refuses a changepoint group, and the refusal names the first
    // changepoint model, not the metric the group must give, for the project and the adapter alike.
    // Kills: the metric refusal for a changepoint group, a refusal that names the first threshold
    // when it checks a metric, and the project's words for the adapter.
    #[test]
    fn thresholds_at_version_0_refuse_a_changepoint_model() {
        let flags = [
            THROUGHPUT.as_slice(),
            &[
                "--threshold-metric",
                "value",
                "--threshold-max-sample-size",
                "_",
                "--threshold-significance",
                "_",
            ],
            CHANGEPOINT.as_slice(),
            &[
                "--threshold-metric",
                "p99",
                "--threshold-significance",
                "0.001",
            ],
        ]
        .concat();
        let thresholds = Thresholds::try_from(parse(&flags)).unwrap();
        let err = thresholds
            .at(DeclaredBmfVersion::Project(BmfVersion::V0))
            .unwrap_err();
        assert!(
            matches!(&err, ThresholdsError::ChangepointAtVersion0(measure) if measure.to_string() == "latency"),
            "{err}"
        );
        assert!(
            err.to_string()
                .contains("`bencher project update --bmf-version 1`"),
            "{err}"
        );
        let err = thresholds
            .at(DeclaredBmfVersion::Adapter(BmfVersion::V0))
            .unwrap_err();
        assert!(
            matches!(&err, ThresholdsError::ChangepointWithJsonV0(measure) if measure.to_string() == "latency"),
            "{err}"
        );
        thresholds
            .at(DeclaredBmfVersion::Adapter(BmfVersion::V1))
            .expect("Failed to send a changepoint group at version 1");
    }

    // The list needs a metric for every entry, so a changepoint group needs one too, and its
    // refusal names the changepoint model ahead of any metric group without a metric, since no
    // other threshold gave the metric that a plain missing metric refusal would blame.
    // Kills: the plain missing metric refusal for a changepoint group, and one that names the
    // first threshold.
    #[test]
    fn a_changepoint_group_needs_a_metric() {
        for flags in [
            [
                CHANGEPOINT.as_slice(),
                &["--threshold-significance", "0.001"],
            ]
            .concat(),
            [
                THROUGHPUT.as_slice(),
                &[
                    "--threshold-max-sample-size",
                    "_",
                    "--threshold-significance",
                    "_",
                ],
                CHANGEPOINT.as_slice(),
                &["--threshold-significance", "0.001"],
            ]
            .concat(),
        ] {
            let err = Thresholds::try_from(parse(&flags)).unwrap_err();
            assert!(
                matches!(&err, ThresholdsError::ChangepointMissingMetric(measure) if measure.to_string() == "latency"),
                "{err}"
            );
            assert!(err.to_string().contains("BMF version 1"), "{err}");
        }
    }

    // A changepoint group sends the count of confirming scans it names.
    #[test]
    fn a_changepoint_group_sends_its_confirmations() {
        let flags = [
            CHANGEPOINT.as_slice(),
            &[
                "--threshold-metric",
                "p99",
                "--threshold-significance",
                "0.001",
                "--threshold-confirmations",
                "3",
            ],
        ]
        .concat();
        assert_eq!(
            thresholds(&flags).unwrap(),
            serde_json::json!({
                "models": [
                    {
                        "measure": "latency",
                        "metric": "p99",
                        "model": {
                            "test": "changepoint",
                            "upper_boundary": 0.05,
                            "max_sample_size": 50,
                            "significance": 0.001,
                            "confirmations": 3,
                        },
                    },
                ],
            })
        );
    }

    // A count of confirming scans with no group left to pair with is refused, and so is one on a
    // metric test, and one out of its range is refused as the flag is read.
    #[test]
    fn thresholds_refuse_a_dangling_or_misplaced_confirmations() {
        let dangling = [
            LATENCY.as_slice(),
            &[
                "--threshold-confirmations",
                "_",
                "--threshold-confirmations",
                "5",
            ],
        ]
        .concat();
        assert!(matches!(
            thresholds(&dangling),
            Err(ThresholdsError::ExtraConfirmations(_))
        ));
        let misplaced = [LATENCY.as_slice(), &["--threshold-confirmations", "5"]].concat();
        let err = thresholds(&misplaced).unwrap_err();
        assert!(
            matches!(&err, ThresholdsError::BadModel { .. })
                && err.to_string().contains("`confirmations`"),
            "{err}"
        );
        for out_of_range in ["0", "21"] {
            let flags = [
                LATENCY.as_slice(),
                &["--threshold-confirmations", out_of_range],
            ]
            .concat();
            let err = Cli::try_parse_from(std::iter::once("bencher").chain(flags))
                .err()
                .expect("the flag is refused");
            assert!(err.to_string().contains("`confirmations`"), "{err}");
        }
    }

    // A significance with no group left to pair with is refused, and so is one on a metric test.
    #[test]
    fn thresholds_refuse_a_dangling_or_misplaced_significance() {
        let dangling = [
            LATENCY.as_slice(),
            &[
                "--threshold-significance",
                "_",
                "--threshold-significance",
                "0.001",
            ],
        ]
        .concat();
        assert!(matches!(
            thresholds(&dangling),
            Err(ThresholdsError::ExtraSignificances(_))
        ));
        let misplaced = [LATENCY.as_slice(), &["--threshold-significance", "0.001"]].concat();
        let err = thresholds(&misplaced).unwrap_err();
        assert!(
            matches!(&err, ThresholdsError::BadModel { .. })
                && err.to_string().contains("`significance`"),
            "{err}"
        );
    }

    #[derive(clap::Parser)]
    struct Cli {
        #[clap(flatten)]
        thresholds: CliReportThresholds,
    }

    /// The thresholds the flags send on a report read at BMF version 1, as the request body
    /// carries them.
    fn thresholds(flags: &[&str]) -> Result<serde_json::Value, ThresholdsError> {
        thresholds_at(flags, BmfVersion::V1)
    }

    fn thresholds_at(
        flags: &[&str],
        bmf_version: BmfVersion,
    ) -> Result<serde_json::Value, ThresholdsError> {
        Thresholds::try_from(parse(flags))?
            .at(DeclaredBmfVersion::Project(bmf_version))
            .map(|thresholds| serde_json::to_value(thresholds).unwrap())
    }

    fn parse(flags: &[&str]) -> CliReportThresholds {
        Cli::try_parse_from(std::iter::once("bencher").chain(flags.iter().copied()))
            .unwrap()
            .thresholds
    }

    fn model(boundary: &str) -> serde_json::Value {
        serde_json::json!({ "test": "t_test", boundary: 0.99 })
    }
}
