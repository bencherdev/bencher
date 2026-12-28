//! The benchmark harnesses the adapters read, for their reference docs.

use std::collections::{BTreeMap, BTreeSet};

use bencher_json::{
    BmfVersion,
    project::{measure::built_in, report::Adapter},
};

use crate::{Adaptable as _, Settings, results::adapter_results::BenchmarkEntries, v0_parser};

/// Where each harness's sample is, from the workspace root.
pub const TOOL_OUTPUT: &str = "lib/bencher_adapter/tool_output";

/// Each measure a harness's output wrote, with the name of each of its metrics.
pub type MeasureMetrics = BTreeMap<String, BTreeSet<String>>;

/// One benchmark harness: the adapter that reads it, and what its reference docs show.
#[derive(Debug, Clone, Copy)]
pub struct Harness {
    /// The harness's own name, as its project spells it.
    pub name: &'static str,
    /// The adapter that reads every output format of the harness.
    pub adapter: Adapter,
    /// The adapters that each read one output format of the harness.
    pub formats: &'static [Adapter],
    pub family: Family,
    /// The `bencher run` flag that writes the results, for a harness that `bencher run` itself is.
    pub flag: Option<&'static str>,
    /// A sample of the harness's output, under `tool_output/`.
    pub sample: &'static str,
    /// Where the measures the harness writes are read from.
    pub measures: MeasuresFrom,
    /// The measure and metric to set a threshold on first.
    pub threshold: Threshold,
}

/// Where the measures a harness writes are read from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MeasuresFrom {
    /// Every output in the sample's directory: each built-in measure any of them writes.
    Outputs,
    /// The sample alone, for a harness that writes one measure.
    Sample,
    /// None: the results name their own measures.
    UserDefined,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Threshold {
    pub measure: &'static str,
    pub metric: &'static str,
}

/// The group of harnesses an adapter prefix names: custom results, a language, or a domain.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Family {
    Custom,
    CSharp,
    Cpp,
    Dart,
    Go,
    Haskell,
    Java,
    Js,
    Kotlin,
    Php,
    Python,
    Ruby,
    Rust,
    Shell,
    Swift,
    Http,
    Grpc,
    Network,
    Storage,
    Web,
}

impl Family {
    /// The adapter prefix.
    pub fn slug(self) -> &'static str {
        match self {
            Self::Custom => "custom",
            Self::CSharp => "c_sharp",
            Self::Cpp => "cpp",
            Self::Dart => "dart",
            Self::Go => "go",
            Self::Haskell => "haskell",
            Self::Java => "java",
            Self::Js => "js",
            Self::Kotlin => "kotlin",
            Self::Php => "php",
            Self::Python => "python",
            Self::Ruby => "ruby",
            Self::Rust => "rust",
            Self::Shell => "shell",
            Self::Swift => "swift",
            Self::Http => "http",
            Self::Grpc => "grpc",
            Self::Network => "network",
            Self::Storage => "storage",
            Self::Web => "web",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Custom => "Custom",
            Self::CSharp => "C#",
            Self::Cpp => "C++",
            Self::Dart => "Dart",
            Self::Go => "Go",
            Self::Haskell => "Haskell",
            Self::Java => "Java",
            Self::Js => "JavaScript",
            Self::Kotlin => "Kotlin",
            Self::Php => "PHP",
            Self::Python => "Python",
            Self::Ruby => "Ruby",
            Self::Rust => "Rust",
            Self::Shell => "Shell",
            Self::Swift => "Swift",
            Self::Http => "HTTP",
            Self::Grpc => "gRPC",
            Self::Network => "Network",
            Self::Storage => "Storage",
            Self::Web => "Web",
        }
    }

    /// The language the benchmarks are written in, for a language's family.
    pub fn language(self) -> Option<&'static str> {
        match self {
            Self::Custom
            | Self::Shell
            | Self::Http
            | Self::Grpc
            | Self::Network
            | Self::Storage
            | Self::Web => None,
            Self::CSharp
            | Self::Cpp
            | Self::Dart
            | Self::Go
            | Self::Haskell
            | Self::Java
            | Self::Js
            | Self::Kotlin
            | Self::Php
            | Self::Python
            | Self::Ruby
            | Self::Rust
            | Self::Swift => Some(self.name()),
        }
    }
}

impl Harness {
    /// The BMF versions the adapter reads results at.
    pub fn bmf_versions(&self) -> &'static [BmfVersion] {
        if v0_parser(self.adapter).is_some() {
            &[BmfVersion::V0, BmfVersion::V1]
        } else {
            &[BmfVersion::V1]
        }
    }

    /// Each measure and metric the adapter reads from `output` at BMF version 1, or `None` if
    /// it reads nothing.
    pub fn measures(&self, output: &str) -> Option<MeasureMetrics> {
        let results = self
            .adapter
            .convert(output, Settings::new(None, BmfVersion::V1))?;
        let mut measures = MeasureMetrics::new();
        let entries = results
            .inner
            .values()
            .chain(results.nameless.as_ref().map(|nameless| &nameless.entries));
        for metrics in entries.flat_map(BenchmarkEntries::values) {
            for (measure, metric) in &metrics.inner {
                measures
                    .entry(measure.to_string())
                    .or_default()
                    .extend(metric.inner.keys().map(ToString::to_string));
            }
        }
        (!measures.is_empty()).then_some(measures)
    }

    /// Each built-in measure, with its metrics, that the adapter reads from any of `outputs`.
    pub fn built_in_measures<'a, I>(&self, outputs: I) -> MeasureMetrics
    where
        I: IntoIterator<Item = &'a str>,
    {
        let mut measures = MeasureMetrics::new();
        for (measure, metrics) in outputs
            .into_iter()
            .filter_map(|output| self.measures(output))
            .flatten()
            .filter(|(measure, _)| built_in::from_measure(measure).is_some())
        {
            measures.entry(measure).or_default().extend(metrics);
        }
        measures
    }
}

const fn threshold(measure: &'static str, metric: &'static str) -> Threshold {
    Threshold { measure, metric }
}

macro_rules! harness {
    ($family:ident, $name:literal, $adapter:ident, [$($format:ident),*], $sample:literal, $measure:literal, $metric:literal) => {
        Harness {
            name: $name,
            adapter: Adapter::$adapter,
            formats: &[$(Adapter::$format),*],
            family: Family::$family,
            flag: None,
            sample: $sample,
            measures: MeasuresFrom::Outputs,
            threshold: threshold($measure, $metric),
        }
    };
}

/// Every harness, in the order of the harnesses index: by family, then by name.
pub const HARNESSES: &[Harness] = &[
    Harness {
        name: "BMF JSON",
        adapter: Adapter::Json,
        formats: &[Adapter::JsonV0, Adapter::JsonV1],
        family: Family::Custom,
        flag: None,
        sample: "json/report_v1_latency.json",
        measures: MeasuresFrom::UserDefined,
        threshold: threshold("latency", "value"),
    },
    Harness {
        name: "Build Time",
        adapter: Adapter::Json,
        formats: &[],
        family: Family::Custom,
        flag: Some("--build-time"),
        sample: "json/report_v1_build_time.json",
        measures: MeasuresFrom::Sample,
        threshold: threshold("build-time", "value"),
    },
    Harness {
        name: "File Size",
        adapter: Adapter::Json,
        formats: &[],
        family: Family::Custom,
        flag: Some("--file-size"),
        sample: "json/report_v1_file_size.json",
        measures: MeasuresFrom::Sample,
        threshold: threshold("file-size", "value"),
    },
    harness!(
        CSharp,
        "BenchmarkDotNet",
        CSharpDotNet,
        [],
        "c_sharp/dot_net/two.json",
        "latency",
        "median"
    ),
    harness!(
        Cpp,
        "Catch2",
        CppCatch2,
        [CppCatch2Xml, CppCatch2Text],
        "cpp/catch2/two.txt",
        "latency",
        "mean"
    ),
    harness!(
        Cpp,
        "Google Benchmark",
        CppGoogle,
        [],
        "cpp/google/threads_argument.json",
        "latency",
        "mean"
    ),
    harness!(
        Cpp,
        "nanobench",
        CppNanobench,
        [CppNanobenchJson, CppNanobenchText],
        "cpp/nanobench/json_single.json",
        "latency",
        "median"
    ),
    harness!(
        Dart,
        "benchmark_harness",
        DartBenchmarkHarness,
        [],
        "dart/benchmark_harness/bench.txt",
        "latency",
        "mean"
    ),
    harness!(
        Go,
        "go test -bench",
        GoBench,
        [GoBenchJson, GoBenchText],
        "go/bench/five.txt",
        "latency",
        "mean"
    ),
    harness!(
        Haskell,
        "criterion",
        HaskellCriterion,
        [],
        "haskell/criterion/bench_single.json",
        "latency",
        "mean"
    ),
    harness!(
        Java,
        "JMH",
        JavaJmh,
        [],
        "java/jmh/throughput.json",
        "throughput",
        "median"
    ),
    harness!(
        Js,
        "Benchmark.js",
        JsBenchmark,
        [],
        "js/benchmark/four.txt",
        "throughput",
        "mean"
    ),
    harness!(
        Js,
        "console.time",
        JsTime,
        [],
        "js/time/four.txt",
        "latency",
        "value"
    ),
    harness!(
        Js,
        "Deno bench",
        JsDeno,
        [],
        "js/deno/single.json",
        "latency",
        "mean"
    ),
    harness!(
        Js,
        "mitata",
        JsMitata,
        [],
        "js/mitata/counters_unprivileged.json",
        "latency",
        "median"
    ),
    harness!(
        Js,
        "Reassure",
        JsReassure,
        [],
        "js/reassure/baseline.perf",
        "latency",
        "mean"
    ),
    harness!(
        Js,
        "tinybench",
        JsTinybench,
        [],
        "js/tinybench/shapes.json",
        "latency",
        "median"
    ),
    harness!(
        Js,
        "Vitest",
        JsVitest,
        [JsVitestV1, JsVitestV5],
        "js/vitest/two.json",
        "latency",
        "median"
    ),
    harness!(
        Kotlin,
        "kotlinx-benchmark",
        KotlinKotlinx,
        [],
        "kotlin/kotlinx/one_linuxX64.json",
        "latency",
        "median"
    ),
    harness!(
        Php,
        "PHPBench",
        PhpPhpbench,
        [],
        "php/phpbench/baseline.xml",
        "latency",
        "mode"
    ),
    harness!(
        Python,
        "asv",
        PythonAsv,
        [PythonAsvJson, PythonAsvText],
        "python/asv/kinds.json",
        "latency",
        "median"
    ),
    harness!(
        Python,
        "pyperf",
        PythonPyperf,
        [],
        "python/pyperf/two_values.json",
        "latency",
        "median"
    ),
    harness!(
        Python,
        "pytest-benchmark",
        PythonPytest,
        [],
        "python/pytest/two.json",
        "latency",
        "median"
    ),
    harness!(
        Ruby,
        "Benchmark",
        RubyBenchmark,
        [],
        "ruby/benchmark/bm.txt",
        "latency",
        "value"
    ),
    harness!(
        Ruby,
        "benchmark-ips",
        RubyBenchmarkIps,
        [],
        "ruby/benchmark_ips/fast_slow.json",
        "throughput",
        "mean"
    ),
    harness!(
        Rust,
        "Criterion",
        RustCriterion,
        [RustCriterionJson, RustCriterionText],
        "rust/criterion/many.txt",
        "latency",
        "typical"
    ),
    harness!(
        Rust,
        "Divan",
        RustDivan,
        [],
        "rust/divan/edge_default.txt",
        "latency",
        "median"
    ),
    harness!(
        Rust,
        "Gungraun",
        RustGungraun,
        [RustGungraunStdout, RustGungraunJson],
        "rust/gungraun/delta.txt",
        "instructions",
        "value"
    ),
    harness!(
        Rust,
        "Iai",
        RustIai,
        [],
        "rust/iai/two.txt",
        "instructions",
        "value"
    ),
    harness!(
        Rust,
        "libtest bench",
        RustBench,
        [RustBenchJson, RustBenchText],
        "rust/bench/many.txt",
        "latency",
        "median"
    ),
    harness!(
        Shell,
        "Hyperfine",
        ShellHyperfine,
        [ShellHyperfineV1, ShellHyperfineV2],
        "shell/hyperfine/v2_two.json",
        "latency",
        "median"
    ),
    harness!(
        Shell,
        "time",
        ShellTime,
        [ShellTimeGnu, ShellTimePosix],
        "shell/time/bash_default.txt",
        "latency",
        "value"
    ),
    harness!(
        Swift,
        "package-benchmark",
        SwiftBenchmark,
        [SwiftBenchmarkInflux, SwiftBenchmarkText],
        "swift/benchmark/text_time_units_us.txt",
        "latency",
        "median"
    ),
    harness!(
        Http,
        "Artillery",
        HttpArtillery,
        [],
        "http/artillery/basic.json",
        "latency",
        "p99"
    ),
    harness!(
        Http,
        "autocannon",
        HttpAutocannon,
        [],
        "http/autocannon/fast.json",
        "latency",
        "p99"
    ),
    harness!(
        Http,
        "bombardier",
        HttpBombardier,
        [],
        "http/bombardier/count.json",
        "latency",
        "p99"
    ),
    harness!(
        Http,
        "Fortio",
        HttpFortio,
        [],
        "http/fortio/fast.json",
        "latency",
        "p99"
    ),
    harness!(
        Http,
        "Gatling",
        HttpGatling,
        [],
        "http/gatling/fast_3.16.0.txt",
        "latency",
        "p99"
    ),
    harness!(
        Http,
        "hey",
        HttpHey,
        [],
        "http/hey/fast.txt",
        "latency",
        "p99"
    ),
    harness!(
        Http,
        "JMeter",
        HttpJmeter,
        [],
        "http/jmeter/fast.statistics.json",
        "latency",
        "p99"
    ),
    harness!(
        Http,
        "k6",
        HttpK6,
        [HttpK6Json, HttpK6JsonSummary],
        "http/k6/export_simple.json",
        "latency",
        "p95"
    ),
    harness!(
        Http,
        "Locust",
        HttpLocust,
        [HttpLocustCsv, HttpLocustJson],
        "http/locust/basic_stats.csv",
        "latency",
        "p99"
    ),
    harness!(
        Http,
        "oha",
        HttpOha,
        [HttpOhaJson, HttpOhaText],
        "http/oha/fast.json",
        "latency",
        "p99"
    ),
    harness!(
        Http,
        "Vegeta",
        HttpVegeta,
        [HttpVegetaJson, HttpVegetaText],
        "http/vegeta/fast.json",
        "latency",
        "p99"
    ),
    harness!(
        Http,
        "wrk",
        HttpWrk,
        [],
        "http/wrk/fast.txt",
        "latency",
        "mean"
    ),
    harness!(
        Grpc,
        "ghz",
        GrpcGhz,
        [GrpcGhzJson, GrpcGhzText],
        "grpc/ghz/ok_summary.txt",
        "latency",
        "p99"
    ),
    harness!(
        Network,
        "iperf3",
        NetworkIperf3,
        [],
        "network/iperf3/tcp.json",
        "bits-throughput",
        "mean"
    ),
    harness!(
        Storage,
        "fio",
        StorageFio,
        [StorageFioJson, StorageFioText],
        "storage/fio/randread_3.36.json",
        "completion-latency",
        "p99"
    ),
    harness!(
        Web,
        "Lighthouse",
        WebLighthouse,
        [],
        "web/lighthouse/perf_only.json",
        "largest-contentful-paint",
        "value"
    ),
];

#[cfg(test)]
pub(crate) mod tests {
    use bencher_json::{
        BmfVersion,
        project::{measure::built_in, report::Adapter},
    };

    use super::{Family, HARNESSES};
    use crate::{AdapterError, AdapterResultsArray, Settings};

    /// Every adapter, from the JSON schema its derive writes, so a new variant is in it.
    pub(crate) fn every_adapter() -> Vec<Adapter> {
        fn names(value: &serde_json::Value, out: &mut Vec<String>) {
            match value {
                serde_json::Value::Object(map) => {
                    if let Some(serde_json::Value::Array(values)) = map.get("enum") {
                        out.extend(
                            values
                                .iter()
                                .filter_map(|v| v.as_str().map(ToOwned::to_owned)),
                        );
                    }
                    map.values().for_each(|v| names(v, out));
                },
                serde_json::Value::Array(values) => values.iter().for_each(|v| names(v, out)),
                serde_json::Value::Null
                | serde_json::Value::Bool(_)
                | serde_json::Value::Number(_)
                | serde_json::Value::String(_) => {},
            }
        }
        let schema = serde_json::to_value(schemars::schema_for!(Adapter)).unwrap();
        let mut out = Vec::new();
        names(&schema, &mut out);
        out.iter()
            .map(|name| serde_json::from_value(serde_json::Value::String(name.clone())).unwrap())
            .collect()
    }

    /// The harnesses that name an adapter of their own, not a `bencher run` flag.
    fn adapter_harnesses() -> impl Iterator<Item = &'static super::Harness> {
        HARNESSES.iter().filter(|harness| harness.flag.is_none())
    }

    // Kills a new adapter with no harness, an adapter listed twice, a format under the wrong
    // harness, and `magic` or a language's node listed as a harness.
    #[test]
    fn every_adapter_reads_one_harness() {
        let adapters = every_adapter();
        assert!(adapters.contains(&Adapter::Magic), "{adapters:?}");
        for adapter in adapters {
            let listed = adapter_harnesses()
                .filter(|harness| harness.adapter == adapter || harness.formats.contains(&adapter))
                .count();
            let expected = usize::from(adapter.normalize() != Adapter::Magic);
            assert_eq!(listed, expected, "{adapter}");
        }
        for harness in HARNESSES {
            for format in harness.formats {
                assert!(
                    format
                        .to_string()
                        .starts_with(&format!("{}_", harness.adapter)),
                    "{format} is not a format of {}",
                    harness.adapter
                );
            }
        }
    }

    // Kills a sample the adapter cannot read, and a first threshold on a measure or a metric
    // the harness does not write, or on a measure with no known better direction.
    #[test]
    fn each_sample_writes_its_first_threshold() {
        for harness in HARNESSES {
            let path = format!("./tool_output/{}", harness.sample);
            let output = std::fs::read_to_string(&path).unwrap();
            let measures = harness
                .measures(&output)
                .unwrap_or_else(|| panic!("{} reads nothing from {path}", harness.name));
            let metrics = measures.get(harness.threshold.measure).unwrap_or_else(|| {
                panic!("{} writes no {}", harness.name, harness.threshold.measure)
            });
            assert!(
                metrics.contains(harness.threshold.metric),
                "{} writes no {} for {}: {metrics:?}",
                harness.name,
                harness.threshold.metric,
                harness.threshold.measure
            );
            let better = built_in::from_measure(harness.threshold.measure)
                .and_then(|measure| measure.better);
            assert!(
                better.is_some(),
                "{}: {}",
                harness.name,
                harness.threshold.measure
            );
        }
    }

    // Kills a harness listed at a BMF version that refuses its adapter, and one that leaves out
    // a version its adapter reads.
    #[test]
    fn each_adapter_refuses_the_versions_not_listed() {
        for harness in HARNESSES {
            let output =
                std::fs::read_to_string(format!("./tool_output/{}", harness.sample)).unwrap();
            for bmf_version in [BmfVersion::V0, BmfVersion::V1] {
                let refused = matches!(
                    AdapterResultsArray::new(
                        &[&output],
                        harness.adapter,
                        Settings::new(None, bmf_version)
                    ),
                    Err(AdapterError::V1Only(_))
                );
                assert_eq!(
                    refused,
                    !harness.bmf_versions().contains(&bmf_version),
                    "{} at version {bmf_version}",
                    harness.name
                );
            }
        }
    }

    /// The harnesses whose first threshold is not the metric that every view of a report shows
    /// first, each with why.
    fn threshold_exception(name: &str) -> Option<&'static str> {
        Some(match name {
            "Artillery" | "autocannon" | "bombardier" | "fio" | "Fortio" | "Gatling" | "ghz"
            | "hey" | "JMeter" | "k6" | "Locust" | "oha" | "Vegeta" => {
                "a load test is about its slowest requests, which a median hides"
            },
            "PHPBench" => "its docs call the mode the best predictor",
            _ => return None,
        })
    }

    // Kills a first threshold on a metric other than the one that the run output and the pull
    // request comment show for the harness's own output, unless a reason is written down.
    #[test]
    fn each_first_threshold_is_the_default_metric() {
        for harness in HARNESSES {
            let output =
                std::fs::read_to_string(format!("./tool_output/{}", harness.sample)).unwrap();
            let measures = harness.measures(&output).unwrap();
            let names = measures[harness.threshold.measure]
                .iter()
                .map(|name| name.parse().unwrap())
                .collect::<Vec<bencher_json::MetricName>>();
            let default = names
                .iter()
                .min_by_key(|&name| bencher_comment::metric_preference(name))
                .unwrap();
            assert_eq!(
                default.as_ref() == harness.threshold.metric,
                threshold_exception(harness.name).is_none(),
                "{}: {} is first, and {default} is the default of {names:?}",
                harness.name,
                harness.threshold.metric,
            );
        }
    }

    // Kills an index out of order: by family, custom first, then by name, whatever its case.
    #[test]
    fn harnesses_follow_the_index_order() {
        let order = |harness: &super::Harness| (harness.family, harness.name.to_lowercase());
        assert!(
            HARNESSES.is_sorted_by_key(order),
            "{:?}",
            HARNESSES
                .iter()
                .map(|harness| harness.name)
                .collect::<Vec<_>>()
        );
        assert_eq!(
            HARNESSES.first().map(|harness| harness.family),
            Some(Family::Custom)
        );
        let mut names = HARNESSES
            .iter()
            .map(|harness| harness.name)
            .collect::<Vec<_>>();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), HARNESSES.len());
    }
}
