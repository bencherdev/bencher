use std::collections::{HashMap, hash_map::Entry};

use bencher_json::{
    BenchmarkNameId, JsonNewMetric, MeasureNameId, ParameterSet,
    project::{metric::Mean, report::JsonFold},
};

use super::{CombinedKind, OrdKind, results_reducer::ResultsReducer};

/// A BMF v0 results payload, by benchmark and parameters, with every measure
/// spelling out a metric triple.
///
/// A harness writes one variant per benchmark, with empty parameters, and a
/// runner's counts are a variant for each ring.
///
/// Fold is defined here and nowhere else, so a BMF v1 payload can never be
/// folded: the mean of per iteration `p99` values is not the `p99` of the pooled
/// sample, and this product does not invent that statistic. The only way in is
/// [`super::AdapterResultsArray::foldable`], which refuses a v1 payload outright.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FoldableResults {
    pub inner: FoldableMap,
}

pub type FoldableMap = HashMap<(BenchmarkNameId, ParameterSet), FoldableMetrics>;

pub type FoldableMetrics = HashMap<MeasureNameId, JsonNewMetric>;

impl From<FoldableMap> for FoldableResults {
    fn from(inner: FoldableMap) -> Self {
        Self { inner }
    }
}

impl FoldableResults {
    /// These results with each metric of `other` combined into its own, which costs the size of
    /// `other` alone, so a fold of many payloads costs their size together.
    fn combined(mut self, other: Self, kind: CombinedKind) -> Self {
        for (variant, other_metrics) in other.inner {
            match self.inner.entry(variant) {
                Entry::Occupied(mut metrics) => {
                    combine_metrics(metrics.get_mut(), other_metrics, kind);
                },
                Entry::Vacant(metrics) => {
                    metrics.insert(other_metrics);
                },
            }
        }
        self
    }
}

fn combine_metrics(metrics: &mut FoldableMetrics, other: FoldableMetrics, kind: CombinedKind) {
    for (measure, other_metric) in other {
        match metrics.entry(measure) {
            Entry::Occupied(mut entry) => {
                let metric = *entry.get();
                entry.insert(match kind {
                    CombinedKind::Ord(OrdKind::Min) => metric.min(other_metric),
                    CombinedKind::Ord(OrdKind::Max) => metric.max(other_metric),
                    CombinedKind::Add => metric + other_metric,
                });
            },
            Entry::Vacant(entry) => {
                entry.insert(other_metric);
            },
        }
    }
}

impl std::ops::Add for FoldableResults {
    type Output = Self;

    fn add(self, rhs: Self) -> Self {
        self.combined(rhs, CombinedKind::Add)
    }
}

impl std::iter::Sum for FoldableResults {
    fn sum<I>(iter: I) -> Self
    where
        I: Iterator<Item = Self>,
    {
        iter.into_iter()
            .fold(FoldableMap::new().into(), |results: Self, other| {
                results + other
            })
    }
}

impl std::ops::Div<usize> for FoldableResults {
    type Output = Self;

    fn div(self, rhs: usize) -> Self::Output {
        self.inner
            .into_iter()
            .map(|(variant, metrics)| {
                (
                    variant,
                    metrics
                        .into_iter()
                        .map(|(measure, metric)| (measure, metric / rhs))
                        .collect(),
                )
            })
            .collect::<FoldableMap>()
            .into()
    }
}

impl Mean for FoldableResults {}

/// Every results payload in a report, once each has been proven BMF v0.
#[derive(Debug, Clone)]
pub struct FoldableResultsArray {
    pub inner: Vec<FoldableResults>,
}

impl FoldableResultsArray {
    pub fn min(self) -> FoldableResults {
        self.ord(OrdKind::Min)
    }

    pub fn max(self) -> FoldableResults {
        self.ord(OrdKind::Max)
    }

    fn ord(self, ord_kind: OrdKind) -> FoldableResults {
        self.inner.into_iter().fold(
            FoldableMap::new().into(),
            |results: FoldableResults, other_results| {
                results.combined(other_results, CombinedKind::Ord(ord_kind))
            },
        )
    }

    pub fn mean(self) -> FoldableResults {
        FoldableResults::mean(self.inner).unwrap_or_default()
    }

    pub fn median(self) -> FoldableResults {
        ResultsReducer::from(self)
            .inner
            .into_iter()
            .map(|(variant, measures)| (variant, measures.median()))
            .collect::<FoldableMap>()
            .into()
    }

    pub fn fold(self, fold: JsonFold) -> FoldableResults {
        if self.inner.is_empty() {
            return FoldableResults::default();
        }

        match fold {
            JsonFold::Min => self.min(),
            JsonFold::Max => self.max(),
            JsonFold::Mean => self.mean(),
            JsonFold::Median => self.median(),
        }
    }
}

#[cfg(test)]
mod test_foldable {
    use bencher_json::{
        BmfVersion, ParameterSet,
        project::report::{Adapter, JsonFold},
    };
    use ordered_float::OrderedFloat;
    use pretty_assertions::assert_eq;

    use super::FoldableResults;
    use crate::{AdapterResultsArray, Settings};

    const V0_TEN: &str = r#"{"bench": {"latency": {"value": 10.0, "lower_value": 9.0}}}"#;
    const V0_TWENTY: &str = r#"{"bench": {"latency": {"value": 20.0, "lower_value": 19.0}}}"#;
    const V1_P99: &str = r#"{"bench": [{"measures": {"latency": {"p99": 10.0}}}]}"#;
    const V1_TRIPLE: &str = r#"{"bench": [{"measures": {"latency": {"value": 20.0}}}]}"#;
    /// The one payload both JSON leaves claim.
    const EMPTY: &str = "{}";

    fn results_array(results_array: &[&str]) -> AdapterResultsArray {
        results_array_at(results_array, BmfVersion::V0)
    }

    fn results_array_at(results_array: &[&str], bmf_version: BmfVersion) -> AdapterResultsArray {
        AdapterResultsArray::new(
            results_array,
            Adapter::Json,
            Settings::new(None, bmf_version),
        )
        .expect("Failed to convert results")
    }

    fn latency(results: &FoldableResults) -> OrderedFloat<f64> {
        value_of("latency", results)
    }

    fn value_of(measure: &str, results: &FoldableResults) -> OrderedFloat<f64> {
        results
            .inner
            .get(&(
                "bench".parse().expect("Failed to parse benchmark name"),
                ParameterSet::default(),
            ))
            .expect("Missing benchmark")
            .get(&measure.parse().expect("Failed to parse measure name"))
            .expect("Missing measure")
            .value
    }

    /// Fold over BMF v0 across iterations is exactly what it has always been.
    #[test]
    fn fold_v0_across_iterations() {
        for (fold, expected) in [
            (JsonFold::Min, 10.0),
            (JsonFold::Max, 20.0),
            (JsonFold::Mean, 15.0),
            (JsonFold::Median, 15.0),
        ] {
            let foldable = results_array(&[V0_TEN, V0_TWENTY])
                .foldable()
                .expect("BMF v0 results are foldable");
            assert_eq!(latency(&foldable.fold(fold)), OrderedFloat::from(expected));
        }
    }

    /// An empty payload declared as version 0 is a v0 payload, so it folds beside
    /// the v0 iterations exactly as it always has, empty iteration and all: the
    /// mean divides by the length of the array.
    #[test]
    fn fold_v0_with_an_empty_iteration() {
        for (fold, expected) in [
            (JsonFold::Min, 10.0),
            (JsonFold::Max, 20.0),
            (JsonFold::Mean, 10.0),
            (JsonFold::Median, 15.0),
        ] {
            let foldable = results_array(&[EMPTY, V0_TEN, V0_TWENTY])
                .foldable()
                .expect("BMF v0 results are foldable");
            assert_eq!(
                latency(&foldable.fold(fold)),
                OrderedFloat::from(expected),
                "{fold:?}"
            );
        }
    }

    /// A measure that only a later iteration holds folds as in a payload of its
    /// own, beside one that every iteration holds. The mean still divides by the
    /// length of the array.
    ///
    /// Kills: a fold that drops a measure that its first iteration lacks.
    #[test]
    fn fold_v0_with_a_measure_of_a_later_iteration() {
        const V0_BOTH: &str =
            r#"{"bench": {"latency": {"value": 20.0}, "throughput": {"value": 8.0}}}"#;
        for (fold, expected_latency, expected_throughput) in [
            (JsonFold::Min, 10.0, 8.0),
            (JsonFold::Max, 20.0, 8.0),
            (JsonFold::Mean, 15.0, 4.0),
            (JsonFold::Median, 15.0, 8.0),
        ] {
            let folded = results_array(&[V0_TEN, V0_BOTH])
                .foldable()
                .expect("BMF v0 results are foldable")
                .fold(fold);
            assert_eq!(
                latency(&folded),
                OrderedFloat::from(expected_latency),
                "{fold:?}"
            );
            assert_eq!(
                value_of("throughput", &folded),
                OrderedFloat::from(expected_throughput),
                "{fold:?}"
            );
        }
    }

    /// Fold is not supported for BMF v1: the mean of per iteration `p99` values
    /// is not the `p99` of the pooled sample. Refusal is by construction, since
    /// `fold` exists only on the foldable array a v1 payload cannot become.
    #[test]
    fn fold_refuses_v1() {
        drop(
            results_array_at(&[V1_P99], BmfVersion::V1)
                .foldable()
                .unwrap_err(),
        );
    }

    /// Refusal keys on the payload version, not on which names a measure happens
    /// to carry: a v1 payload spelling only the conventional names is still v1.
    #[test]
    fn fold_refuses_v1_conventional_names() {
        drop(
            results_array_at(&[V1_TRIPLE], BmfVersion::V1)
                .foldable()
                .unwrap_err(),
        );
    }

    /// An empty payload declared as version 1 is a v1 payload, so it refuses fold
    /// like any other.
    #[test]
    fn fold_refuses_an_empty_v1_payload() {
        drop(
            results_array_at(&[EMPTY], BmfVersion::V1)
                .foldable()
                .unwrap_err(),
        );
    }

    /// A refused array comes back untouched, so the caller can ingest unfolded.
    #[test]
    fn fold_hands_back_a_refused_array() {
        let results_array = results_array_at(&[V1_P99, V1_TRIPLE], BmfVersion::V1);
        let expected = results_array.inner.clone();
        let returned = results_array
            .foldable()
            .expect_err("BMF v1 is not foldable");
        assert_eq!(returned.inner, expected);
    }
}
