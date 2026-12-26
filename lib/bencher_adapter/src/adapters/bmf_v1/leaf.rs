use std::collections::BTreeMap;

use bencher_json::{
    BenchmarkName, BenchmarkNameId, BmfVersion, MeasureNameId, MetricName, ParameterSet,
    ParameterSetInput, project::report::Adapter,
};
use bencher_valid::ParameterValue;

use crate::results::{
    adapter_metrics::AdapterMetrics,
    adapter_results::{AdapterResults, MeasureUnits, NamelessBenchmark, ResultsMap, Skipped},
};

/// The results one version 1 leaf builds, counting what it skips.
#[derive(Debug, Default)]
pub(crate) struct LeafResults {
    inner: ResultsMap,
    nameless: Option<NamelessBenchmark>,
    skipped: Skipped,
    units: MeasureUnits,
}

impl LeafResults {
    /// A benchmark's variant, recorded even if it never reports a metric.
    pub(crate) fn variant(
        &mut self,
        benchmark: BenchmarkName,
        parameters: ParameterSet,
    ) -> Variant<'_> {
        let metrics = self
            .inner
            .entry(BenchmarkNameId::new_name(benchmark))
            .or_default()
            .entry(parameters)
            .or_default();
        Variant {
            metrics,
            skipped: &mut self.skipped,
            units: &mut self.units,
        }
    }

    /// A benchmark's variant the leaf has not built yet, or `None`, counted as skipped, if it has.
    pub(crate) fn new_variant(
        &mut self,
        benchmark: BenchmarkName,
        parameters: ParameterSet,
    ) -> Option<Variant<'_>> {
        let variants = self
            .inner
            .entry(BenchmarkNameId::new_name(benchmark))
            .or_default();
        if variants.contains_key(&parameters) {
            self.skipped.variants += 1;
            return None;
        }
        Some(Variant {
            metrics: variants.entry(parameters).or_default(),
            skipped: &mut self.skipped,
            units: &mut self.units,
        })
    }

    /// A variant of the benchmark the output names nothing for, which the server names by the
    /// run's benchmark prefix, else by `harness`.
    pub(crate) fn nameless_variant(
        &mut self,
        harness: &'static str,
        parameters: ParameterSet,
    ) -> Variant<'_> {
        let metrics = self
            .nameless
            .get_or_insert_with(|| NamelessBenchmark {
                harness,
                entries: BTreeMap::new(),
            })
            .entries
            .entry(parameters)
            .or_default();
        Variant {
            metrics,
            skipped: &mut self.skipped,
            units: &mut self.units,
        }
    }

    pub(crate) fn skip_benchmark(&mut self) {
        self.skipped.benchmarks += 1;
    }

    pub(crate) fn skip_variant(&mut self) {
        self.skip_variants(1);
    }

    pub(crate) fn skip_variants(&mut self, count: usize) {
        self.skipped.variants += count;
    }

    pub(crate) fn skip_measure(&mut self) {
        self.skipped.measures += 1;
    }

    /// The results, recording `adapter` as the leaf that parsed them, or `None`
    /// when the input held no benchmark this leaf reads.
    pub(crate) fn finish(self, adapter: Adapter) -> Option<AdapterResults> {
        (!self.inner.is_empty() || self.nameless.is_some()).then(|| self.into_results(adapter))
    }

    /// [`Self::finish`], also when the input held benchmarks or variants of this leaf's harness
    /// that it could only skip, so that their count still reaches the report.
    pub(crate) fn finish_with_skips(self, adapter: Adapter) -> Option<AdapterResults> {
        (!self.inner.is_empty()
            || self.nameless.is_some()
            || self.skipped.benchmarks > 0
            || self.skipped.variants > 0)
            .then(|| self.into_results(adapter))
    }

    fn into_results(self, adapter: Adapter) -> AdapterResults {
        let Self {
            inner,
            nameless,
            skipped,
            units,
        } = self;
        AdapterResults {
            inner,
            nameless,
            version: BmfVersion::V1,
            resolved_adapter: Some(adapter),
            skipped,
            units,
        }
    }
}

/// The metrics of one benchmark's variant.
pub(crate) struct Variant<'a> {
    metrics: &'a mut AdapterMetrics,
    skipped: &'a mut Skipped,
    units: &'a mut MeasureUnits,
}

impl Variant<'_> {
    pub(crate) fn insert(&mut self, measure: MeasureNameId, metric: &str, value: f64) {
        // The parse copies the name, so one too long that many metrics share is refused first.
        let Some(metric) = Some(metric)
            .filter(|metric| metric.len() <= MetricName::MAX_LEN)
            .and_then(|metric| metric.parse::<MetricName>().ok())
        else {
            self.skipped.metrics += 1;
            return;
        };
        self.metrics
            .inner
            .entry(measure)
            .or_default()
            .inner
            .insert(metric, value.into());
    }

    /// A measure the harness names, in `unit`, or `None`, counted as skipped, if the
    /// name or the unit is not valid.
    pub(crate) fn named(&mut self, measure: &str, unit: &str) -> Option<MeasureNameId> {
        let (Ok(measure), Ok(unit)) = (measure.parse::<MeasureNameId>(), unit.parse()) else {
            self.skip_measure();
            return None;
        };
        self.units.insert(measure.clone(), unit);
        Some(measure)
    }

    pub(crate) fn skip_measure(&mut self) {
        self.skipped.measures += 1;
    }

    pub(crate) fn skip_metric(&mut self) {
        self.skipped.metrics += 1;
    }
}

/// `value` as the value of a parameter that many variants share, or null, which a parameter set
/// refuses too, when it is not one that a parameter holds, so that each variant's copy is short.
pub(crate) fn shared_value(value: &serde_json::Value) -> serde_json::Value {
    match value {
        serde_json::Value::String(text) => shared_text(text),
        serde_json::Value::Bool(_) | serde_json::Value::Number(_) => value.clone(),
        serde_json::Value::Null | serde_json::Value::Array(_) | serde_json::Value::Object(_) => {
            serde_json::Value::Null
        },
    }
}

/// [`shared_value`] of a string.
pub(crate) fn shared_text(text: &str) -> serde_json::Value {
    (text.len() <= ParameterValue::MAX_LEN)
        .then_some(text)
        .into()
}

/// A leaf's parameters, which are input and so refused past the key cap.
pub(crate) fn parameter_set(
    parameters: serde_json::Map<String, serde_json::Value>,
) -> Option<ParameterSet> {
    serde_json::from_value::<ParameterSetInput>(serde_json::Value::Object(parameters))
        .ok()
        .map(Into::into)
}

#[cfg(test)]
mod test_leaf {
    use bencher_json::{MetricName, ParameterSet, project::report::Adapter};
    use bencher_valid::ParameterValue;
    use pretty_assertions::assert_eq;
    use serde_json::{Value, json};

    use super::{LeafResults, shared_value};

    /// Kills a limit on a metric's name that is off by one or missing.
    #[test]
    fn variant_keeps_a_metric_up_to_the_longest_name() {
        let mut results = LeafResults::default();
        let mut variant = results.variant("b".parse().unwrap(), ParameterSet::default());
        let longest = "m".repeat(MetricName::MAX_LEN);
        variant.insert("latency".parse().unwrap(), &longest, 1.0);
        variant.insert("latency".parse().unwrap(), &format!("{longest}m"), 1.0);
        let results = results.finish(Adapter::JsonV1).unwrap();
        assert_eq!(results.skipped.metrics, 1);
        let names: Vec<_> = results
            .inner
            .values()
            .flat_map(|variants| variants.values())
            .flat_map(|metrics| metrics.inner.values())
            .flat_map(|metrics| metrics.inner.keys().map(ToString::to_string))
            .collect();
        assert_eq!(names, [longest]);
    }

    /// Kills a limit on a shared value that is off by one, and a copy of a value that no parameter
    /// holds.
    #[test]
    fn shared_value_copies_only_what_a_parameter_holds() {
        let longest = "v".repeat(ParameterValue::MAX_LEN);
        for value in [json!(longest), json!(""), json!(1), json!(0.5), json!(true)] {
            assert_eq!(shared_value(&value), value);
        }
        for value in [
            json!(format!("{longest}v")),
            json!(null),
            json!([1]),
            json!({ "a": 1 }),
        ] {
            assert_eq!(shared_value(&value), Value::Null, "{value}");
        }
    }
}
