use std::collections::BTreeSet;

use bencher_json::{
    BenchmarkPrefix, BmfVersion, MeasureNameId, ParameterSet, project::report::Adapter,
};

use crate::{
    Adaptable as _, AdapterError, Settings,
    adapters::{
        bmf_v1,
        json::{v0::AdapterJsonV0, v1::AdapterJsonV1},
    },
    v0_parser,
};

pub mod adapter_metrics;
pub mod adapter_results;
pub mod foldable;
pub mod results_reducer;
pub mod small_map;

use adapter_results::{AdapterResults, BenchmarkEntries, Skipped};
use foldable::FoldableResultsArray;

#[derive(Debug, Clone, Default)]
pub struct AdapterResultsArray {
    pub inner: ResultsArray,
}

pub type ResultsArray = Vec<AdapterResults>;

impl AdapterResultsArray {
    pub fn new(
        results_array: &[&str],
        adapter: Adapter,
        settings: Settings,
    ) -> Result<Self, AdapterError> {
        let mut parsed_results_array = Vec::new();
        for &results in results_array {
            let parsed_results = adapter
                .convert(results, settings)
                .ok_or_else(|| Self::refusal(results, adapter, settings.bmf_version))?;
            // The declared version is a contract over the whole payload.
            if parsed_results.version != settings.bmf_version {
                return Err(AdapterError::BmfVersion {
                    expected: settings.bmf_version,
                    parsed: parsed_results.version,
                });
            }
            parsed_results_array.push(parsed_results);
        }
        Ok(Self::from_iterations(parsed_results_array))
    }

    /// The error for a payload the adapter did not claim, where under `json` or
    /// `magic` the other version's leaf is probed only to name the version and
    /// nothing ingests through it.
    fn refusal(results: &str, adapter: Adapter, expected: BmfVersion) -> AdapterError {
        if expected == BmfVersion::V0 && v0_parser(adapter).is_none() {
            return AdapterError::V1Only(adapter);
        }
        if expected == BmfVersion::V1
            && let Some(refusal) = bmf_v1::refusal(adapter, results)
        {
            return refusal;
        }
        if expected == BmfVersion::V1
            && let Some(failure) = bmf_v1::failure(adapter, results)
        {
            return failure;
        }
        let probe = if !matches!(adapter, Adapter::Json | Adapter::Magic) {
            None
        } else if expected == BmfVersion::V0 {
            AdapterJsonV1::parse(results, Settings::default())
        } else {
            AdapterJsonV0::parse(results, Settings::default())
        };
        match probe {
            Some(other) => AdapterError::BmfVersion {
                expected,
                parsed: other.version,
            },
            None => AdapterError::Convert(results.to_owned()),
        }
    }

    /// The report's results, one per iteration, each cut to the per measure cap.
    ///
    /// Every leaf's results pass through here, so no leaf can miss the cap.
    pub fn from_iterations(mut inner: ResultsArray) -> Self {
        for results in &mut inner {
            results.truncate();
        }
        Self { inner }
    }

    /// One result per iteration from these results of one payload each, where `payloads` holds
    /// how many payloads in a row each iteration returned, and how many values a later payload
    /// of an iteration replaced.
    ///
    /// The payloads of an iteration merge in order, so a later one wins. An iteration that
    /// returned no payload has no result, so it is left out.
    pub fn merge_iterations<I>(self, payloads: I) -> (Self, usize)
    where
        I: IntoIterator<Item = usize>,
    {
        let mut results = self.inner.into_iter();
        let mut merged = Vec::new();
        let mut replaced = 0;
        for count in payloads {
            let mut iteration = results.by_ref().take(count);
            let Some(mut first) = iteration.next() else {
                continue;
            };
            for later in iteration {
                replaced += first.merge(later);
            }
            merged.push(first);
        }
        // A merged measure can pass the per measure cap that each payload met on its own.
        (Self::from_iterations(merged), replaced)
    }

    /// The leaf adapter the first iteration resolved to, which the report records.
    pub fn resolved_adapter(&self) -> Option<Adapter> {
        self.inner.first()?.resolved_adapter
    }

    /// How many iterations resolved to a leaf adapter other than the first one's.
    pub fn mixed_adapters(&self) -> usize {
        let resolved_adapter = self.resolved_adapter();
        self.inner
            .iter()
            .filter(|results| results.resolved_adapter != resolved_adapter)
            .count()
    }

    /// Whether any iteration holds a metric.
    pub fn has_metrics(&self) -> bool {
        self.inner.iter().any(AdapterResults::has_metrics)
    }

    /// Every measure any iteration holds, once each.
    pub fn measures(&self) -> BTreeSet<&MeasureNameId> {
        self.inner
            .iter()
            .flat_map(AdapterResults::measures)
            .collect()
    }

    /// Keep only the measures `keep` holds to, and drop each variant and benchmark that held
    /// measures and holds none once they are gone.
    pub fn retain_measures<F>(&mut self, keep: F)
    where
        F: Fn(&MeasureNameId) -> bool,
    {
        for results in &mut self.inner {
            results.retain_measures(&keep);
        }
    }

    /// Put `prefix` in front of every benchmark name, and skip and count a benchmark whose
    /// prefixed name is too long.
    pub fn prefix_benchmarks(&mut self, prefix: &BenchmarkPrefix) {
        self.name_benchmarks(Some(prefix));
    }

    /// [`Self::prefix_benchmarks`] when the run sets a prefix, and name each benchmark with no
    /// name of its own by the prefix trimmed of trailing whitespace, else by its harness.
    pub fn name_benchmarks(&mut self, prefix: Option<&BenchmarkPrefix>) {
        for results in &mut self.inner {
            if let Some(prefix) = prefix {
                results.prefix_benchmarks(prefix);
            }
            results.name_nameless(prefix);
        }
    }

    pub fn skipped(&self) -> Skipped {
        self.inner
            .iter()
            .fold(Skipped::default(), |sum, results| sum + results.skipped)
    }

    /// The first parameter key in these results that only Bencher writes, if any.
    pub fn reserved_parameter_key(&self) -> Option<&str> {
        self.inner.iter().find_map(|results| {
            results
                .inner
                .values()
                .chain(results.nameless.iter().map(|nameless| &nameless.entries))
                .flat_map(BenchmarkEntries::keys)
                .find_map(ParameterSet::reserved_key)
        })
    }

    /// Every result as a foldable BMF v0 payload, or the array back untouched if
    /// any member is BMF v1.
    ///
    /// Fold is not supported for BMF v1, so a caller handed its array back
    /// ingests unfolded, one iteration per payload.
    pub fn foldable(self) -> Result<FoldableResultsArray, Self> {
        if !self.inner.iter().all(AdapterResults::is_foldable) {
            return Err(self);
        }

        Ok(FoldableResultsArray {
            inner: self
                .inner
                .into_iter()
                .map(AdapterResults::into_foldable)
                .collect(),
        })
    }
}

#[derive(Debug, Copy, Clone)]
pub(crate) enum OrdKind {
    Min,
    Max,
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum CombinedKind {
    Ord(OrdKind),
    Add,
}

#[cfg(test)]
mod test_results_array {
    use std::collections::{BTreeMap, HashSet};

    use bencher_json::{
        BenchmarkName, BenchmarkNameId, BmfVersion, MAX_METRIC_NAMES, MeasureNameId, MetricName,
        ParameterSet, project::report::Adapter,
    };

    use super::{
        AdapterResultsArray,
        adapter_metrics::{AdapterMetric, AdapterMetrics, MetricsMap, NamedMap},
        adapter_results::{BenchmarkEntries, MeasureUnits, ResultsMap, Skipped},
    };
    use crate::{
        AdapterError, AdapterResults, Settings,
        adapters::json::v1::test_json_v1::{named, names, variant},
        error::JmhLookalike,
    };
    use hegel::{TestCase, generators as gs};

    const V0: &str = r#"{"bench": {"latency": {"value": 10.0}}}"#;
    const V1: &str = r#"{"bench": [{"measures": {"latency": {"value": 10.0}}}]}"#;

    fn new_at(results: &str, adapter: Adapter, bmf_version: BmfVersion) -> AdapterError {
        AdapterResultsArray::new(&[results], adapter, Settings::new(None, bmf_version))
            .expect_err("expected the results array to refuse the payload")
    }

    fn assert_contract(error: &AdapterError, expected: BmfVersion, parsed: BmfVersion) {
        match error {
            AdapterError::BmfVersion {
                expected: error_expected,
                parsed: error_parsed,
            } => {
                assert_eq!(*error_expected, expected);
                assert_eq!(*error_parsed, parsed);
            },
            AdapterError::Valid(_)
            | AdapterError::BenchmarkUnits(_)
            | AdapterError::Convert(_)
            | AdapterError::V1Only(_)
            | AdapterError::JmhLookalike(_)
            | AdapterError::FailedRun { .. } => {
                panic!("expected the BMF version error: {error}")
            },
        }
    }

    /// An adapter with no version 0 tree refuses version 0 by name, on output it reads at
    /// version 1.
    ///
    /// Kills: a version 1 only adapter that falls through to the generic convert error at
    /// version 0, and a refusal that names another adapter.
    #[test]
    fn results_array_version_1_only_adapter_refuses_version_0() {
        for (adapter, suffix) in [
            (Adapter::RustBenchJson, "rust/bench/json.txt"),
            (Adapter::RustCriterionJson, "rust/criterion/json_flat.txt"),
            (Adapter::CppCatch2Xml, "cpp/catch2/durations.xml"),
            (Adapter::GoBenchJson, "go/bench/json_count.txt"),
            (Adapter::JsVitestV5, "js/vitest/v5_basic.json"),
            (Adapter::PythonAsvJson, "python/asv/kinds.json"),
            (Adapter::HttpWrk, "http/wrk/fast.txt"),
            (Adapter::HttpOhaText, "http/oha/fast.txt"),
            (Adapter::HttpVegetaText, "http/vegeta/fast.txt"),
            (
                Adapter::HttpAutocannon,
                "http/autocannon/mixed_timeout.json",
            ),
            (Adapter::HttpFortio, "http/fortio/fast.json"),
            (
                Adapter::HttpBombardier,
                "http/bombardier/bombardier_mixed.json",
            ),
            (Adapter::HttpJmeter, "http/jmeter/fast.statistics.json"),
            (Adapter::HttpArtillery, "http/artillery/mixed.json"),
            (Adapter::HttpGatling, "http/gatling/maven_spread.txt"),
            (Adapter::HttpHey, "http/hey/fast.txt"),
            (Adapter::GrpcGhz, "grpc/ghz/ok_summary.txt"),
            (Adapter::StorageFio, "storage/fio/randread.json"),
            (Adapter::NetworkIperf3, "network/iperf3/tcp.json"),
            (Adapter::CppNanobench, "cpp/nanobench/bitcoin.json"),
            (Adapter::PythonPyperf, "python/pyperf/suite_fast.json"),
            (Adapter::JsReassure, "js/reassure/current.perf"),
            (Adapter::SwiftBenchmark, "swift/benchmark/influx_insert.csv"),
            (
                Adapter::KotlinKotlinx,
                "kotlin/kotlinx/params_linuxX64.json",
            ),
            (
                Adapter::HaskellCriterion,
                "haskell/criterion/criterion.json",
            ),
            (Adapter::WebLighthouse, "web/lighthouse/perf_only.json"),
            (Adapter::ShellTime, "shell/time/gnu_v.txt"),
        ] {
            let results = std::fs::read_to_string(format!("./tool_output/{suffix}"))
                .expect("Failed to read test file");
            AdapterResultsArray::new(&[&results], adapter, Settings::new(None, BmfVersion::V1))
                .unwrap_or_else(|e| panic!("{adapter} {suffix} at version 1: {e}"));
            let error = new_at(&results, adapter, BmfVersion::V0);
            assert!(
                matches!(error, AdapterError::V1Only(refused) if refused == adapter),
                "expected {adapter} to refuse version 0 by name: {error}"
            );
        }
    }

    /// An adapter with a version 0 tree that does not claim the output keeps the generic
    /// convert error at version 0, and so does a version 1 only adapter at version 1.
    ///
    /// Kills: the version 1 only refusal for every adapter that claims nothing at version 0,
    /// and for a version 1 only adapter at version 1.
    #[test]
    fn results_array_unclaimed_output_keeps_the_convert_error() {
        let results = std::fs::read_to_string("./tool_output/rust/bench/json.txt")
            .expect("Failed to read test file");
        for (adapter, bmf_version) in [
            (Adapter::RustBench, BmfVersion::V0),
            (Adapter::CppGoogle, BmfVersion::V0),
            (Adapter::GoBenchJson, BmfVersion::V1),
        ] {
            let error = new_at(&results, adapter, bmf_version);
            assert!(
                matches!(error, AdapterError::Convert(_)),
                "expected the convert error for {adapter} at version {bmf_version}: {error}"
            );
        }
    }

    /// A JMH-shaped report with no `jmhVersion` is refused at version 1 with its writer named,
    /// under `java_jmh` and the nodes that try it, and under no other adapter or version.
    ///
    /// Kills: the named refusal under `java_jmh` alone, under every adapter, or at version 0,
    /// whose tree reads as it always has.
    #[test]
    fn results_array_java_jmh_names_a_lookalike() {
        let read = |suffix: &str| {
            std::fs::read_to_string(format!("./tool_output/{suffix}"))
                .expect("Failed to read test file")
        };
        let kotlinx = read("kotlin/kotlinx/params_linuxX64.json");
        let swift = read("swift/benchmark/jmh_insert.json");
        for (results, adapter, expected) in [
            (&kotlinx, Adapter::JavaJmh, JmhLookalike::Kotlinx),
            (&swift, Adapter::JavaJmh, JmhLookalike::SwiftBenchmark),
            (&swift, Adapter::Java, JmhLookalike::SwiftBenchmark),
            (&swift, Adapter::Magic, JmhLookalike::SwiftBenchmark),
        ] {
            let error = new_at(results, adapter, BmfVersion::V1);
            assert!(
                matches!(error, AdapterError::JmhLookalike(writer) if writer == expected),
                "{adapter}: {error}"
            );
        }
        for (results, adapter, bmf_version) in [
            (&kotlinx, Adapter::JavaJmh, BmfVersion::V0),
            (&swift, Adapter::JavaJmh, BmfVersion::V0),
            (&swift, Adapter::Magic, BmfVersion::V0),
            (&swift, Adapter::Rust, BmfVersion::V1),
            (&swift, Adapter::CSharpDotNet, BmfVersion::V1),
        ] {
            let refused = AdapterResultsArray::new(
                &[results.as_str()],
                adapter,
                Settings::new(None, bmf_version),
            )
            .err();
            assert!(
                !matches!(refused, Some(AdapterError::JmhLookalike(_))),
                "{adapter} at version {bmf_version}"
            );
        }
    }

    /// The `json` node parses no leaf but the declared one, and the refusal still
    /// names the version the payload is written in.
    #[test]
    fn results_array_json_refuses_the_other_version_by_name() {
        for adapter in [Adapter::Json, Adapter::Magic] {
            let error = new_at(V0, adapter, BmfVersion::V1);
            assert_contract(&error, BmfVersion::V1, BmfVersion::V0);
            let error = new_at(V1, adapter, BmfVersion::V0);
            assert_contract(&error, BmfVersion::V0, BmfVersion::V1);
        }
    }

    /// A payload no leaf claims fails to convert at either version.
    #[test]
    fn results_array_json_unclaimed_payload_fails_to_convert() {
        let results = std::fs::read_to_string("./tool_output/json/report_mixed_versions.json")
            .expect("Failed to read test file");
        for adapter in [Adapter::Json, Adapter::Magic] {
            for bmf_version in [BmfVersion::V0, BmfVersion::V1] {
                let error = new_at(&results, adapter, bmf_version);
                assert!(
                    matches!(error, AdapterError::Convert(_)),
                    "expected the convert error at version {bmf_version}: {error}"
                );
            }
        }
    }

    /// The `json_v1` leaf parses a v1 payload whatever was declared, so declaring
    /// version 0 breaks the contract.
    #[test]
    fn results_array_json_v1_refuses_version_0() {
        let error = new_at(V1, Adapter::JsonV1, BmfVersion::V0);
        assert_contract(&error, BmfVersion::V0, BmfVersion::V1);
    }

    /// The `json_v0` leaf parses a v0 payload whatever was declared, so declaring
    /// version 1 breaks the contract.
    #[test]
    fn results_array_json_v0_refuses_version_1() {
        let error = new_at(V0, Adapter::JsonV0, BmfVersion::V1);
        assert_contract(&error, BmfVersion::V1, BmfVersion::V0);
    }

    /// Harness output through `magic` or a language's node meets the contract at
    /// either version, and records its harness's leaf at version 1.
    ///
    /// Kills: `magic` or a language's node that reads harness output with the
    /// version 0 tree at version 1.
    #[test]
    fn results_array_harness_output_meets_either_version() {
        for (suffix, adapter, leaf) in [
            (
                "rust/bench/many.txt",
                Adapter::Magic,
                Adapter::RustBenchText,
            ),
            (
                "ruby/benchmark/five.txt",
                Adapter::Ruby,
                Adapter::RubyBenchmark,
            ),
        ] {
            let results = std::fs::read_to_string(format!("./tool_output/{suffix}"))
                .expect("Failed to read test file");
            for (bmf_version, resolved_adapter) in
                [(BmfVersion::V1, Some(leaf)), (BmfVersion::V0, None)]
            {
                let array = AdapterResultsArray::new(
                    &[&results],
                    adapter,
                    Settings::new(None, bmf_version),
                )
                .unwrap_or_else(|e| panic!("{adapter} {suffix} at version {bmf_version}: {e}"));
                assert_eq!(
                    array.resolved_adapter(),
                    resolved_adapter,
                    "{adapter} {suffix} at version {bmf_version}"
                );
            }
        }
    }

    /// The report records the first iteration's leaf, and counts every later
    /// iteration that resolved to another.
    #[test]
    fn results_array_resolves_to_the_first_leaf() {
        let array = resolved([
            Some(Adapter::JsonV1),
            Some(Adapter::RustCriterion),
            Some(Adapter::JsonV1),
            Some(Adapter::RustBench),
        ]);
        assert_eq!(array.resolved_adapter(), Some(Adapter::JsonV1));
        assert_eq!(array.mixed_adapters(), 2);

        let array = resolved([Some(Adapter::JsonV1); 3]);
        assert_eq!(array.resolved_adapter(), Some(Adapter::JsonV1));
        assert_eq!(array.mixed_adapters(), 0);

        let array = resolved([None; 2]);
        assert_eq!(array.resolved_adapter(), None);
        assert_eq!(array.mixed_adapters(), 0);

        let array = resolved([]);
        assert_eq!(array.resolved_adapter(), None);
        assert_eq!(array.mixed_adapters(), 0);
    }

    /// Results hold a metric only when some measure names one: a benchmark, a
    /// variant, or a measure with nothing under it is still empty.
    #[test]
    fn results_array_has_metrics_only_with_a_metric() {
        for (results, bmf_version, has_metrics) in [
            ("{}", BmfVersion::V0, false),
            ("{}", BmfVersion::V1, false),
            (r#"{"bench": {}}"#, BmfVersion::V0, false),
            (r#"{"bench": []}"#, BmfVersion::V1, false),
            (r#"{"bench": [{"measures": {}}]}"#, BmfVersion::V1, false),
            (
                r#"{"bench": [{"measures": {"latency": {}}}]}"#,
                BmfVersion::V1,
                false,
            ),
            (V0, BmfVersion::V0, true),
            (V1, BmfVersion::V1, true),
        ] {
            let array = AdapterResultsArray::new(
                &[results, "{}"],
                Adapter::Json,
                Settings::new(None, bmf_version),
            )
            .unwrap_or_else(|e| panic!("expected {results} to parse: {e}"));
            assert_eq!(array.has_metrics(), has_metrics, "{results}");
        }
    }

    /// A drop keeps the listed measures, drops each variant and benchmark it empties, and
    /// leaves a variant or benchmark that held no measure before it as it was.
    ///
    /// Kills: a retain that keeps an unlisted measure, leaves an emptied variant or benchmark
    /// behind to write its row, or drops a variant or benchmark that was already empty.
    #[test]
    fn results_array_retains_the_kept_measures() {
        let v0 = r#"{
            "kept": {"latency": {"value": 1.0}, "throughput": {"value": 2.0}},
            "dropped": {"throughput": {"value": 3.0}},
            "empty": {}
        }"#;
        let v1 = r#"{
            "kept": [
                {"measures": {"latency": {"value": 1.0}, "throughput": {"value": 2.0}}},
                {"parameters": {"size": 1}, "measures": {"throughput": {"value": 3.0}}},
                {"parameters": {"size": 2}, "measures": {}}
            ],
            "dropped": [{"measures": {"throughput": {"value": 4.0}}}],
            "empty": []
        }"#;
        let empty_variant = |parameters: &str| {
            (
                serde_json::from_str::<ParameterSet>(parameters)
                    .unwrap()
                    .canonical(),
                Vec::new(),
            )
        };
        let latency = "latency".parse::<MeasureNameId>().unwrap();
        for (results, bmf_version, extra) in [
            (v0, BmfVersion::V0, None),
            (v1, BmfVersion::V1, Some(empty_variant(r#"{"size": 2}"#))),
        ] {
            let mut array = AdapterResultsArray::new(
                &[results],
                Adapter::Json,
                Settings::new(None, bmf_version),
            )
            .unwrap_or_else(|e| panic!("expected {results} to parse: {e}"));
            let before = shape(&array);
            array.retain_measures(|measure| *measure == latency);

            let kept = std::iter::once(("{}".to_owned(), vec!["latency".to_owned()]))
                .chain(extra)
                .collect();
            let expected = [
                ("empty".to_owned(), before["empty"].clone()),
                ("kept".to_owned(), kept),
            ]
            .into_iter()
            .collect::<Shape>();
            assert_eq!(shape(&array), expected, "{bmf_version}");
        }
    }

    /// A measure that 2 payloads of one iteration fill past the per measure cap between them is
    /// cut to the cap once merged, and the cut counts as skipped.
    ///
    /// Kills: a merge that skips the cap because each payload met it on its own.
    #[test]
    fn results_array_merged_measure_meets_the_cap() {
        let payload = |prefix: &str| {
            let names = (1..=MAX_METRIC_NAMES)
                .map(|n| (format!("{prefix}{n}"), serde_json::json!(n)))
                .collect::<serde_json::Map<_, _>>();
            serde_json::json!({ "bench": [{ "measures": { "latency": names } }] }).to_string()
        };
        let (earlier, later) = (payload("a"), payload("b"));
        let array = AdapterResultsArray::new(
            &[&earlier, &later],
            Adapter::Json,
            Settings::new(None, BmfVersion::V1),
        )
        .expect("expected both payloads to parse");
        assert_eq!(array.skipped().metrics, 0);

        let (array, replaced) = array.merge_iterations([2]);
        assert_eq!(replaced, 0);
        assert_eq!(array.skipped().metrics, MAX_METRIC_NAMES);
        let merged = only(&array);
        let metrics = variant(&merged, "bench", "{}");
        assert_eq!(names(metrics, "latency").len(), MAX_METRIC_NAMES);
    }

    /// Each iteration's payloads merge into one result that holds every value they report, each
    /// from the last payload that reports it, and counts the rest as replaced. A value is a metric
    /// at BMF version 1 and a whole measure at version 0.
    ///
    /// Kills: a merge that keeps an earlier payload's value or drops one only a later payload
    /// reports, that is keyed without the variant, the measure, or the version 1 metric name, or
    /// that keeps part of a replaced version 0 measure; a count of the values added rather than
    /// repeated; a payload merged into another iteration; an empty iteration given a result; and a
    /// payload's skips or units left out.
    #[hegel::test]
    fn property_merged_iteration_holds_the_last_payload_of_each_value(tc: TestCase) {
        let version = tc.draw(gs::sampled_from(vec![BmfVersion::V0, BmfVersion::V1]));
        let iterations = tc.draw(gs::vecs(gs::vecs(payload(version)).max_size(3)).max_size(4));
        let (merged, replaced) = AdapterResultsArray::from_iterations(iterations.concat())
            .merge_iterations(iterations.iter().map(Vec::len));

        let expected: Vec<(Values, Skipped, MeasureUnits)> = iterations
            .iter()
            .filter(|payloads| !payloads.is_empty())
            .map(|payloads| {
                (
                    payloads.iter().flat_map(values).collect(),
                    AdapterResultsArray::from_iterations(payloads.clone()).skipped(),
                    payloads.iter().flat_map(|p| p.units.clone()).collect(),
                )
            })
            .collect();
        let actual: Vec<(Values, Skipped, MeasureUnits)> = merged
            .inner
            .iter()
            .map(|results| (values(results), results.skipped, results.units.clone()))
            .collect();
        assert_eq!(actual, expected);

        let reported: usize = iterations.iter().flatten().map(|p| values(p).len()).sum();
        let held: usize = actual.iter().map(|(values, ..)| values.len()).sum();
        assert_eq!(replaced, reported - held);
    }

    /// A cut keeps the first results that fit, by benchmark, variant, and measure, whole measures
    /// only, and counts all of the rest as skipped.
    ///
    /// Kills: a cut in another order, one that goes on after the first that does not fit, one that
    /// keeps a part of a measure, a variant or a benchmark that is left empty, what holds nothing
    /// and is never cut or never counted, and rows that are taken but not given back to the caller.
    #[hegel::test]
    fn property_cut_keeps_the_first_that_fit(tc: TestCase) {
        let mut results = tc.draw(payload(BmfVersion::V1));
        for (index, benchmark) in ["empty", "parse"].into_iter().enumerate() {
            if tc.draw(gs::booleans()) {
                let entries = results.inner.entry(benchmark.parse().unwrap()).or_default();
                for parameters in tc.draw(gs::subsequences(vec![r#"{"a":1}"#, r#"{"z":1}"#])) {
                    let metrics = entries.or_default(parameters.parse().unwrap());
                    if tc.draw(gs::booleans()) {
                        let measure = format!("nameless-{index}").parse().unwrap();
                        metrics.inner.or_default(measure);
                    }
                }
            }
        }
        let checked: MeasureNameId = "latency".parse().unwrap();
        let checks = tc.draw(gs::integers::<usize>().max_value(3));
        let rows = |measure: &MeasureNameId, metric: &AdapterMetric| {
            metric.inner.len() + if *measure == checked { checks } else { 0 }
        };
        let mut left = tc.draw(gs::integers::<usize>().max_value(24));

        // Each result in order, with the rows it takes and what it counts as once it is cut.
        let mut all = Vec::new();
        for (benchmark, entries) in &results.inner {
            let benchmarks = Skipped {
                benchmarks: 1,
                ..Skipped::default()
            };
            if entries.is_empty() {
                all.push(((benchmark.clone(), None, None), 1, benchmarks));
            }
            for (parameters, metrics) in entries {
                let place = |measure| (benchmark.clone(), Some(parameters.clone()), measure);
                let variants = Skipped {
                    variants: 1,
                    ..Skipped::default()
                };
                if metrics.inner.is_empty() {
                    all.push((place(None), 1, variants));
                }
                for (measure, metric) in &metrics.inner {
                    let cut = Skipped {
                        measures: usize::from(metric.inner.is_empty()),
                        metrics: metric.inner.len(),
                        ..Skipped::default()
                    };
                    let place = place(Some((measure.clone(), metric.clone())));
                    all.push((place, rows(measure, metric).max(1), cut));
                }
            }
        }
        let mut taken = 0;
        let fit = all
            .iter()
            .take_while(|(_, rows, _)| {
                taken += rows;
                taken <= left
            })
            .count();
        let (kept, cut) = all.split_at(fit);
        let rest = if cut.is_empty() { left - taken } else { 0 };

        let actual = results.cut(&mut left, |_, measure, metric| rows(measure, metric));

        let mut expected = AdapterResults::default().inner;
        for ((benchmark, parameters, measure), ..) in kept.iter().cloned() {
            let entries = expected.entry(benchmark).or_default();
            if let Some(parameters) = parameters {
                entries.or_default(parameters).inner.extend(measure);
            }
        }
        assert_eq!(results.inner, expected);
        let skipped = cut
            .iter()
            .fold(Skipped::default(), |sum, (.., skipped)| sum + *skipped);
        assert_eq!(actual, skipped);
        assert_eq!(left, rest);
    }

    /// A payload's values over few enough names that two payloads often report the same one, with
    /// what it skipped and the unit it names a measure in.
    #[hegel::composite]
    fn payload(tc: &TestCase, version: BmfVersion) -> AdapterResults {
        let mut results = AdapterResults {
            version,
            skipped: Skipped {
                variants: tc.draw_named("skipped", gs::integers().max_value(2)),
                ..Skipped::default()
            },
            ..AdapterResults::default()
        };
        if let Some(unit) =
            tc.draw_named("unit", gs::optional(gs::sampled_from(vec!["ns", "cycles"])))
        {
            results
                .units
                .insert("latency".parse().unwrap(), unit.parse().unwrap());
        }
        for _ in 0..tc.draw_named("values", gs::integers::<usize>().max_value(6)) {
            let benchmark = tc.draw_named("benchmark", gs::sampled_from(vec!["parse", "render"]));
            let sized = version == BmfVersion::V1 && tc.draw_named("sized", gs::booleans());
            let parameters = if sized { r#"{"size":1}"# } else { "{}" };
            let measure = tc.draw_named("measure", gs::sampled_from(vec!["latency", "throughput"]));
            let name = tc.draw_named(
                "name",
                gs::sampled_from(vec!["value", "lower_value", "upper_value"]),
            );
            let value = tc.draw_named("value", gs::integers::<i32>());
            results
                .inner
                .entry(benchmark.parse().unwrap())
                .or_default()
                .or_default(parameters.parse().unwrap())
                .inner
                .or_default(measure.parse().unwrap())
                .inner
                .insert(name.parse().unwrap(), f64::from(value).into());
        }
        results
    }

    /// What a merge replaces as one value, by its benchmark, canonical parameters, and measure,
    /// and its metric name at version 1.
    type Values = BTreeMap<(String, String, String, Option<MetricName>), NamedMap>;

    fn values(results: &AdapterResults) -> Values {
        let mut values = Values::new();
        for (benchmark, entries) in &results.inner {
            for (parameters, metrics) in entries {
                for (measure, metric) in &metrics.inner {
                    let key = |name| {
                        (
                            benchmark.to_string(),
                            parameters.canonical(),
                            measure.to_string(),
                            name,
                        )
                    };
                    if results.version == BmfVersion::V1 {
                        values.extend(metric.inner.iter().map(|(name, value)| {
                            (
                                key(Some(name.clone())),
                                NamedMap::from([(name.clone(), *value)]),
                            )
                        }));
                    } else {
                        values.insert(key(None), metric.inner.clone());
                    }
                }
            }
        }
        values
    }

    /// Each benchmark's variants, by canonical parameters, with their measures.
    type Shape = BTreeMap<String, BTreeMap<String, Vec<String>>>;

    fn shape(array: &AdapterResultsArray) -> Shape {
        let [results] = array.inner.as_slice() else {
            panic!("expected one iteration");
        };
        results
            .inner
            .iter()
            .map(|(benchmark, entries)| {
                let variants = entries
                    .iter()
                    .map(|(parameters, metrics)| {
                        let mut measures = metrics
                            .inner
                            .keys()
                            .map(ToString::to_string)
                            .collect::<Vec<_>>();
                        measures.sort();
                        (parameters.canonical(), measures)
                    })
                    .collect();
                (benchmark.to_string(), variants)
            })
            .collect()
    }

    fn resolved<const N: usize>(adapters: [Option<Adapter>; N]) -> AdapterResultsArray {
        let inner = adapters
            .into_iter()
            .map(|resolved_adapter| AdapterResults {
                resolved_adapter,
                ..AdapterResults::default()
            })
            .collect::<Vec<_>>();
        AdapterResultsArray::from_iterations(inner)
    }

    /// The contract error names both versions.
    #[test]
    fn results_array_contract_error_names_both_versions() {
        let error = new_at(V1, Adapter::JsonV1, BmfVersion::V0);
        assert_eq!(
            error.to_string(),
            "Results parsed as BMF version 1 but were expected at version 0"
        );
    }

    /// The cap cuts results no leaf built, and counts the cut on their own iteration.
    #[test]
    fn results_array_cuts_results_built_directly() {
        let metric = (1..=30u8)
            .map(|number| format!("a{number:02}"))
            .chain(["value", "lower_value", "upper_value"].map(str::to_owned))
            .zip(1u8..)
            .map(|(name, number)| (name.parse().unwrap(), f64::from(number).into()))
            .collect::<NamedMap>();
        let metrics = AdapterMetrics::from(
            std::iter::once((
                "latency".parse::<MeasureNameId>().unwrap(),
                AdapterMetric::from(metric),
            ))
            .collect::<MetricsMap>(),
        );
        let results = AdapterResults::from(
            std::iter::once((
                "tests::capped".parse::<BenchmarkNameId>().unwrap(),
                std::iter::once((ParameterSet::default(), metrics)).collect(),
            ))
            .collect::<ResultsMap>(),
        );

        let array = AdapterResultsArray::from_iterations(vec![AdapterResults::default(), results]);
        let [empty, capped] = array.inner.as_slice() else {
            panic!("expected two iterations");
        };
        let metrics = variant(capped, "tests::capped", "{}");
        assert_eq!(names(metrics, "latency"), capped_names());
        assert_eq!(capped.skipped.metrics, 1);
        assert_eq!(empty.skipped.metrics, 0);
    }

    /// The cap keeps the three conventional names regardless of where they sort,
    /// keeps the rest lexicographically up to 32, and counts what it dropped,
    /// whichever adapter reached the leaf.
    #[test]
    fn results_array_metric_cap() {
        let results = fixture("v1_cap");
        for adapter in [Adapter::JsonV1, Adapter::Json, Adapter::Magic] {
            let capped = only(&v1_array(&results, adapter));
            let metrics = variant(&capped, "tests::capped", "{}");
            assert_eq!(names(metrics, "latency"), capped_names(), "{adapter}");
            assert_eq!(capped.skipped.metrics, 1, "{adapter}");
        }
    }

    /// 32 names, the most a measure keeps, all kept and none counted.
    #[test]
    fn results_array_cap_keeps_32() {
        let results = format!(
            r#"{{"tests::full": [{{"measures": {{"latency": {}}}}}]}}"#,
            numbered(1..=29, &["value", "lower_value", "upper_value"]),
        );
        let full = only(&v1_array(&results, Adapter::JsonV1));

        let metrics = variant(&full, "tests::full", "{}");
        assert_eq!(names(metrics, "latency"), capped_names());
        assert_eq!(full.skipped.metrics, 0);
    }

    /// The cap cuts every measure of every variant of every benchmark, and counts every cut.
    #[test]
    fn results_array_cap_cuts_every_measure() {
        let over = serde_json::from_str::<serde_json::Value>(&numbered(
            1..=30,
            &["value", "lower_value", "upper_value"],
        ))
        .unwrap();
        let entry = |size: u8| {
            serde_json::json!({
                "parameters": { "size": size },
                "measures": { "latency": over, "throughput": over },
            })
        };
        let results = serde_json::json!({
            "tests::first": [entry(1), entry(2)],
            "tests::second": [entry(1), entry(2)],
        })
        .to_string();
        let capped = only(&v1_array(&results, Adapter::JsonV1));

        for benchmark in ["tests::first", "tests::second"] {
            for parameters in [r#"{"size": 1}"#, r#"{"size": 2}"#] {
                let metrics = variant(&capped, benchmark, parameters);
                for measure in ["latency", "throughput"] {
                    assert_eq!(
                        names(metrics, measure),
                        capped_names(),
                        "{benchmark} {parameters} {measure}"
                    );
                }
            }
        }
        assert_eq!(capped.skipped.metrics, 8);
    }

    /// A name the leaf skips and a name the cap cuts on one measure both count.
    #[test]
    fn results_array_counts_skips_and_cuts_together() {
        let mut latency = serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(
            &numbered(1..=30, &["value", "lower_value", "upper_value"]),
        )
        .unwrap();
        latency.insert(
            "n".repeat(MetricName::MAX_LEN + 1),
            serde_json::Value::from(0),
        );
        let results = serde_json::json!({
            "tests::capped": [{ "measures": { "latency": latency } }],
        })
        .to_string();
        let capped = only(&v1_array(&results, Adapter::JsonV1));

        let metrics = variant(&capped, "tests::capped", "{}");
        assert_eq!(names(metrics, "latency"), capped_names());
        assert_eq!(capped.skipped.metrics, 2);
    }

    /// The cap applies to the merged variant rather than to either entry alone,
    /// keeping the conventional trio and the rest lexicographically.
    #[test]
    fn results_array_cap_applies_to_the_merged_variant() {
        let results = format!(
            r#"{{"tests::capped": [
                {{"measures": {{"latency": {}}}}},
                {{"measures": {{"latency": {}}}}}
            ]}}"#,
            numbered(1..=10, &[]),
            numbered(11..=30, &["value", "lower_value", "upper_value"]),
        );
        let capped = only(&v1_array(&results, Adapter::JsonV1));

        let metrics = variant(&capped, "tests::capped", "{}");
        assert_eq!(names(metrics, "latency"), capped_names());
        assert_eq!(capped.skipped.metrics, 1);
    }

    /// A name written by two entries is one name, never a drop: 33 metrics
    /// across two entries are 32 names and nothing is counted.
    #[test]
    fn results_array_overwrite_is_not_a_drop() {
        let results = format!(
            r#"{{"tests::overwritten": [
                {{"measures": {{"latency": {}}}}},
                {{"measures": {{"latency": {{"value": 99, "lower_value": 98, "upper_value": 97}}}}}}
            ]}}"#,
            numbered(1..=29, &["value"]),
        );
        let overwritten = only(&v1_array(&results, Adapter::JsonV1));

        let metrics = variant(&overwritten, "tests::overwritten", "{}");
        assert_eq!(names(metrics, "latency").len(), 32);
        assert_eq!(named(metrics, "latency", "a01"), Some(1.0.into()));
        assert_eq!(named(metrics, "latency", "value"), Some(99.0.into()));
        assert_eq!(overwritten.skipped.metrics, 0);
    }

    /// The survivor set is a property of the payload, not of hash iteration order.
    #[test]
    fn results_array_cap_is_deterministic() {
        let results = fixture("v1_cap");
        let expected = only(&v1_array(&results, Adapter::JsonV1));
        for _ in 0..64u32 {
            assert_eq!(only(&v1_array(&results, Adapter::JsonV1)), expected);
        }

        // The same names in a different order on the wire keep the same survivors.
        let permuted = only(&v1_array(&fixture("v1_cap_permuted"), Adapter::JsonV1));
        let metrics = variant(&permuted, "tests::capped", "{}");
        assert_eq!(
            names(metrics, "latency"),
            names(variant(&expected, "tests::capped", "{}"), "latency")
        );
        assert_eq!(permuted.skipped.metrics, 1);
    }

    /// The prefix goes in front of a harness leaf's names and a payload's names, joined with no
    /// delimiter. A leaf's prefixed name stays a name, and a payload's prefixed key is read as the
    /// payload would read it: a slug while it is one, else a name. A UUID names no benchmark by
    /// name, so it keeps.
    ///
    /// Kills: a prefix put after the name or joined with a delimiter, a leaf's names left
    /// unprefixed, a leaf's prefixed name read back as a slug, a prefixed slug kept a slug once
    /// it is not one or made a name while it is one, and a UUID turned into a name.
    #[test]
    fn results_array_prefixes_every_benchmark_name() {
        const UUID: &str = "123e4567-e89b-12d3-a456-426614174000";

        for adapter in [Adapter::RustBenchText, Adapter::Magic] {
            for (prefix, name, expected) in [
                ("api ", "bench_one", "api bench_one"),
                ("api-", "fib", "api-fib"),
            ] {
                let harness = format!("test {name} ... bench:       3,161 ns/iter (+/- 975)\n");
                let mut array = v1_array(&harness, adapter);
                array.prefix_benchmarks(&prefix.parse().unwrap());
                assert_eq!(
                    only(&array).inner.into_keys().collect::<Vec<_>>(),
                    vec![BenchmarkNameId::new_name(expected.parse().unwrap())],
                    "{adapter} {prefix:?}"
                );
            }
        }

        let entry = serde_json::json!([{ "measures": { "latency": { "value": 1.0 } } }]);
        let payload =
            serde_json::json!({ "fib": entry, "Fib Two": entry, UUID: entry }).to_string();
        let uuid: BenchmarkNameId = UUID.parse().unwrap();
        for (prefix, expected) in [
            (
                "api-",
                vec![
                    BenchmarkNameId::new_slug("api-fib".parse().unwrap()),
                    BenchmarkNameId::new_name("api-Fib Two".parse().unwrap()),
                    uuid.clone(),
                ],
            ),
            (
                "api ",
                vec![
                    BenchmarkNameId::new_name("api fib".parse().unwrap()),
                    BenchmarkNameId::new_name("api Fib Two".parse().unwrap()),
                    uuid,
                ],
            ),
        ] {
            let mut array = v1_array(&payload, Adapter::JsonV1);
            array.prefix_benchmarks(&prefix.parse().unwrap());
            assert_eq!(
                only(&array).inner.into_keys().collect::<HashSet<_>>(),
                expected.into_iter().collect::<HashSet<_>>(),
                "{prefix:?}"
            );
        }
    }

    /// A benchmark whose prefixed name passes the name limit is skipped and counted, and one that
    /// meets it is kept whole.
    ///
    /// Kills: a prefixed name past the limit stored, cut, or not counted, and a limit check off
    /// by one.
    #[test]
    fn results_array_skips_a_benchmark_whose_prefixed_name_is_too_long() {
        let prefix = "p".repeat(256);
        let fits = "f".repeat(BenchmarkName::MAX_LEN - prefix.len());
        let too_long = "t".repeat(BenchmarkName::MAX_LEN - prefix.len() + 1);
        let entry = serde_json::json!([{ "measures": { "latency": { "value": 1.0 } } }]);
        let payload = serde_json::json!({ fits.clone(): entry, too_long: entry }).to_string();
        let mut array = v1_array(&payload, Adapter::JsonV1);
        array.prefix_benchmarks(&prefix.parse().unwrap());
        assert_eq!(array.skipped().benchmarks, 1);
        assert_eq!(
            only(&array).inner.into_keys().collect::<Vec<_>>(),
            vec![BenchmarkNameId::new_name(
                format!("{prefix}{fits}").parse().unwrap()
            )]
        );
    }

    const K6_EXPORT: &str = "./tool_output/http/k6/export_simple.json";

    fn k6_array(input: &str) -> AdapterResultsArray {
        v1_array(input, Adapter::HttpK6)
    }

    fn k6() -> BenchmarkNameId {
        BenchmarkNameId::new_name("k6".parse().unwrap())
    }

    /// k6's one benchmark has no name of its own, so it takes the run's prefix trimmed of
    /// trailing whitespace, else `k6`.
    ///
    /// Kills: a prefix left untrimmed, trimmed in front, or put in front of `k6`, a prefix of
    /// whitespace that names the benchmark nothing, and `k6` kept despite a prefix.
    #[test]
    fn results_array_names_a_nameless_benchmark_by_the_trimmed_prefix_else_its_harness() {
        let input = std::fs::read_to_string(K6_EXPORT).expect("Failed to read a fixture");
        for (prefix, expected) in [
            (None, "k6"),
            (Some("api "), "api"),
            (Some("api"), "api"),
            (Some(" api\t "), " api"),
            (Some("api-"), "api-"),
            (Some("   "), "k6"),
        ] {
            let mut array = k6_array(&input);
            let prefix = prefix.map(|prefix| prefix.parse().unwrap());
            array.name_benchmarks(prefix.as_ref());
            let results = only(&array);
            assert_eq!(results.nameless, None, "{prefix:?}");
            assert_eq!(
                results.inner.into_keys().collect::<Vec<_>>(),
                vec![BenchmarkNameId::new_name(expected.parse().unwrap())],
                "{prefix:?}"
            );
        }
    }

    /// A leaf's named benchmarks take the prefix in front, and its nameless one takes the prefix
    /// trimmed, once.
    ///
    /// Kills: the nameless benchmark named before the named ones are prefixed, which puts the
    /// prefix in front of it twice, and named benchmarks left unprefixed beside it.
    #[test]
    fn results_array_prefixes_named_benchmarks_and_names_the_nameless_one_once() {
        let input = std::fs::read_to_string(K6_EXPORT).expect("Failed to read a fixture");
        let mut array = k6_array(&input);
        array.inner[0].inner.insert(
            BenchmarkNameId::new_name("GET /a".parse().unwrap()),
            BenchmarkEntries::from([(ParameterSet::default(), AdapterMetrics::default())]),
        );
        array.prefix_benchmarks(&"api ".parse().unwrap());
        assert_eq!(
            only(&array).inner.into_keys().collect::<HashSet<_>>(),
            HashSet::from([
                BenchmarkNameId::new_name("api GET /a".parse().unwrap()),
                BenchmarkNameId::new_name("api".parse().unwrap()),
            ])
        );
    }

    /// A nameless variant whose name and parameters a named benchmark already holds is skipped
    /// and counted, and its other variants join that benchmark.
    ///
    /// Kills: a nameless variant written over the named one, or skipped uncounted, and the named
    /// benchmark replaced whole.
    #[test]
    fn results_array_skips_a_nameless_variant_its_name_already_holds() {
        let input = std::fs::read_to_string(K6_EXPORT).expect("Failed to read a fixture");
        let mut array = k6_array(&input);
        let nameless = array.inner[0]
            .nameless
            .as_ref()
            .map_or(0, |nameless| nameless.entries.len());
        array.inner[0].inner.insert(
            k6(),
            BenchmarkEntries::from([(ParameterSet::default(), AdapterMetrics::default())]),
        );
        array.name_benchmarks(None);
        let results = only(&array);
        assert_eq!(results.skipped.variants, 1);
        let variants = &results.inner[&k6()];
        assert_eq!(variants.len(), nameless);
        assert_eq!(
            variants[&ParameterSet::default()],
            AdapterMetrics::default()
        );
    }

    /// A key only Bencher writes is found on a nameless benchmark too, before it is named.
    ///
    /// Kills: a check that reads the named benchmarks only, which stores a harness's reserved key.
    #[test]
    fn results_array_refuses_a_key_of_a_nameless_benchmark() {
        let input = std::fs::read_to_string(K6_EXPORT).expect("Failed to read a fixture");
        let mut array = k6_array(&input);
        assert_eq!(array.reserved_parameter_key(), None);
        let nameless = array.inner[0]
            .nameless
            .as_mut()
            .expect("no nameless benchmark");
        nameless.entries.insert(
            r#"{"bencher.source":"runner"}"#.parse().unwrap(),
            AdapterMetrics::default(),
        );
        assert_eq!(array.reserved_parameter_key(), Some("bencher.source"));
    }

    /// Before the server names it, a nameless benchmark is part of the results: it holds metrics,
    /// lists its measures, is cut to the per measure cap, and keeps only the measures kept.
    ///
    /// Kills: a check for metrics, a list of measures, the cap, or the measures filter that reads
    /// the named benchmarks only, which would record a k6 report as empty, store a metric past the
    /// cap, or keep a measure the run dropped.
    #[test]
    fn results_array_reads_a_nameless_benchmark_before_it_is_named() {
        let input = std::fs::read_to_string(K6_EXPORT).expect("Failed to read a fixture");
        let mut json = serde_json::from_str::<serde_json::Value>(&input).unwrap();
        for percent in 50..90 {
            json["metrics"]["http_req_duration"][format!("p({percent}.5)").as_str()] =
                serde_json::json!(1.0);
        }
        let mut array = k6_array(&json.to_string());
        assert!(array.has_metrics());
        assert_eq!(array.skipped().metrics, 46 - MAX_METRIC_NAMES);
        let latency: MeasureNameId = "latency".parse().unwrap();
        assert!(array.measures().contains(&latency));
        array.retain_measures(|measure| *measure == latency);
        let nameless = only(&array).nameless.expect("no nameless benchmark");
        assert_eq!(
            nameless
                .entries
                .keys()
                .map(ParameterSet::canonical)
                .collect::<HashSet<_>>(),
            HashSet::from([r#"{"@responses":"expected"}"#.to_owned(), "{}".to_owned()])
        );
        assert_eq!(
            nameless.entries[&ParameterSet::default()].inner[&latency]
                .inner
                .len(),
            MAX_METRIC_NAMES
        );
        array.retain_measures(|_| false);
        assert_eq!(only(&array).nameless, None);
    }

    fn fixture(suffix: &str) -> String {
        std::fs::read_to_string(format!("./tool_output/json/report_{suffix}.json"))
            .expect("Failed to read test file")
    }

    fn v1_array(results: &str, adapter: Adapter) -> AdapterResultsArray {
        AdapterResultsArray::new(&[results], adapter, Settings::new(None, BmfVersion::V1))
            .unwrap_or_else(|e| panic!("expected {adapter} to parse the payload: {e}"))
    }

    fn only(array: &AdapterResultsArray) -> AdapterResults {
        let [results] = array.inner.as_slice() else {
            panic!("expected one iteration");
        };
        results.clone()
    }

    /// A measure's metrics: `a01` up to the last of `numbers`, then each of `conventional`.
    fn numbered(numbers: std::ops::RangeInclusive<u8>, conventional: &[&str]) -> String {
        let metrics = numbers
            .map(|number| (format!("a{number:02}"), serde_json::json!(number)))
            .chain(
                conventional
                    .iter()
                    .zip(31u8..)
                    .map(|(name, number)| ((*name).to_owned(), serde_json::json!(number))),
            )
            .collect::<serde_json::Map<_, _>>();
        serde_json::Value::Object(metrics).to_string()
    }

    /// The 32 names the cap keeps out of `a01` to `a30` and the conventional trio:
    /// the trio, and the rest lexicographically, so `a30` is the one cut.
    fn capped_names() -> Vec<MetricName> {
        (1..=29u8)
            .map(|number| format!("a{number:02}"))
            .chain(["lower_value", "upper_value", "value"].map(str::to_owned))
            .map(|name| name.parse().unwrap())
            .collect()
    }
}
