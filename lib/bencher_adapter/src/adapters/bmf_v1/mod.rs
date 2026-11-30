use bencher_json::project::report::Adapter;

use crate::{
    Adaptable as _, AdapterError, Settings,
    adapters::{
        bmf_v1::{
            c_sharp::dot_net::AdapterCSharpDotNetV1,
            cpp::{
                catch2::AdapterCppCatch2V1, catch2_text::AdapterCppCatch2Text,
                catch2_xml::AdapterCppCatch2Xml, google::AdapterCppGoogleV1,
                nanobench::AdapterCppNanobench, nanobench_json::AdapterCppNanobenchJson,
                nanobench_text::AdapterCppNanobenchText,
            },
            dart::benchmark_harness::AdapterDartBenchmarkHarnessV1,
            go::bench::{AdapterGoBenchJson, AdapterGoBenchText, AdapterGoBenchV1},
            grpc::{
                ghz::AdapterGrpcGhz, ghz_json::AdapterGrpcGhzJson, ghz_text::AdapterGrpcGhzText,
            },
            haskell::criterion::AdapterHaskellCriterion,
            http::{
                artillery::AdapterHttpArtillery, autocannon::AdapterHttpAutocannon,
                bombardier::AdapterHttpBombardier, fortio::AdapterHttpFortio,
                gatling::AdapterHttpGatling, hey::AdapterHttpHey, jmeter::AdapterHttpJmeter,
                k6::AdapterHttpK6, k6_json::AdapterHttpK6Json,
                k6_json_summary::AdapterHttpK6JsonSummary, locust::AdapterHttpLocust,
                locust_csv::AdapterHttpLocustCsv, locust_json::AdapterHttpLocustJson,
                oha::AdapterHttpOha, oha_json::AdapterHttpOhaJson, oha_text::AdapterHttpOhaText,
                vegeta::AdapterHttpVegeta, vegeta_json::AdapterHttpVegetaJson,
                vegeta_text::AdapterHttpVegetaText, wrk::AdapterHttpWrk,
            },
            java::jmh::AdapterJavaJmhV1,
            js::{
                benchmark::AdapterJsBenchmarkV1,
                deno::AdapterJsDeno,
                mitata::AdapterJsMitata,
                reassure::AdapterJsReassure,
                time::AdapterJsTimeV1,
                tinybench::AdapterJsTinybench,
                vitest::{AdapterJsVitestOutputJson, AdapterJsVitestReporter, AdapterJsVitestV1},
            },
            kotlin::kotlinx::AdapterKotlinKotlinx,
            network::iperf3::AdapterNetworkIperf3,
            php::phpbench::AdapterPhpPhpbench,
            python::{
                asv::{AdapterPythonAsvJson, AdapterPythonAsvText, AdapterPythonAsvV1},
                pyperf::AdapterPythonPyperf,
                pytest::AdapterPythonPytestV1,
            },
            ruby::{benchmark::AdapterRubyBenchmarkV1, benchmark_ips::AdapterRubyBenchmarkIps},
            rust::{
                bench::{AdapterRustBenchJson, AdapterRustBenchText, AdapterRustBenchV1},
                criterion::AdapterRustCriterionV1,
                criterion_json::AdapterRustCriterionJson,
                criterion_text::AdapterRustCriterionText,
                divan::AdapterRustDivan,
                gungraun::AdapterRustGungraunV1,
                gungraun_json::AdapterRustGungraunJsonV1,
                gungraun_stdout::AdapterRustGungraunStdoutV1,
                iai::AdapterRustIaiV1,
            },
            shell::hyperfine::{
                AdapterShellHyperfine1, AdapterShellHyperfine2, AdapterShellHyperfineV1,
            },
            shell::{
                time::AdapterShellTime, time_gnu::AdapterShellTimeGnu,
                time_posix::AdapterShellTimePosix,
            },
            storage::{
                fio::AdapterStorageFio, fio_json::AdapterStorageFioJson,
                fio_text::AdapterStorageFioText,
            },
            swift::{
                benchmark::AdapterSwiftBenchmark, benchmark_influx::AdapterSwiftBenchmarkInflux,
                benchmark_text::AdapterSwiftBenchmarkText,
            },
            web::lighthouse::AdapterWebLighthouse,
        },
        json::v1::AdapterJsonV1,
    },
    convert_v0,
    results::adapter_results::AdapterResults,
};

pub mod c_sharp;
pub mod cpp;
pub mod dart;
mod finite;
pub mod go;
pub mod grpc;
pub mod haskell;
pub mod http;
pub mod java;
pub mod js;
pub mod kotlin;
mod leaf;
mod magic;
pub mod network;
mod percentile;
pub mod php;
pub mod python;
pub mod ruby;
mod runs;
pub mod rust;
pub mod shell;
pub mod storage;
pub mod swift;
pub mod web;

use magic::AdapterMagicV1;

/// The BMF version 1 adapter tree.
///
/// `json_v0` parses with the version 0 tree, whose results the declared version then refuses.
pub(crate) fn convert(adapter: Adapter, input: &str, settings: Settings) -> Option<AdapterResults> {
    match adapter {
        Adapter::Magic
        | Adapter::Rust
        | Adapter::Cpp
        | Adapter::Go
        | Adapter::Java
        | Adapter::CSharp
        | Adapter::Js
        | Adapter::Python
        | Adapter::Ruby
        | Adapter::Shell
        | Adapter::Dart => AdapterMagicV1::parse(input, settings),
        Adapter::Json | Adapter::JsonV1 => AdapterJsonV1::parse(input, settings),
        Adapter::RustBench => AdapterRustBenchV1::parse(input, settings),
        Adapter::RustBenchJson => AdapterRustBenchJson::parse(input, settings),
        Adapter::RustBenchText => AdapterRustBenchText::parse(input, settings),
        Adapter::RustCriterion => AdapterRustCriterionV1::parse(input, settings),
        Adapter::RustCriterionJson => AdapterRustCriterionJson::parse(input, settings),
        Adapter::RustCriterionText => AdapterRustCriterionText::parse(input, settings),
        Adapter::RustIai => AdapterRustIaiV1::parse(input, settings),
        Adapter::RustGungraun => AdapterRustGungraunV1::parse(input, settings),
        Adapter::RustGungraunJson => AdapterRustGungraunJsonV1::parse(input, settings),
        Adapter::RustGungraunStdout => AdapterRustGungraunStdoutV1::parse(input, settings),
        Adapter::RustDivan => AdapterRustDivan::parse(input, settings),
        Adapter::CppGoogle => AdapterCppGoogleV1::parse(input, settings),
        Adapter::CppCatch2 => AdapterCppCatch2V1::parse(input, settings),
        Adapter::CppCatch2Xml => AdapterCppCatch2Xml::parse(input, settings),
        Adapter::CppCatch2Text => AdapterCppCatch2Text::parse(input, settings),
        Adapter::CppNanobench => AdapterCppNanobench::parse(input, settings),
        Adapter::CppNanobenchJson => AdapterCppNanobenchJson::parse(input, settings),
        Adapter::CppNanobenchText => AdapterCppNanobenchText::parse(input, settings),
        Adapter::GoBench => AdapterGoBenchV1::parse(input, settings),
        Adapter::GoBenchJson => AdapterGoBenchJson::parse(input, settings),
        Adapter::GoBenchText => AdapterGoBenchText::parse(input, settings),
        Adapter::JavaJmh => AdapterJavaJmhV1::parse(input, settings),
        Adapter::CSharpDotNet => AdapterCSharpDotNetV1::parse(input, settings),
        Adapter::JsBenchmark => AdapterJsBenchmarkV1::parse(input, settings),
        Adapter::JsTime => AdapterJsTimeV1::parse(input, settings),
        Adapter::JsVitest => AdapterJsVitestV1::parse(input, settings),
        Adapter::JsVitestV5 => AdapterJsVitestReporter::parse(input, settings),
        Adapter::JsVitestV1 => AdapterJsVitestOutputJson::parse(input, settings),
        Adapter::JsDeno => AdapterJsDeno::parse(input, settings),
        Adapter::JsMitata => AdapterJsMitata::parse(input, settings),
        Adapter::JsTinybench => AdapterJsTinybench::parse(input, settings),
        Adapter::JsReassure => AdapterJsReassure::parse(input, settings),
        Adapter::DartBenchmarkHarness => AdapterDartBenchmarkHarnessV1::parse(input, settings),
        Adapter::KotlinKotlinx => AdapterKotlinKotlinx::parse(input, settings),
        Adapter::PhpPhpbench => AdapterPhpPhpbench::parse(input, settings),
        Adapter::PythonAsv => AdapterPythonAsvV1::parse(input, settings),
        Adapter::PythonAsvJson => AdapterPythonAsvJson::parse(input, settings),
        Adapter::PythonAsvText => AdapterPythonAsvText::parse(input, settings),
        Adapter::PythonPytest => AdapterPythonPytestV1::parse(input, settings),
        Adapter::PythonPyperf => AdapterPythonPyperf::parse(input, settings),
        Adapter::RubyBenchmark => AdapterRubyBenchmarkV1::parse(input, settings),
        Adapter::RubyBenchmarkIps => AdapterRubyBenchmarkIps::parse(input, settings),
        Adapter::ShellHyperfine => AdapterShellHyperfineV1::parse(input, settings),
        Adapter::ShellHyperfineV1 => AdapterShellHyperfine1::parse(input, settings),
        Adapter::ShellHyperfineV2 => AdapterShellHyperfine2::parse(input, settings),
        Adapter::HttpK6 => AdapterHttpK6::parse(input, settings),
        Adapter::HttpK6Json => AdapterHttpK6Json::parse(input, settings),
        Adapter::HttpK6JsonSummary => AdapterHttpK6JsonSummary::parse(input, settings),
        Adapter::HttpWrk => AdapterHttpWrk::parse(input, settings),
        Adapter::HttpOha => AdapterHttpOha::parse(input, settings),
        Adapter::HttpOhaJson => AdapterHttpOhaJson::parse(input, settings),
        Adapter::HttpOhaText => AdapterHttpOhaText::parse(input, settings),
        Adapter::HttpVegeta => AdapterHttpVegeta::parse(input, settings),
        Adapter::HttpVegetaJson => AdapterHttpVegetaJson::parse(input, settings),
        Adapter::HttpVegetaText => AdapterHttpVegetaText::parse(input, settings),
        Adapter::HttpAutocannon => AdapterHttpAutocannon::parse(input, settings),
        Adapter::HttpFortio => AdapterHttpFortio::parse(input, settings),
        Adapter::HttpBombardier => AdapterHttpBombardier::parse(input, settings),
        Adapter::HttpLocust => AdapterHttpLocust::parse(input, settings),
        Adapter::HttpLocustCsv => AdapterHttpLocustCsv::parse(input, settings),
        Adapter::HttpLocustJson => AdapterHttpLocustJson::parse(input, settings),
        Adapter::HttpJmeter => AdapterHttpJmeter::parse(input, settings),
        Adapter::HttpArtillery => AdapterHttpArtillery::parse(input, settings),
        Adapter::HttpGatling => AdapterHttpGatling::parse(input, settings),
        Adapter::HttpHey => AdapterHttpHey::parse(input, settings),
        Adapter::GrpcGhz => AdapterGrpcGhz::parse(input, settings),
        Adapter::GrpcGhzJson => AdapterGrpcGhzJson::parse(input, settings),
        Adapter::GrpcGhzText => AdapterGrpcGhzText::parse(input, settings),
        Adapter::StorageFio => AdapterStorageFio::parse(input, settings),
        Adapter::StorageFioJson => AdapterStorageFioJson::parse(input, settings),
        Adapter::StorageFioText => AdapterStorageFioText::parse(input, settings),
        Adapter::NetworkIperf3 => AdapterNetworkIperf3::parse(input, settings),
        Adapter::SwiftBenchmark => AdapterSwiftBenchmark::parse(input, settings),
        Adapter::SwiftBenchmarkInflux => AdapterSwiftBenchmarkInflux::parse(input, settings),
        Adapter::SwiftBenchmarkText => AdapterSwiftBenchmarkText::parse(input, settings),
        Adapter::HaskellCriterion => AdapterHaskellCriterion::parse(input, settings),
        Adapter::WebLighthouse => AdapterWebLighthouse::parse(input, settings),
        Adapter::ShellTime => AdapterShellTime::parse(input, settings),
        Adapter::ShellTimeGnu => AdapterShellTimeGnu::parse(input, settings),
        Adapter::ShellTimePosix => AdapterShellTimePosix::parse(input, settings),
        Adapter::JsonV0 => convert_v0(adapter, input, settings),
    }
}

/// The error for a JMH-shaped report that `adapter` refused because another harness or a JMH
/// before 1.19 wrote it, which names that writer and how to read its results, under `java_jmh`
/// and the nodes that try it.
pub(crate) fn refusal(adapter: Adapter, input: &str) -> Option<AdapterError> {
    matches!(adapter, Adapter::Magic | Adapter::Java | Adapter::JavaJmh)
        .then(|| AdapterJavaJmhV1::lookalike(input))
        .flatten()
        .map(AdapterError::JmhLookalike)
}

/// The error for output that `adapter` refused because its harness reports the run as failed,
/// which names the harness's own reason.
pub(crate) fn failure(adapter: Adapter, input: &str) -> Option<AdapterError> {
    matches!(adapter, Adapter::Magic | Adapter::WebLighthouse)
        .then(|| AdapterWebLighthouse::failure(input))
        .flatten()
        .map(|reason| AdapterError::FailedRun {
            adapter: Adapter::WebLighthouse,
            reason,
        })
}

#[cfg(test)]
mod test_bmf_v1 {
    use bencher_json::{BmfVersion, project::report::Adapter};
    use std::path::{Path, PathBuf};

    use pretty_assertions::assert_eq;

    use crate::{
        Adaptable as _, Settings,
        adapters::json::{
            test_json::{V0_FIXTURES, V1_FIXTURES, fixture_path, version_settings},
            v1::AdapterJsonV1,
        },
        convert_v0,
    };

    const ADAPTERS: [Adapter; 94] = [
        Adapter::Magic,
        Adapter::Json,
        Adapter::JsonV0,
        Adapter::JsonV1,
        Adapter::Rust,
        Adapter::RustBench,
        Adapter::RustBenchJson,
        Adapter::RustBenchText,
        Adapter::RustCriterion,
        Adapter::RustCriterionJson,
        Adapter::RustCriterionText,
        Adapter::RustIai,
        Adapter::RustGungraun,
        Adapter::RustGungraunStdout,
        Adapter::RustGungraunJson,
        Adapter::RustDivan,
        Adapter::Cpp,
        Adapter::CppGoogle,
        Adapter::CppCatch2,
        Adapter::CppCatch2Xml,
        Adapter::CppCatch2Text,
        Adapter::CppNanobench,
        Adapter::CppNanobenchJson,
        Adapter::CppNanobenchText,
        Adapter::Go,
        Adapter::GoBench,
        Adapter::GoBenchJson,
        Adapter::GoBenchText,
        Adapter::Java,
        Adapter::JavaJmh,
        Adapter::CSharp,
        Adapter::CSharpDotNet,
        Adapter::Js,
        Adapter::JsBenchmark,
        Adapter::JsTime,
        Adapter::JsVitest,
        Adapter::JsVitestV1,
        Adapter::JsVitestV5,
        Adapter::JsDeno,
        Adapter::JsMitata,
        Adapter::JsTinybench,
        Adapter::JsReassure,
        Adapter::Python,
        Adapter::PythonAsv,
        Adapter::PythonAsvJson,
        Adapter::PythonAsvText,
        Adapter::PythonPytest,
        Adapter::PythonPyperf,
        Adapter::Ruby,
        Adapter::RubyBenchmark,
        Adapter::RubyBenchmarkIps,
        Adapter::Shell,
        Adapter::ShellHyperfine,
        Adapter::ShellHyperfineV1,
        Adapter::ShellHyperfineV2,
        Adapter::Dart,
        Adapter::DartBenchmarkHarness,
        Adapter::HttpK6,
        Adapter::HttpK6Json,
        Adapter::HttpK6JsonSummary,
        Adapter::HttpWrk,
        Adapter::HttpOha,
        Adapter::HttpOhaJson,
        Adapter::HttpOhaText,
        Adapter::HttpVegeta,
        Adapter::HttpVegetaJson,
        Adapter::HttpVegetaText,
        Adapter::HttpAutocannon,
        Adapter::HttpFortio,
        Adapter::HttpBombardier,
        Adapter::HttpLocust,
        Adapter::HttpLocustCsv,
        Adapter::HttpLocustJson,
        Adapter::HttpJmeter,
        Adapter::HttpArtillery,
        Adapter::HttpGatling,
        Adapter::HttpHey,
        Adapter::GrpcGhz,
        Adapter::GrpcGhzJson,
        Adapter::GrpcGhzText,
        Adapter::StorageFio,
        Adapter::StorageFioJson,
        Adapter::StorageFioText,
        Adapter::NetworkIperf3,
        Adapter::SwiftBenchmark,
        Adapter::SwiftBenchmarkInflux,
        Adapter::SwiftBenchmarkText,
        Adapter::KotlinKotlinx,
        Adapter::PhpPhpbench,
        Adapter::HaskellCriterion,
        Adapter::WebLighthouse,
        Adapter::ShellTime,
        Adapter::ShellTimeGnu,
        Adapter::ShellTimePosix,
    ];

    /// Every adapter that parses a v1 payload at version 1 resolves it through
    /// the `json_v1` leaf, and records that leaf.
    #[test]
    fn bmf_v1_json_payload_resolves_to_json_v1() {
        for adapter in [Adapter::Magic, Adapter::Json, Adapter::JsonV1] {
            for suffix in V1_FIXTURES {
                let input = read(Path::new(&fixture_path(suffix)));
                let results = adapter
                    .convert(&input, version_settings(BmfVersion::V1))
                    .unwrap_or_else(|| panic!("expected {adapter} to parse {suffix}"));
                assert_eq!(
                    results.resolved_adapter,
                    Some(Adapter::JsonV1),
                    "{adapter} {suffix}"
                );
                assert_eq!(
                    Some(results),
                    AdapterJsonV1::parse(&input, Settings::default()),
                    "{adapter} {suffix}"
                );
            }
        }
    }

    /// Version 0 parses with the version 0 tree and records no leaf, so a v1
    /// payload is refused there and a v0 payload parses as it always has.
    #[test]
    fn bmf_v1_version_0_records_no_leaf() {
        let settings = version_settings(BmfVersion::V0);
        for adapter in [Adapter::Magic, Adapter::Json] {
            for suffix in V1_FIXTURES {
                let input = read(Path::new(&fixture_path(suffix)));
                assert_eq!(
                    adapter.convert(&input, settings),
                    None,
                    "{adapter} {suffix}"
                );
            }
            for suffix in V0_FIXTURES {
                let input = read(Path::new(&fixture_path(suffix)));
                let results = adapter
                    .convert(&input, settings)
                    .unwrap_or_else(|| panic!("expected {adapter} to parse {suffix}"));
                assert_eq!(results.resolved_adapter, None, "{adapter} {suffix}");
            }
        }
    }

    /// Every fixture through every adapter at version 0, and through `json_v0` at
    /// version 1, parses exactly as the version 0 tree parses it.
    #[test]
    fn bmf_v1_every_payload_parses_as_the_version_0_tree() {
        let fixtures = fixtures(Path::new("./tool_output"));
        assert!(fixtures.len() > 64, "found {} fixtures", fixtures.len());
        for path in &fixtures {
            let input = read(path);
            for bmf_version in [BmfVersion::V0, BmfVersion::V1] {
                let settings = version_settings(bmf_version);
                for adapter in ADAPTERS {
                    if bmf_version == BmfVersion::V1 && adapter != Adapter::JsonV0 {
                        continue;
                    }
                    assert_eq!(
                        adapter.convert(&input, settings),
                        convert_v0(adapter, &input, settings),
                        "{adapter} at version {bmf_version}: {}",
                        path.display()
                    );
                }
            }
        }
    }

    #[test]
    fn bmf_v1_rust_node_reads_with_magic() {
        assert_reads_with_magic(Adapter::Rust);
    }

    #[test]
    fn bmf_v1_cpp_node_reads_with_magic() {
        assert_reads_with_magic(Adapter::Cpp);
    }

    #[test]
    fn bmf_v1_go_node_reads_with_magic() {
        assert_reads_with_magic(Adapter::Go);
    }

    #[test]
    fn bmf_v1_java_node_reads_with_magic() {
        assert_reads_with_magic(Adapter::Java);
    }

    #[test]
    fn bmf_v1_c_sharp_node_reads_with_magic() {
        assert_reads_with_magic(Adapter::CSharp);
    }

    #[test]
    fn bmf_v1_js_node_reads_with_magic() {
        assert_reads_with_magic(Adapter::Js);
    }

    #[test]
    fn bmf_v1_python_node_reads_with_magic() {
        assert_reads_with_magic(Adapter::Python);
    }

    #[test]
    fn bmf_v1_ruby_node_reads_with_magic() {
        assert_reads_with_magic(Adapter::Ruby);
    }

    #[test]
    fn bmf_v1_shell_node_reads_with_magic() {
        assert_reads_with_magic(Adapter::Shell);
    }

    #[test]
    fn bmf_v1_dart_node_reads_with_magic() {
        assert_reads_with_magic(Adapter::Dart);
    }

    /// A language's node at version 1 reads every fixture exactly as `magic` does, one test per
    /// node so that each stays short.
    ///
    /// Kills: a language node left on the version 0 tree, or read with one harness.
    fn assert_reads_with_magic(adapter: Adapter) {
        let settings = version_settings(BmfVersion::V1);
        let fixtures = fixtures(Path::new("./tool_output"));
        assert!(fixtures.len() > 64, "found {} fixtures", fixtures.len());
        for path in &fixtures {
            let input = read(path);
            assert_eq!(
                adapter.convert(&input, settings),
                Adapter::Magic.convert(&input, settings),
                "{adapter}: {}",
                path.display()
            );
        }
    }

    fn read(path: &Path) -> String {
        std::fs::read_to_string(path)
            .unwrap_or_else(|e| panic!("Failed to read {}: {e}", path.display()))
    }

    fn fixtures(dir: &Path) -> Vec<PathBuf> {
        let mut fixtures = Vec::new();
        for entry in std::fs::read_dir(dir).expect("Failed to read the fixtures") {
            let path = entry.expect("Failed to read a fixture").path();
            if path.is_dir() {
                fixtures.extend(self::fixtures(&path));
            } else {
                fixtures.push(path);
            }
        }
        fixtures
    }
}

#[cfg(test)]
pub(crate) mod test_util {
    use std::collections::BTreeMap;

    use bencher_json::{
        BenchmarkName, BenchmarkNameId, BmfVersion, MeasureNameId, ParameterSet, ResourceName,
        project::report::{Adapter, JsonAverage},
    };
    use pretty_assertions::assert_eq;

    use crate::{Adaptable as _, Settings, results::adapter_results::AdapterResults};

    /// A measure and every metric expected under it.
    pub(crate) type Expected = (&'static str, Vec<(&'static str, f64)>);

    /// The fixture at `./tool_output/<suffix>` through `adapter` at version 1.
    pub(crate) fn convert_v1(adapter: Adapter, suffix: &str) -> AdapterResults {
        let path = format!("./tool_output/{suffix}");
        let input =
            std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("Failed to read {path}: {e}"));
        adapter
            .convert(&input, Settings::new(None, BmfVersion::V1))
            .unwrap_or_else(|| panic!("expected {adapter} to parse {path}"))
    }

    /// [`convert_v1`] of the fixture after `edit`.
    pub(crate) fn convert_edited_v1<F: FnOnce(&mut serde_json::Value)>(
        adapter: Adapter,
        suffix: &str,
        edit: F,
    ) -> AdapterResults {
        let path = format!("./tool_output/{suffix}");
        let input =
            std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("Failed to read {path}: {e}"));
        let mut json = serde_json::from_str::<serde_json::Value>(&input)
            .unwrap_or_else(|e| panic!("Failed to parse {path}: {e}"));
        edit(&mut json);
        adapter
            .convert(&json.to_string(), Settings::new(None, BmfVersion::V1))
            .unwrap_or_else(|| panic!("expected {adapter} to parse the edited {path}"))
    }

    /// The fixture through `adapter` at version 1 parses the same with either average
    /// in its settings as with none.
    pub(crate) fn assert_ignores_average(adapter: Adapter, suffix: &str) {
        let results = convert_v1(adapter, suffix);
        let input = std::fs::read_to_string(format!("./tool_output/{suffix}"))
            .expect("Failed to read a fixture");
        for average in [JsonAverage::Mean, JsonAverage::Median] {
            assert_eq!(
                adapter.convert(&input, Settings::new(Some(average), BmfVersion::V1)),
                Some(results.clone()),
                "{adapter} {average:?} {suffix}"
            );
        }
    }

    /// The results give exactly these measures a unit, each the unit expected.
    pub(crate) fn assert_units(results: &AdapterResults, expected: &[(&str, &str)]) {
        let expected = expected
            .iter()
            .map(|(measure, unit)| {
                (
                    measure
                        .parse::<MeasureNameId>()
                        .expect("Failed to parse measure"),
                    unit.parse::<ResourceName>().expect("Failed to parse unit"),
                )
            })
            .collect();
        assert_eq!(results.units, expected);
    }

    /// How many variants the results hold across every benchmark.
    pub(crate) fn variants(results: &AdapterResults) -> usize {
        results.inner.values().map(BTreeMap::len).sum()
    }

    /// The variant's metric is the expected value to within floating point rounding.
    pub(crate) fn assert_value(
        results: &AdapterResults,
        (benchmark, parameters): (&str, &str),
        (measure, metric): (&str, &str),
        expected: f64,
    ) {
        let actual = value(results, benchmark, parameters, measure, metric)
            .unwrap_or_else(|| panic!("no {measure} {metric} of {benchmark} {parameters}"));
        assert!(
            (actual - expected).abs() <= expected.abs() * 1e-9,
            "{benchmark} {parameters} {measure} {metric}: {actual} != {expected}"
        );
    }

    /// The value of one metric of a variant, if the results hold it.
    pub(crate) fn value(
        results: &AdapterResults,
        benchmark: &str,
        parameters: &str,
        measure: &str,
        metric: &str,
    ) -> Option<f64> {
        let benchmark: BenchmarkName = benchmark.parse().expect("Failed to parse benchmark");
        let parameters: ParameterSet = parameters.parse().expect("Failed to parse parameters");
        let measure: MeasureNameId = measure.parse().expect("Failed to parse measure");
        let metric = metric.parse().expect("Failed to parse metric");
        results
            .inner
            .get(&BenchmarkNameId::new_name(benchmark))?
            .get(&parameters)?
            .inner
            .get(&measure)?
            .inner
            .get(&metric)
            .map(|value| value.into_inner())
    }

    /// A statistic with its interval, all three in one measure.
    pub(crate) fn typical(
        measure: &'static str,
        lower: f64,
        estimate: f64,
        upper: f64,
    ) -> Expected {
        (
            measure,
            vec![
                ("typical", estimate),
                ("typical_ci_lower", lower),
                ("typical_ci_upper", upper),
            ],
        )
    }

    /// The variant holds exactly the expected measures, each exactly the expected
    /// metric names, each value equal to within floating point rounding.
    pub(crate) fn assert_variant(
        results: &AdapterResults,
        benchmark: &str,
        parameters: &str,
        expected: &[Expected],
    ) {
        let benchmark_name: BenchmarkName = benchmark.parse().expect("Failed to parse benchmark");
        let parameters: ParameterSet = parameters.parse().expect("Failed to parse parameters");
        let metrics = results
            .inner
            .get(&BenchmarkNameId::new_name(benchmark_name))
            .unwrap_or_else(|| panic!("no benchmark {benchmark}"))
            .get(&parameters)
            .unwrap_or_else(|| panic!("no variant {parameters} of {benchmark}"));
        let actual = metrics
            .inner
            .iter()
            .map(|(measure, metric)| {
                (
                    measure.to_string(),
                    metric
                        .inner
                        .iter()
                        .map(|(name, value)| (name.to_string(), value.into_inner()))
                        .collect::<BTreeMap<_, _>>(),
                )
            })
            .collect::<BTreeMap<_, _>>();
        let expected = expected
            .iter()
            .map(|(measure, metrics)| {
                (
                    (*measure).to_owned(),
                    metrics
                        .iter()
                        .map(|(name, value)| ((*name).to_owned(), *value))
                        .collect::<BTreeMap<_, _>>(),
                )
            })
            .collect::<BTreeMap<_, _>>();
        assert_eq!(names(&actual), names(&expected), "{benchmark} {parameters}");
        for (measure, metrics) in &expected {
            for (name, value) in metrics {
                let actual = actual[measure][name];
                assert!(
                    (actual - value).abs() <= value.abs() * 1e-9,
                    "{benchmark} {parameters} {measure} {name}: {actual} != {value}"
                );
            }
        }
    }

    fn names(metrics: &BTreeMap<String, BTreeMap<String, f64>>) -> Vec<(String, Vec<String>)> {
        metrics
            .iter()
            .map(|(measure, metrics)| (measure.clone(), metrics.keys().cloned().collect()))
            .collect()
    }
}
