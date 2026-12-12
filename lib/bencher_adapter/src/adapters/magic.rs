use crate::{
    Adaptable, AdapterCSharp, AdapterCpp, AdapterDart, AdapterGo, AdapterJava, AdapterJs,
    AdapterJson, AdapterPython, AdapterRuby, AdapterRust, AdapterShell, Settings,
    results::adapter_results::AdapterResults,
};

pub struct AdapterMagic;

impl Adaptable for AdapterMagic {
    fn parse(input: &str, settings: Settings) -> Option<AdapterResults> {
        AdapterJson::parse(input, settings)
            .or_else(|| AdapterCSharp::parse(input, settings))
            .or_else(|| AdapterCpp::parse(input, settings))
            .or_else(|| AdapterDart::parse(input, settings))
            .or_else(|| AdapterGo::parse(input, settings))
            .or_else(|| AdapterJava::parse(input, settings))
            .or_else(|| AdapterJs::parse(input, settings))
            .or_else(|| AdapterPython::parse(input, settings))
            .or_else(|| AdapterRuby::parse(input, settings))
            .or_else(|| AdapterRust::parse(input, settings))
            .or_else(|| AdapterShell::parse(input, settings))
    }
}

#[cfg(test)]
mod test_magic {
    use bencher_json::BmfVersion;
    use pretty_assertions::assert_eq;

    use super::AdapterMagic;
    use crate::adapters::{
        c_sharp::dot_net::test_c_sharp_dot_net,
        cpp::{catch2::test_cpp_catch2, google::test_cpp_google},
        dart::benchmark_harness::test_dart_benchmark_harness,
        go::bench::test_go_bench,
        java::jmh::test_java_jmh,
        js::{benchmark::test_js_benchmark, time::test_js_time, vitest::test_js_vitest},
        json::{test_json, v0::test_json_v0, v1::test_json_v1},
        python::{asv::test_python_asv, pytest::test_python_pytest},
        ruby::benchmark::test_ruby_benchmark,
        rust::{
            bench::test_rust_bench, criterion::test_rust_criterion,
            gungraun_json::test_rust_gungraun_json, gungraun_stdout::test_rust_gungraun_stdout,
            iai::test_rust_iai,
        },
        shell::hyperfine::{v1::test_shell_hyperfine_v1, v2::test_shell_hyperfine_v2},
        test_util::opt_convert_file_path,
    };
    use crate::{Adaptable as _, AdapterJson, Settings, results::adapter_results::AdapterResults};

    const V0: BmfVersion = BmfVersion::V0;
    const V1: BmfVersion = BmfVersion::V1;

    /// What `magic` reads from a fixture.
    enum Read {
        /// The results that its harness's own test validates.
        Validated(fn(&AdapterResults)),
        /// The results the `json` node reads.
        AsJson,
        /// Nothing.
        Refused,
    }

    /// Each fixture, the version `magic` reads it at, and what it reads.
    const FIXTURES: [(&str, BmfVersion, Read); 39] = [
        (
            "json/report_latency.json",
            V0,
            Read::Validated(test_json::validate_adapter_json_latency),
        ),
        (
            "json/report_dhat.json",
            V0,
            Read::Validated(test_json::validate_adapter_json_dhat),
        ),
        (
            "json/report_bmf_mixed.json",
            V0,
            Read::Validated(test_json_v0::validate_adapter_json_bmf_mixed),
        ),
        ("json/report_mixed_versions.json", V0, Read::Refused),
        ("json/report_v1_canonical.json", V0, Read::Refused),
        (
            "json/report_v1_latency.json",
            V1,
            Read::Validated(test_json_v1::validate_adapter_json_v1_latency),
        ),
        (
            "json/report_v1_parameters.json",
            V1,
            Read::Validated(test_json_v1::validate_adapter_json_v1_parameters),
        ),
        (
            "json/report_v1_named.json",
            V1,
            Read::Validated(test_json_v1::validate_adapter_json_v1_named),
        ),
        (
            "json/report_v1_canonical.json",
            V1,
            Read::Validated(test_json_v1::validate_adapter_json_v1_canonical),
        ),
        ("json/report_v1_latency.json", V1, Read::AsJson),
        ("json/report_v1_parameters.json", V1, Read::AsJson),
        ("json/report_v1_named.json", V1, Read::AsJson),
        ("json/report_v1_canonical.json", V1, Read::AsJson),
        ("json/report_v1_cap.json", V1, Read::AsJson),
        ("json/report_v1_cap_permuted.json", V1, Read::AsJson),
        ("json/report_v1_bad_parameters.json", V1, Read::AsJson),
        ("json/report_latency.json", V1, Read::Refused),
        ("json/report_dhat.json", V1, Read::Refused),
        ("json/report_bmf_mixed.json", V1, Read::Refused),
        (
            "c_sharp/dot_net/two.json",
            V0,
            Read::Validated(test_c_sharp_dot_net::validate_adapter_c_sharp_dot_net),
        ),
        (
            "cpp/google/two.txt",
            V0,
            Read::Validated(test_cpp_google::validate_adapter_cpp_google),
        ),
        (
            "cpp/catch2/four.txt",
            V0,
            Read::Validated(test_cpp_catch2::validate_adapter_cpp_catch2),
        ),
        (
            "dart/benchmark_harness/two.txt",
            V0,
            Read::Validated(test_dart_benchmark_harness::validate_adapter_dart_benchmark_harness),
        ),
        (
            "go/bench/five.txt",
            V0,
            Read::Validated(test_go_bench::validate_adapter_go_bench),
        ),
        (
            "java/jmh/six.json",
            V0,
            Read::Validated(test_java_jmh::validate_adapter_java_jmh),
        ),
        (
            "js/benchmark/four.txt",
            V0,
            Read::Validated(test_js_benchmark::validate_adapter_js_benchmark),
        ),
        (
            "js/time/four.txt",
            V0,
            Read::Validated(test_js_time::validate_adapter_js_time),
        ),
        (
            "js/vitest/four.json",
            V0,
            Read::Validated(test_js_vitest::validate_adapter_js_vitest),
        ),
        (
            "python/asv/six.txt",
            V0,
            Read::Validated(test_python_asv::validate_adapter_python_asv),
        ),
        (
            "python/pytest/four.json",
            V0,
            Read::Validated(test_python_pytest::validate_adapter_python_pytest),
        ),
        (
            "ruby/benchmark/five.txt",
            V0,
            Read::Validated(test_ruby_benchmark::validate_adapter_ruby_benchmark),
        ),
        (
            "rust/bench/many.txt",
            V0,
            Read::Validated(test_rust_bench::validate_adapter_rust_bench),
        ),
        (
            "rust/criterion/many.txt",
            V0,
            Read::Validated(test_rust_criterion::validate_adapter_rust_criterion),
        ),
        (
            "rust/iai/two.txt",
            V0,
            Read::Validated(test_rust_iai::validate_adapter_rust_iai),
        ),
        (
            "rust/gungraun/without-optional-metrics.txt",
            V0,
            Read::Validated(validate_rust_gungraun_stdout),
        ),
        (
            "rust/gungraun/json_pretty_one_callgrind.txt",
            V0,
            Read::Validated(test_rust_gungraun_json::validate_adapter_rust_gungraun_json),
        ),
        (
            "rust/gungraun/json_one_callgrind_diff.txt",
            V0,
            Read::Validated(test_rust_gungraun_json::validate_adapter_rust_gungraun_json),
        ),
        (
            "shell/hyperfine/two.json",
            V0,
            Read::Validated(test_shell_hyperfine_v1::validate_adapter_shell_hyperfine_v1),
        ),
        (
            "shell/hyperfine/v2_two.json",
            V0,
            Read::Validated(test_shell_hyperfine_v2::validate_adapter_shell_hyperfine_v2),
        ),
    ];

    fn validate_rust_gungraun_stdout(results: &AdapterResults) {
        test_rust_gungraun_stdout::validate_adapter_rust_gungraun_stdout(
            results,
            &test_rust_gungraun_stdout::OptionalMetrics::default(),
        );
    }

    /// Each harness's fixture through `magic` at version 0, and each BMF fixture at its own version
    /// and the other: a harness's output is read as its harness reads it at version 0, a BMF
    /// payload only through the `json` node at its own version, and a payload of the other
    /// version, or one that mixes both, is refused. At version 1 the empty payload is version 1.
    ///
    /// Kills: a `magic` that skips a harness or the `json` node, reads a harness's output with
    /// another, records another version, or claims a payload the `json` node refuses.
    #[test]
    fn adapter_magic_reads_each_harness() {
        for (fixture, bmf_version, read) in FIXTURES {
            let file_path = format!("./tool_output/{fixture}");
            let settings = Settings::new(None, bmf_version);
            let results = opt_convert_file_path::<AdapterMagic>(&file_path, settings);
            match read {
                Read::Validated(validate) => {
                    let results = results.unwrap_or_else(|| {
                        panic!("expected magic to read {fixture} at version {bmf_version}")
                    });
                    assert_eq!(results.version, bmf_version, "{fixture}");
                    validate(&results);
                },
                Read::AsJson => assert_eq!(
                    results,
                    opt_convert_file_path::<AdapterJson>(&file_path, settings),
                    "{fixture}"
                ),
                Read::Refused => assert_eq!(results, None, "{fixture} at version {bmf_version}"),
            }
        }

        let results = AdapterMagic::parse("{}", Settings::new(None, V1)).unwrap();
        assert!(results.is_empty());
        assert_eq!(results.version, V1);
    }
}
