use std::{
    collections::{BTreeMap, HashSet, btree_map},
    hash::{BuildHasher as _, Hash, RandomState},
};

use bencher_json::{
    BenchmarkNameId, BmfVersion, JsonNewMetric, MeasureNameId, MetricName, ParameterSet,
    project::{metric::Median as _, report::JsonFold},
};

use super::{
    adapter_metrics::AdapterMetric,
    adapter_results::{AdapterResults, ResultsMap, Skipped},
    small_map::SmallMap,
};

/// A fold of BMF v0 payloads that come one after another, which holds only what the fold needs of
/// them, and only the first measures of them, by benchmark, variant, and measure.
///
/// Fold is defined here and nowhere else, so a BMF v1 payload can never be folded: the mean of per
/// iteration `p99` values is not the `p99` of the pooled sample, and this product does not invent
/// that statistic. The only way in is [`Self::new`], which makes no fold at v1.
#[derive(Debug)]
pub struct Folding {
    fold: JsonFold,
    /// How many of the first measures the folded results need.
    most: usize,
    /// How many payloads are folded, which a mean divides by.
    payloads: usize,
    variants: BTreeMap<(BenchmarkNameId, ParameterSet), SmallMap<MeasureNameId, Folded>>,
    /// How many measures the variants hold, where a variant that holds none counts as 1.
    held: usize,
    dropped: Dropped,
}

impl Folding {
    /// A fold of nothing yet, whose results are the first `most` measures, or `None` at BMF v1,
    /// which does not fold.
    pub fn new(fold: JsonFold, bmf_version: BmfVersion, most: usize) -> Option<Self> {
        (bmf_version == BmfVersion::V0).then(|| Self {
            fold,
            most,
            payloads: 0,
            variants: BTreeMap::new(),
            held: 0,
            dropped: Dropped::default(),
        })
    }

    /// Fold one more payload, read at BMF v0, into those before it.
    pub fn add(&mut self, results: AdapterResults) {
        self.payloads += 1;
        for (benchmark, entries) in results.inner {
            for (parameters, metrics) in entries {
                let measures = match self.variants.entry((benchmark.clone(), parameters)) {
                    btree_map::Entry::Occupied(variant) => variant.into_mut(),
                    btree_map::Entry::Vacant(variant) => {
                        self.held += 1;
                        variant.insert(SmallMap::default())
                    },
                };
                let before = measures.len().max(1);
                for (measure, metric) in metrics.inner {
                    if let Some(metric) = metric.triple() {
                        measures.or_default(measure).add(self.fold, metric);
                    }
                }
                self.held += measures.len().max(1) - before;
            }
        }
        // Not after each payload, since it goes through all that is held.
        if self.held > 2 * self.most {
            self.drop_the_rest();
        }
    }

    /// Hold only the first `most` measures. Whatever is folded later, the others are never among
    /// the first ones, so none of those is folded from only a part of the payloads.
    fn drop_the_rest(&mut self) {
        let Self {
            most,
            variants,
            held,
            dropped,
            ..
        } = self;
        let most = *most;
        *held = 0;
        variants.retain(|variant, measures| {
            if measures.is_empty() {
                *held += 1;
                return *held <= most || {
                    dropped.variant(variant);
                    false
                };
            }
            measures.retain(|measure, folded| {
                *held += 1;
                *held <= most || {
                    dropped.metrics(variant, measure, folded);
                    false
                }
            });
            !measures.is_empty()
        });
        *held = most.min(*held);
    }

    /// The payloads folded into one, if there were any, and what is left out of it.
    pub fn finish(mut self) -> (Option<AdapterResults>, Skipped) {
        self.drop_the_rest();
        let Self {
            fold,
            most: _,
            payloads,
            variants,
            held: _,
            dropped,
        } = self;
        let mut results = ResultsMap::new();
        for ((benchmark, parameters), measures) in variants {
            let metrics = results.entry(benchmark).or_default().or_default(parameters);
            for (measure, folded) in measures {
                if let Some(metric) = folded.finish(fold, payloads) {
                    metrics.inner.insert(measure, AdapterMetric::from(metric));
                }
            }
        }
        ((payloads > 0).then(|| results.into()), dropped.skipped())
    }
}

/// What a fold holds of a measure at a variant: every metric for a median, else the one that all of
/// them so far fold into.
#[derive(Debug, Default)]
struct Folded(Vec<JsonNewMetric>);

impl Folded {
    fn add(&mut self, fold: JsonFold, metric: JsonNewMetric) {
        let Some(held) = self.0.last_mut() else {
            self.0.reserve_exact(1);
            self.0.push(metric);
            return;
        };
        match fold {
            JsonFold::Min => *held = (*held).min(metric),
            JsonFold::Max => *held = (*held).max(metric),
            JsonFold::Mean => *held = *held + metric,
            JsonFold::Median => self.0.push(metric),
        }
    }

    fn finish(mut self, fold: JsonFold, payloads: usize) -> Option<JsonNewMetric> {
        match fold {
            JsonFold::Min | JsonFold::Max => self.0.pop(),
            JsonFold::Mean => self.0.pop().map(|sum| sum / payloads),
            JsonFold::Median => JsonNewMetric::median(self.0),
        }
    }
}

/// What a fold leaves out, each counted once however many payloads hold it: the metrics, and the
/// variants of a payload that measured nothing. Only a hash of each is kept, as there can be many
/// more of them than of what is held.
#[derive(Debug, Default)]
struct Dropped {
    hasher: RandomState,
    variants: HashSet<u64>,
    metrics: HashSet<u64>,
}

impl Dropped {
    fn variant<V: Hash>(&mut self, variant: V) {
        self.variants.insert(self.hasher.hash_one(variant));
    }

    fn metrics<V: Hash + Copy>(&mut self, variant: V, measure: &MeasureNameId, folded: &Folded) {
        for metric in &folded.0 {
            for name in AdapterMetric::from(*metric).inner.keys() {
                let metric: (V, &MeasureNameId, &MetricName) = (variant, measure, name);
                self.metrics.insert(self.hasher.hash_one(metric));
            }
        }
    }

    fn skipped(&self) -> Skipped {
        Skipped {
            variants: self.variants.len(),
            metrics: self.metrics.len(),
            ..Skipped::default()
        }
    }
}

#[cfg(test)]
mod test_folding {
    use std::collections::BTreeMap;

    use bencher_json::{
        BmfVersion, JsonNewMetric, ParameterSet,
        project::{
            metric::{Mean as _, Median as _},
            report::{Adapter, JsonFold},
        },
    };
    use hegel::{TestCase, generators as gs};
    use ordered_float::OrderedFloat;
    use pretty_assertions::assert_eq;

    use super::Folding;
    use crate::{
        AdapterResults, AdapterResultsArray, Settings,
        results::{
            adapter_metrics::AdapterMetric,
            adapter_results::{ResultsMap, Skipped},
            small_map::SmallMap,
        },
    };

    const FOLDS: [JsonFold; 4] = [
        JsonFold::Min,
        JsonFold::Max,
        JsonFold::Mean,
        JsonFold::Median,
    ];

    const V0_TEN: &str = r#"{"bench": {"latency": {"value": 10.0, "lower_value": 9.0}}}"#;
    const V0_TWENTY: &str = r#"{"bench": {"latency": {"value": 20.0, "lower_value": 19.0}}}"#;
    /// The one payload both JSON leaves claim.
    const EMPTY: &str = "{}";

    fn fold(fold: JsonFold, most: usize, payloads: &[&str]) -> (Option<AdapterResults>, Skipped) {
        let settings = Settings::new(None, BmfVersion::V0);
        let results = AdapterResultsArray::new(payloads, Adapter::Json, settings)
            .expect("Failed to convert results");
        let mut folding =
            Folding::new(fold, BmfVersion::V0, most).expect("BMF v0 results are foldable");
        for results in results.inner {
            folding.add(results);
        }
        folding.finish()
    }

    /// The value of a measure of the benchmark, once every payload is folded.
    fn value_of(measure: &str, json_fold: JsonFold, payloads: &[&str]) -> OrderedFloat<f64> {
        let (results, skipped) = fold(json_fold, usize::MAX >> 1, payloads);
        assert_eq!(skipped, Skipped::default());
        results
            .expect("Missing results")
            .entry(&"bench".parse().expect("Failed to parse benchmark name"))
            .expect("Missing benchmark")
            .get(measure)
            .expect("Missing measure")
            .value
    }

    /// Fold over BMF v0 across iterations is exactly what it has always been.
    #[test]
    fn fold_v0_across_iterations() {
        for (fold, expected) in FOLDS.into_iter().zip([10.0, 20.0, 15.0, 15.0]) {
            assert_eq!(
                value_of("latency", fold, &[V0_TEN, V0_TWENTY]),
                OrderedFloat::from(expected)
            );
        }
    }

    /// An empty payload declared as version 0 is a v0 payload, so it folds beside
    /// the v0 iterations exactly as it always has, empty iteration and all: the
    /// mean divides by the length of the array.
    #[test]
    fn fold_v0_with_an_empty_iteration() {
        for (fold, expected) in FOLDS.into_iter().zip([10.0, 20.0, 10.0, 15.0]) {
            assert_eq!(
                value_of("latency", fold, &[EMPTY, V0_TEN, V0_TWENTY]),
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
            for (measure, expected) in [
                ("latency", expected_latency),
                ("throughput", expected_throughput),
            ] {
                assert_eq!(
                    value_of(measure, fold, &[V0_TEN, V0_BOTH]),
                    OrderedFloat::from(expected),
                    "{measure} {fold:?}"
                );
            }
        }
    }

    /// Fold is not supported for BMF v1: the mean of per iteration `p99` values
    /// is not the `p99` of the pooled sample. Refusal is by construction, since
    /// there is no other way to make a fold.
    #[test]
    fn fold_refuses_v1() {
        for fold in FOLDS {
            assert!(Folding::new(fold, BmfVersion::V1, 1).is_none(), "{fold:?}");
        }
    }

    /// No payload folds into no results, and an empty one into empty results.
    #[test]
    fn fold_v0_of_nothing() {
        for json_fold in FOLDS {
            let nothing = Skipped::default();
            assert_eq!(fold(json_fold, 1, &[]), (None, nothing));
            let empty = Some(AdapterResults::default());
            assert_eq!(fold(json_fold, 1, &[EMPTY]), (empty, nothing));
        }
    }

    type Lines = BTreeMap<(String, String), Vec<JsonNewMetric>>;

    /// A fold is each measure's metrics folded in order, for the first measures of all payloads
    /// together, and what is left out is counted once, however many payloads hold it.
    ///
    /// Kills: a fold that lets go of a measure that is among the first ones in the end, one that
    /// brings a measure back with only the later of its values, one that counts a metric for each
    /// payload or not at all, one that holds what it does not need, and a mean over the payloads
    /// that hold the measure.
    #[hegel::test]
    fn property_fold_keeps_the_first_measures(tc: TestCase) {
        let count = tc.draw(gs::integers::<usize>().max_value(6));
        let most = tc.draw(gs::integers::<usize>().max_value(5));
        let mut lines = Lines::new();
        let mut payloads = Vec::new();
        for _ in 0..count {
            let mut results = ResultsMap::new();
            for _ in 0..tc.draw(gs::integers::<usize>().max_value(4)) {
                let benchmark = tc.draw(gs::sampled_from(vec!["a", "b", "c", "d"]));
                let measure = tc.draw(gs::sampled_from(vec!["x", "y"]));
                let value = |name: &str| {
                    OrderedFloat::from(f64::from(tc.draw_named(name, gs::integers::<i8>())))
                };
                let metric = JsonNewMetric {
                    value: value("value"),
                    lower_value: Some(value("lower")),
                    upper_value: None,
                };
                let measures = results
                    .entry(benchmark.parse().unwrap())
                    .or_default()
                    .or_default(ParameterSet::default());
                if measures
                    .inner
                    .insert(measure.parse().unwrap(), metric.into())
                    .is_none()
                {
                    let line = lines.entry((benchmark.to_owned(), measure.to_owned()));
                    line.or_default().push(metric);
                } else if let Some(held) = lines
                    .get_mut(&(benchmark.to_owned(), measure.to_owned()))
                    .and_then(|line| line.last_mut())
                {
                    *held = metric;
                }
            }
            payloads.push(AdapterResults::from(results));
        }

        for json_fold in FOLDS {
            let mut folding = Folding::new(json_fold, BmfVersion::V0, most).unwrap();
            for results in payloads.clone() {
                folding.add(results);
                let held: usize = folding.variants.values().map(SmallMap::len).sum();
                assert_eq!(folding.held, held, "{json_fold:?}");
                assert!(held <= 2 * most, "{held} measures are held for {most}");
            }
            let (results, skipped) = folding.finish();

            let mut expected = ResultsMap::new();
            for ((benchmark, measure), metrics) in lines.iter().take(most) {
                let folded = match json_fold {
                    JsonFold::Min => metrics.iter().copied().min(),
                    JsonFold::Max => metrics.iter().copied().max(),
                    JsonFold::Mean => {
                        let mut all = metrics.clone();
                        all.resize(count, JsonNewMetric::default());
                        // The payloads that lack the measure add nothing to its bounds either.
                        for missing in all.iter_mut().skip(metrics.len()) {
                            missing.lower_value = Some(OrderedFloat::default());
                        }
                        JsonNewMetric::mean(all)
                    },
                    JsonFold::Median => JsonNewMetric::median(metrics.clone()),
                };
                expected
                    .entry(benchmark.parse().unwrap())
                    .or_default()
                    .or_default(ParameterSet::default())
                    .inner
                    .insert(
                        measure.parse().unwrap(),
                        AdapterMetric::from(folded.unwrap()),
                    );
            }
            assert_eq!(
                results.map(|results| results.inner),
                (count > 0).then_some(expected),
                "{json_fold:?}"
            );
            let left_out = 2 * lines.len().saturating_sub(most);
            assert_eq!(
                skipped,
                Skipped {
                    metrics: left_out,
                    ..Skipped::default()
                },
                "{json_fold:?}"
            );
        }
    }

    /// A benchmark with no measures is kept as one of the first and counted once when it is not.
    ///
    /// Kills: an empty benchmark that a fold loses, holds without end, or leaves out in silence.
    #[test]
    fn fold_v0_of_empty_benchmarks() {
        let payload = r#"{"a": {}, "b": {}, "c": {}}"#;
        for json_fold in FOLDS {
            let (results, skipped) = fold(json_fold, 1, &[payload, payload]);
            let benchmarks: Vec<_> = results.unwrap().inner.into_keys().collect();
            assert_eq!(benchmarks, ["a".parse().unwrap()]);
            assert_eq!(skipped.variants, 2);
        }
    }
}
