use crate::{
    Adaptable, Settings,
    adapters::{
        bmf_v1::{
            c_sharp::dot_net::AdapterCSharpDotNetV1,
            cpp::{
                catch2::AdapterCppCatch2V1, google::AdapterCppGoogleV1,
                nanobench::AdapterCppNanobench,
            },
            dart::benchmark_harness::AdapterDartBenchmarkHarnessV1,
            go::bench::AdapterGoBenchV1,
            grpc::ghz::AdapterGrpcGhz,
            haskell::criterion::AdapterHaskellCriterion,
            http::{
                artillery::AdapterHttpArtillery, autocannon::AdapterHttpAutocannon,
                bombardier::AdapterHttpBombardier, fortio::AdapterHttpFortio,
                gatling::AdapterHttpGatling, hey::AdapterHttpHey, jmeter::AdapterHttpJmeter,
                k6::AdapterHttpK6, locust::AdapterHttpLocust, oha::AdapterHttpOha,
                vegeta::AdapterHttpVegeta, wrk::AdapterHttpWrk,
            },
            java::jmh::AdapterJavaJmhV1,
            js::{
                benchmark::AdapterJsBenchmarkV1, deno::AdapterJsDeno, mitata::AdapterJsMitata,
                reassure::AdapterJsReassure, time::AdapterJsTimeV1, tinybench::AdapterJsTinybench,
                vitest::AdapterJsVitestV1,
            },
            kotlin::kotlinx::AdapterKotlinKotlinx,
            network::iperf3::AdapterNetworkIperf3,
            php::phpbench::AdapterPhpPhpbench,
            python::{
                asv::AdapterPythonAsvV1, pyperf::AdapterPythonPyperf, pytest::AdapterPythonPytestV1,
            },
            ruby::{benchmark::AdapterRubyBenchmarkV1, benchmark_ips::AdapterRubyBenchmarkIps},
            rust::{
                bench::AdapterRustBenchV1, criterion::AdapterRustCriterionV1,
                divan::AdapterRustDivan, gungraun::AdapterRustGungraunV1, iai::AdapterRustIaiV1,
            },
            shell::{hyperfine::AdapterShellHyperfineV1, time::AdapterShellTime},
            storage::fio::AdapterStorageFio,
            swift::benchmark::AdapterSwiftBenchmark,
            web::lighthouse::AdapterWebLighthouse,
        },
        json::v1::AdapterJsonV1,
    },
    results::adapter_results::AdapterResults,
};

/// The version 1 `magic`: BMF, then each harness in the version 0 `magic`'s order, each through
/// its structured format before its text, and Divan before criterion, since criterion's text leaf
/// also claims a run that prints both and drops Divan's tree, then each HTTP load tool, then ghz,
/// then each other harness of a domain, then each harness added after them. wrk comes before
/// `console.time`, whose leaf also reads wrk2's thread calibration lines as timers.
pub struct AdapterMagicV1;

impl Adaptable for AdapterMagicV1 {
    fn parse(input: &str, settings: Settings) -> Option<AdapterResults> {
        AdapterJsonV1::parse(input, settings)
            .or_else(|| AdapterCSharpDotNetV1::parse(input, settings))
            .or_else(|| AdapterCppCatch2V1::parse(input, settings))
            .or_else(|| AdapterCppGoogleV1::parse(input, settings))
            .or_else(|| AdapterDartBenchmarkHarnessV1::parse(input, settings))
            .or_else(|| AdapterGoBenchV1::parse(input, settings))
            .or_else(|| AdapterJavaJmhV1::parse(input, settings))
            .or_else(|| AdapterJsBenchmarkV1::parse(input, settings))
            .or_else(|| AdapterHttpWrk::parse(input, settings))
            .or_else(|| AdapterJsTimeV1::parse(input, settings))
            .or_else(|| AdapterJsVitestV1::parse(input, settings))
            .or_else(|| AdapterJsDeno::parse(input, settings))
            .or_else(|| AdapterJsMitata::parse(input, settings))
            .or_else(|| AdapterJsTinybench::parse(input, settings))
            .or_else(|| AdapterPythonAsvV1::parse(input, settings))
            .or_else(|| AdapterPythonPytestV1::parse(input, settings))
            .or_else(|| AdapterRubyBenchmarkV1::parse(input, settings))
            .or_else(|| AdapterRubyBenchmarkIps::parse(input, settings))
            .or_else(|| AdapterRustBenchV1::parse(input, settings))
            .or_else(|| AdapterRustDivan::parse(input, settings))
            .or_else(|| AdapterRustCriterionV1::parse(input, settings))
            .or_else(|| AdapterRustIaiV1::parse(input, settings))
            .or_else(|| AdapterRustGungraunV1::parse(input, settings))
            .or_else(|| AdapterShellHyperfineV1::parse(input, settings))
            .or_else(|| AdapterHttpK6::parse(input, settings))
            .or_else(|| AdapterHttpOha::parse(input, settings))
            .or_else(|| AdapterHttpVegeta::parse(input, settings))
            .or_else(|| AdapterHttpAutocannon::parse(input, settings))
            .or_else(|| AdapterHttpFortio::parse(input, settings))
            .or_else(|| AdapterHttpBombardier::parse(input, settings))
            .or_else(|| AdapterHttpLocust::parse(input, settings))
            .or_else(|| AdapterHttpJmeter::parse(input, settings))
            .or_else(|| AdapterHttpArtillery::parse(input, settings))
            .or_else(|| AdapterHttpGatling::parse(input, settings))
            .or_else(|| AdapterHttpHey::parse(input, settings))
            .or_else(|| AdapterGrpcGhz::parse(input, settings))
            .or_else(|| AdapterStorageFio::parse(input, settings))
            .or_else(|| AdapterNetworkIperf3::parse(input, settings))
            .or_else(|| AdapterCppNanobench::parse(input, settings))
            .or_else(|| AdapterPythonPyperf::parse(input, settings))
            .or_else(|| AdapterJsReassure::parse(input, settings))
            .or_else(|| AdapterSwiftBenchmark::parse(input, settings))
            .or_else(|| AdapterKotlinKotlinx::parse(input, settings))
            .or_else(|| AdapterPhpPhpbench::parse(input, settings))
            .or_else(|| AdapterHaskellCriterion::parse(input, settings))
            .or_else(|| AdapterWebLighthouse::parse(input, settings))
            .or_else(|| AdapterShellTime::parse(input, settings))
    }
}

#[cfg(test)]
mod test_magic_v1 {
    use std::{
        collections::HashSet,
        ffi::OsStr,
        num::NonZero,
        path::{Path, PathBuf},
        sync::{Mutex, OnceLock},
    };

    use bencher_json::{BmfVersion, project::report::Adapter};
    use hegel::{TestCase, generators as gs};
    use pretty_assertions::assert_eq;
    use serde::de::IgnoredAny;

    use crate::{
        Adaptable as _, Settings,
        adapters::bmf_v1::{
            generated,
            php::phpbench::test_php_phpbench::nested_lists,
            test_util::{DEEP, on_small_stack},
        },
        harness::tests::every_adapter,
        results::adapter_results::AdapterResults,
    };

    const FIXTURES: &str = "./tool_output";

    const LEAVES: [Adapter; 64] = [
        Adapter::JsonV1,
        Adapter::CSharpDotNet,
        Adapter::CppCatch2Xml,
        Adapter::CppCatch2Text,
        Adapter::CppGoogle,
        Adapter::DartBenchmarkHarness,
        Adapter::GoBenchJson,
        Adapter::GoBenchText,
        Adapter::JavaJmh,
        Adapter::JsBenchmark,
        Adapter::JsTime,
        Adapter::JsVitestV5,
        Adapter::JsVitestV1,
        Adapter::JsDeno,
        Adapter::JsMitata,
        Adapter::JsTinybench,
        Adapter::PythonAsvJson,
        Adapter::PythonAsvText,
        Adapter::PythonPytest,
        Adapter::RubyBenchmark,
        Adapter::RubyBenchmarkIps,
        Adapter::RustBenchJson,
        Adapter::RustBenchText,
        Adapter::RustDivan,
        Adapter::RustCriterionJson,
        Adapter::RustCriterionText,
        Adapter::RustIai,
        Adapter::RustGungraunJson,
        Adapter::RustGungraunStdout,
        Adapter::ShellHyperfineV2,
        Adapter::ShellHyperfineV1,
        Adapter::HttpK6Json,
        Adapter::HttpK6JsonSummary,
        Adapter::HttpWrk,
        Adapter::HttpOhaJson,
        Adapter::HttpOhaText,
        Adapter::HttpVegetaJson,
        Adapter::HttpVegetaText,
        Adapter::HttpAutocannon,
        Adapter::HttpFortio,
        Adapter::HttpBombardier,
        Adapter::HttpLocustCsv,
        Adapter::HttpLocustJson,
        Adapter::HttpJmeter,
        Adapter::HttpArtillery,
        Adapter::HttpGatling,
        Adapter::HttpHey,
        Adapter::GrpcGhzJson,
        Adapter::GrpcGhzText,
        Adapter::StorageFioJson,
        Adapter::StorageFioText,
        Adapter::NetworkIperf3,
        Adapter::CppNanobenchJson,
        Adapter::CppNanobenchText,
        Adapter::PythonPyperf,
        Adapter::JsReassure,
        Adapter::SwiftBenchmarkInflux,
        Adapter::SwiftBenchmarkText,
        Adapter::KotlinKotlinx,
        Adapter::PhpPhpbench,
        Adapter::HaskellCriterion,
        Adapter::WebLighthouse,
        Adapter::ShellTimeGnu,
        Adapter::ShellTimePosix,
    ];

    /// The fixtures the directory and name rules do not decide, each with the leaf that owns it,
    /// or `None` when no leaf may claim it.
    const EXCEPTIONS: [(&str, Option<Adapter>); 155] = [
        // criterion's `--output-format bencher` prints libtest's bench lines.
        (
            "rust/criterion/bencher_format.txt",
            Some(Adapter::RustBenchText),
        ),
        // asv's benchmark list holds no results.
        ("python/asv/benchmarks.json", None),
        // Deno ran no bench, as when a module fails to load.
        ("js/deno/broken.json", None),
        // A program's own print before Deno's report.
        ("js/deno/text_before.json", None),
        // BMF version 0.
        ("json/report_bmf_mixed.json", None),
        ("json/report_dhat.json", None),
        ("json/report_latency.json", None),
        // Neither BMF version: it mixes the two.
        ("json/report_mixed_versions.json", None),
        // benchmark-ips ran no benchmark.
        ("ruby/benchmark_ips/empty.json", None),
        // libtest ran no benchmark.
        ("rust/bench/zero.txt", None),
        // libtest ran no benchmark, and gungraun's summary is of a schema no leaf reads.
        ("rust/gungraun/json_not_v6.txt", None),
        // k6's text summary, which k6 does not support parsing.
        ("http/k6/text_scenarios.txt", None),
        // autocannon's text, whose first line is wrk's.
        ("http/autocannon/mixed_text_9_0_0.txt", None),
        ("http/autocannon/slow_latency_codes.txt", None),
        // Vegeta's histogram report, which holds only bucket counts.
        ("http/vegeta/mixed_hist.txt", None),
        // Vegeta's `-every` reports, to a file and to a terminal.
        ("http/vegeta/every_output.json", None),
        ("http/vegeta/every_output.txt", None),
        ("http/vegeta/every.json", None),
        ("http/vegeta/every.txt", None),
        // Vegeta before 12.8.0, with no `min` or `90` latency and its rows padded otherwise.
        ("http/vegeta/v12_7_0.json", None),
        ("http/vegeta/v12_7_0.txt", None),
        // autocannon's text tables, on stderr, which `bencher run` does not read.
        ("http/autocannon/autocannon_mixed.txt", None),
        // 2 autocannon runs, one after the other.
        ("http/autocannon/concat.json", None),
        // Two Fortio results.
        ("http/fortio/concat.json", None),
        // Fortio's text and logs, on stderr beside its JSON.
        ("http/fortio/fast.stderr.txt", None),
        // bombardier's text, which names no URL.
        ("http/bombardier/bombardier_mixed.txt", None),
        ("http/bombardier/fast_default.txt", None),
        // 2 bombardier runs, one after the other.
        ("http/bombardier/concat.json", None),
        // bombardier's intro, and its progress bar, before its JSON.
        ("http/bombardier/count_intro.json", None),
        ("http/bombardier/default_print_json.stdout", None),
        // hey's CSV, one row per request, which no leaf reads.
        ("http/hey/hey_csv_head.txt", None),
        // Locust's other CSV files and its log, which no leaf reads.
        ("http/locust/basic_stats_history.csv", None),
        ("http/locust/multi_exceptions.csv", None),
        ("http/locust/multi_failures.csv", None),
        ("http/locust/multi_text.txt", None),
        // Locust 1.0's own CSV writer, whose integer times are not Locust's statistics.
        ("http/locust/v1_0_3_multi_stats.csv", None),
        // A Locust run in which no request finished prints an empty document.
        ("http/locust/hang.json", None),
        // Artillery's console text, which no leaf reads.
        ("http/artillery/mixed.txt", None),
        // Artillery 1.x's report, of a shape the leaf does not read.
        ("http/artillery/basic_1_7_9.json", None),
        // Gatling's console before 3.13.4, which prints no Total, OK, and KO table.
        ("http/gatling/maven_names_3.13.3.txt", None),
        // Gatling 3.13.4's JSON statistics, which current Gatling no longer writes.
        ("http/gatling/global_stats_3.13.4.json", None),
        ("http/gatling/stats_3.13.4.json", None),
        // Two Gatling simulations in one input, whose blocks name the same benchmarks.
        ("http/gatling/gradle_multi.txt", None),
        ("http/gatling/maven_multi.txt", None),
        ("http/gatling/maven_multi_no_reports_count.txt", None),
        ("http/gatling/maven_multi_no_reports_time.txt", None),
        ("http/gatling/sbt2_multi.txt", None),
        ("http/gatling/sbt_multi.txt", None),
        // Other load frameworks' console text.
        ("http/jmeter/mixed_timeout.stdout.txt", None),
        // ghz's other outputs: InfluxDB line protocol, Prometheus text, and CSV.
        ("grpc/ghz/ok_csv_head.txt", None),
        ("grpc/ghz/ok_influx_summary.txt", None),
        ("grpc/ghz/ok_prometheus.txt", None),
        // iperf3's text and `--json-stream` lines, which no leaf reads.
        ("network/iperf3/tcp_text.txt", None),
        ("network/iperf3/udp_text.txt", None),
        ("network/iperf3/tcp_json_stream.txt", None),
        // iperf3 failed, or stopped before the end of its test.
        ("network/iperf3/refused.json", None),
        ("network/iperf3/server_killed_3.16.json", None),
        ("network/iperf3/tcp_sigint.json", None),
        // The server's report of a run, which holds no sender rate of its own.
        ("network/iperf3/server_title_3.22.json", None),
        // fio ran no job that did any I/O.
        ("storage/fio/error.json", None),
        // fio's terse output, which no leaf reads.
        ("storage/fio/randrw_terse.txt", None),
        // Several nanobench renders, one after another, which make no one JSON document.
        ("cpp/nanobench/json_4_6_0_concatenated.txt", None),
        // nanobench's CSV template, and Bitcoin Core's own CSV, which no leaf reads.
        ("cpp/nanobench/csv.csv", None),
        ("cpp/nanobench/bitcoin.csv", None),
        // Bitcoin Core's sanity check, which prints no table.
        ("cpp/nanobench/bitcoin_sanity_stdout.txt", None),
        // Other harnesses' tables, which no leaf reads.
        ("js/reassure/output.md", None),
        ("python/pyperf/compare_table.txt", None),
        ("swift/benchmark/markdown.md", None),
        ("swift/benchmark/markdown_alpha.md", None),
        // nanobench's pyperf template writes pyperf's own format.
        (
            "cpp/nanobench/pyperf_template.json",
            Some(Adapter::PythonPyperf),
        ),
        // Reassure's comparison of two runs, and what its command prints.
        ("js/reassure/comparison.json", None),
        ("js/reassure/comparison.md", None),
        ("js/reassure/reassure_fail_stdout.txt", None),
        ("js/reassure/stdout_current.txt", None),
        // Swift package-benchmark ran no benchmark, or every one failed.
        ("swift/benchmark/influx_only_failing.csv", None),
        // Influx from Swift package-benchmark before 1.29.3, which writes no percentile.
        ("swift/benchmark/influx_1_29_2.csv", None),
        // Swift package-benchmark's stdout when it writes its export to a file.
        ("swift/benchmark/influx_file_run_stdout.txt", None),
        ("swift/benchmark/influx_only_failing_stdout.txt", None),
        // Swift package-benchmark's tables grouped by metric, and its markdown and JSON exports,
        // which no leaf reads.
        ("swift/benchmark/text_grouping_metric.txt", None),
        ("swift/benchmark/json_bigger_is_better.json", None),
        ("swift/benchmark/json_smaller_is_better.json", None),
        // Other microbenchmark harnesses' text, tables, and CSV.
        ("js/reassure/counts_stdout.txt", None),
        ("js/reassure/headerless_stdout.txt", None),
        ("js/reassure/long_only_stdout.txt", None),
        ("js/reassure/long_stdout.txt", None),
        ("js/reassure/names_stdout.txt", None),
        ("js/reassure/v0_9_0_stdout.txt", None),
        ("php/phpbench/kde_tie.txt", None),
        ("python/pyperf/compare.txt", None),
        ("python/pyperf/pyperf_fail_stdout.txt", None),
        ("python/pyperf/show_suite.txt", None),
        ("python/pyperf/stats_suite.txt", None),
        ("python/pyperf/stdout_command.txt", None),
        ("python/pyperf/stdout_fast.txt", None),
        // kotlinx-benchmark's CSV and text formats have no leaf.
        ("kotlin/kotlinx/csv_linuxX64.csv", None),
        ("kotlin/kotlinx/text_js.txt", None),
        ("kotlin/kotlinx/text_linuxX64.txt", None),
        // Swift package-benchmark's JMH export, which `java_jmh` refuses.
        ("swift/benchmark/jmh_insert.json", None),
        // PHPBench's JSON renderer, its JSON progress lines, and what its command prints.
        ("php/phpbench/aggregate.json", None),
        ("php/phpbench/baseline_stdout.txt", None),
        ("php/phpbench/fail_stdout.txt", None),
        ("php/phpbench/progress_json.txt", None),
        // PHPBench 0.x, which the leaf refuses.
        ("php/phpbench/v0_17_1.xml", None),
        // Haskell criterion's text, CSV, and JUnit XML, which no leaf reads.
        ("haskell/criterion/criterion.csv", None),
        ("haskell/criterion/criterion_default_stdout.txt", None),
        ("haskell/criterion/criterion_junit.xml", None),
        ("haskell/criterion/criterion_regress_stdout.txt", None),
        ("haskell/criterion/criterion_rts_stdout.txt", None),
        ("haskell/criterion/criterion_stdout.txt", None),
        // Lighthouse could not load the page, which gives the adapter's 400 with its error code.
        ("web/lighthouse/not_found.json", None),
        // A user flow, and the timespan and snapshot results of its steps.
        ("web/lighthouse/flow.json", None),
        ("web/lighthouse/timespan.json", None),
        ("web/lighthouse/snapshot.json", None),
        // Lighthouse CI's manifest, and Lighthouse's CSV, which holds no numeric values.
        ("web/lighthouse/lhci_manifest.json", None),
        ("web/lighthouse/report.csv", None),
        // GNU's default 2 lines, which no leaf reads.
        ("shell/time/gnu_default.txt", None),
        ("shell/time/gnu_default_mem.txt", None),
        ("shell/time/gnu_fail.txt", None),
        ("shell/time/gnu_long.txt", None),
        ("shell/time/gnu_q_fail.txt", None),
        ("shell/time/gnu_signal.txt", None),
        ("shell/time/sh_c_redirect_inner.txt", None),
        ("shell/time/sh_c_time.txt", None),
        // zsh's default line, which no leaf reads.
        ("shell/time/mac_zsh_default.txt", None),
        ("shell/time/zsh_cpu.txt", None),
        ("shell/time/zsh_default.txt", None),
        ("shell/time/zsh_fail.txt", None),
        ("shell/time/zsh_long.txt", None),
        ("shell/time/zsh_nullcmd.txt", None),
        ("shell/time/zsh_p.txt", None),
        ("shell/time/zsh_pipeline.txt", None),
        ("shell/time/zsh_redirect_group.txt", None),
        ("shell/time/zsh_signal.txt", None),
        ("shell/time/zsh_subshell.txt", None),
        ("shell/time/zsh_three.txt", None),
        // BSD's and macOS's default, `-h`, and `-l`, which no leaf reads.
        ("shell/time/mac_default.txt", None),
        ("shell/time/mac_fail.txt", None),
        ("shell/time/mac_h.txt", None),
        ("shell/time/mac_l.txt", None),
        ("shell/time/mac_locale_de.txt", None),
        ("shell/time/mac_signal.txt", None),
        // A format of the user's own, which no `time` leaf reads.
        ("shell/time/bash_timeformat_3R.txt", None),
        ("shell/time/bash_timeformat_all.txt", None),
        ("shell/time/gnu_env_TIME.txt", None),
        ("shell/time/gnu_f_e_M.txt", None),
        ("shell/time/mac_zsh_timefmt_mem.txt", None),
        ("shell/time/zsh_timefmt_mem.txt", None),
        ("shell/time/zsh_timefmt_multiline.txt", None),
        // `time`'s version, and dash's error with no `time` to run.
        ("shell/time/gnu17_version.txt", None),
        ("shell/time/gnu18_version.txt", None),
        ("shell/time/gnu_version.txt", None),
        ("shell/time/sh_c_no_gnu_time.txt", None),
        // A format of the user's own in `js_time`'s grammar, which reads it as a timer.
        (
            "shell/time/bash_timeformat_label.txt",
            Some(Adapter::JsTime),
        ),
        ("shell/time/gnu_f_label.txt", Some(Adapter::JsTime)),
        // BMF version 1 that GNU `time -f` writes itself.
        ("shell/time/gnu_f_bmf_v1.json", Some(Adapter::JsonV1)),
    ];

    /// The fixtures that a second leaf also claims, one `magic` tries after the owner, with that
    /// leaf.
    const LATER_CLAIMANTS: [(&str, Adapter); 3] = [
        // A nightly `cargo bench` of a libtest `#[bench]` and Divan prints both, and libtest's
        // text leaf reads its line where Divan's leaf counts it.
        ("rust/bench/divan_mixed.txt", Adapter::RustDivan),
        // A `cargo bench` of criterion and Divan prints both, and Divan's leaf counts criterion's
        // line where criterion's text leaf drops Divan's tree.
        (
            "rust/divan/mixed_crit_divan.txt",
            Adapter::RustCriterionText,
        ),
        // A wrk2 run of 10 s or more prints thread calibration lines, which `console.time`'s leaf
        // reads as timers.
        ("http/wrk/wrk2_long_latency_u.txt", Adapter::JsTime),
    ];

    /// Every fixture is claimed by its own leaf alone, but for the later claimants listed, and
    /// `magic` reads it exactly as that leaf.
    ///
    /// Kills: a leaf that claims another harness's output or refuses its own, a leaf that records
    /// another leaf or another version, and a `magic` that skips a harness, reads with another
    /// leaf, claims what every leaf refuses, or tries a later claimant first, such as Divan before
    /// libtest or criterion before Divan.
    #[test]
    fn magic_v1_every_fixture_is_claimed_by_its_owner_alone() {
        let mut fixtures = fixtures(Path::new(FIXTURES));
        fixtures.sort();
        for exception in EXCEPTIONS
            .iter()
            .map(|(exception, _)| exception)
            .chain(LATER_CLAIMANTS.iter().map(|(fixture, _)| fixture))
        {
            assert!(
                fixtures.iter().any(|(fixture, _)| fixture == exception),
                "no fixture {exception}"
            );
        }
        // The fixtures are independent, so they are checked on every core, and each one that
        // fails is named in one assertion.
        let workers = std::thread::available_parallelism().map_or(1, NonZero::get);
        let failed = Mutex::new(Vec::new());
        std::thread::scope(|scope| {
            for chunk in fixtures.chunks(fixtures.len().div_ceil(workers)) {
                let failed = &failed;
                scope.spawn(move || {
                    for (fixture, path) in chunk {
                        let check = std::panic::catch_unwind(|| {
                            assert_claimed_by_its_owner_alone(fixture, path);
                        });
                        if check.is_err() {
                            failed
                                .lock()
                                .expect("Failed to lock the failures")
                                .push(fixture.as_str());
                        }
                    }
                });
            }
        });
        let mut failed = failed.into_inner().expect("Failed to read the failures");
        failed.sort_unstable();
        assert!(failed.is_empty(), "failed fixtures: {failed:?}");
    }

    /// The fixture is claimed by its own leaf alone, but for the later claimants listed, and
    /// `magic` reads it exactly as that leaf.
    fn assert_claimed_by_its_owner_alone(fixture: &str, path: &Path) {
        let settings = Settings::new(None, BmfVersion::V1);
        let input = std::fs::read_to_string(path)
            .unwrap_or_else(|e| panic!("Failed to read {fixture}: {e}"));
        let owner = owner(fixture);
        let reads: Vec<(Adapter, Option<AdapterResults>)> = LEAVES
            .into_iter()
            .map(|leaf| (leaf, leaf.convert(&input, settings)))
            .collect();
        let claimants: Vec<Adapter> = reads
            .iter()
            .filter(|(_, read)| read.is_some())
            .map(|(leaf, _)| *leaf)
            .collect();
        let expected: Vec<Adapter> = LEAVES
            .into_iter()
            .filter(|leaf| owner == Some(*leaf) || LATER_CLAIMANTS.contains(&(fixture, *leaf)))
            .collect();
        assert_eq!(claimants, expected, "{fixture}");
        let read = owner.and_then(|owner| {
            reads
                .into_iter()
                .find_map(|(leaf, read)| (leaf == owner).then_some(read))
                .unwrap_or_else(|| panic!("{owner} is no leaf"))
        });
        if let Some(results) = &read {
            assert_eq!(
                (results.resolved_adapter, results.version),
                (owner, BmfVersion::V1),
                "{fixture}"
            );
        }
        assert_eq!(
            Adapter::Magic.convert(&input, settings),
            read,
            "magic {fixture}"
        );
    }

    /// Kills a leaf that claims another harness's output or refuses its own, and a `magic` that
    /// reads it with another leaf: output drawn of each harness is claimed by its own leaf alone,
    /// which reads it as the harness wrote it, and `magic` reads it as that leaf.
    #[hegel::test]
    fn property_magic_v1_generated_output_is_claimed_by_its_leaf_alone(tc: TestCase) {
        let settings = Settings::new(None, BmfVersion::V1);
        for output in generated::outputs(&tc) {
            let claimants: Vec<Adapter> = LEAVES
                .into_iter()
                .filter(|leaf| leaf.convert(&output.text, settings).is_some())
                .collect();
            assert_eq!(claimants, [output.leaf], "{}", output.text);
            let read = output.leaf.convert(&output.text, settings);
            assert_eq!(Adapter::Magic.convert(&output.text, settings), read);
            output.assert_read(read);
        }
    }

    /// Kills a leaf that panics, and a `magic` that records a version other than the one it read
    /// at, on text no harness wrote, or on a fixture cut short, with a line deleted or written
    /// twice, or with text written into it.
    #[hegel::test]
    fn property_magic_reads_any_text(tc: TestCase) {
        let text = if tc.draw(gs::booleans()) {
            tc.draw(gs::text().max_size(256))
        } else {
            let fixtures = all_fixtures();
            let path = tc.draw(gs::sampled_from(fixtures));
            let fixture = std::fs::read_to_string(path).expect("Failed to read a fixture");
            edited(&tc, &fixture)
        };
        for bmf_version in [BmfVersion::V0, BmfVersion::V1] {
            let settings = Settings::new(None, bmf_version);
            if let Some(results) = Adapter::Magic.convert(&text, settings) {
                assert_eq!(results.version, bmf_version);
            }
        }
        for leaf in LEAVES {
            leaf.convert(&text, Settings::new(None, BmfVersion::V1));
        }
    }

    /// Kills a parser that makes a call for each level or for each line of its input, and one that
    /// builds a value as deep as its input, whose drop makes those calls: every adapter reads a
    /// deep input of each leaf's format on a small stack.
    #[test]
    fn deep_input_fits_a_small_stack() {
        let convert = |adapter: Adapter, input: &str| {
            adapter.convert(input, Settings::new(None, BmfVersion::V0));
            // `bmf_v1_language_nodes_read_with_magic` holds that version 1 has no other parser for
            // a language.
            if adapter == Adapter::Magic || adapter.normalize() != Adapter::Magic {
                adapter.convert(input, Settings::new(None, BmfVersion::V1));
            }
        };
        let adapters = every_adapter();
        std::thread::scope(|scope| {
            for leaf in LEAVES {
                let adapters = &adapters;
                scope.spawn(move || {
                    let inputs = deep_inputs(leaf);
                    on_small_stack(|| {
                        for input in &inputs {
                            convert(leaf, input);
                        }
                        if let Some(input) = inputs.last() {
                            for adapter in adapters {
                                convert(*adapter, input);
                            }
                        }
                    });
                });
            }
        });
    }

    /// A fixture of the leaf's, made deep wherever its format nests: with a deep value after each
    /// key in JSON, and with each element deep in itself in XML. Text nests by its lines, so its
    /// lines come over and over, and fewer times in the last input, which every adapter reads.
    fn deep_inputs(leaf: Adapter) -> Vec<String> {
        if leaf == Adapter::PhpPhpbench {
            return vec![nested_lists(DEEP)];
        }
        // A fixture of about 4 KiB has many places to nest, and is still cheap to nest at each.
        let fixture = fixtures(Path::new(FIXTURES))
            .into_iter()
            .filter(|(fixture, _)| owner(fixture) == Some(leaf))
            .map(|(_, path)| std::fs::read_to_string(path).expect("Failed to read a fixture"))
            .min_by_key(|fixture| fixture.len().abs_diff(1 << 12))
            .unwrap_or_else(|| panic!("no fixture for {leaf}"));
        let deep = match fixture.trim_start().chars().next() {
            Some('{' | '[') => values(&fixture)
                .into_iter()
                .map(|at| deep_value(&fixture, at))
                .collect(),
            Some('<') => fixture
                .match_indices('<')
                .filter_map(|(at, _)| deep_element(&fixture, at))
                .collect(),
            _ => Vec::new(),
        };
        if deep.is_empty() {
            [DEEP, DEEP.div_euclid(8)]
                .map(|lines| fixture.repeat(lines.div_ceil(fixture.lines().count())))
                .into()
        } else {
            deep
        }
    }

    /// Where the value of each key in the JSON starts. A fixture far over 4 KiB holds many entries
    /// of one shape, so there each key counts once at each depth under each top-level key.
    fn values(json: &str) -> Vec<usize> {
        let mut depth = 0i32;
        let mut section = None;
        let mut seen = HashSet::new();
        json.char_indices()
            .filter_map(|(at, c)| {
                match c {
                    '{' | '[' => depth += 1,
                    '}' | ']' => depth -= 1,
                    _ => {},
                }
                if c != ':' {
                    return None;
                }
                let key = json.split_at(at).0.trim_end().strip_suffix('"')?;
                let key = key.rsplit('"').next();
                if depth == 1 {
                    section = key;
                }
                (json.len() < 1 << 14 || seen.insert((section, depth, key)))
                    .then_some(at + c.len_utf8())
            })
            .collect()
    }

    /// The JSON with a deep value in place of the one at `at`.
    fn deep_value(json: &str, at: usize) -> String {
        let (before, value) = json.split_at(at);
        let mut values = serde_json::Deserializer::from_str(value).into_iter::<IgnoredAny>();
        values.next();
        let after = value
            .get(values.byte_offset()..)
            .expect("no end of a value");
        let levels = DEEP.div_euclid(2);
        [
            before,
            &r#"[{"":"#.repeat(levels),
            "1",
            &"}]".repeat(levels),
            after,
        ]
        .concat()
    }

    /// The XML with the element at `at`, if one starts there, deep in itself before it.
    fn deep_element(xml: &str, at: usize) -> Option<String> {
        let (before, element) = xml.split_at(at);
        let tag = element
            .strip_prefix('<')?
            .split('>')
            .next()?
            .trim_end_matches('/');
        let name = tag.split([' ', '/']).next()?;
        name.starts_with(char::is_alphabetic).then(|| {
            [
                before,
                &format!("<{tag}>").repeat(DEEP),
                &format!("</{name}>").repeat(DEEP),
                element,
            ]
            .concat()
        })
    }

    /// The fixture cut at a character, with a line deleted or written twice, or with text written
    /// in at a character.
    fn edited(tc: &TestCase, fixture: &str) -> String {
        let mut at = tc.draw(gs::integers::<usize>().max_value(fixture.len()));
        while !fixture.is_char_boundary(at) {
            at -= 1;
        }
        let (before, after) = fixture.split_at(at);
        let line_end = after.find('\n').map_or(after.len(), |end| end + 1);
        let (line, rest) = after.split_at(line_end);
        match tc.draw(gs::integers::<u8>().max_value(3)) {
            0 => before.to_owned(),
            1 => [before, rest].concat(),
            2 => [before, line, line, rest].concat(),
            _ => [before, &tc.draw(gs::text().max_size(16)), after].concat(),
        }
    }

    /// Every fixture's path, found once.
    fn all_fixtures() -> &'static [PathBuf] {
        static FIXTURE_PATHS: OnceLock<Vec<PathBuf>> = OnceLock::new();
        FIXTURE_PATHS.get_or_init(|| {
            let mut fixtures = fixtures(Path::new(FIXTURES));
            fixtures.sort();
            fixtures.into_iter().map(|(_, path)| path).collect()
        })
    }

    /// criterion's `--output-format bencher` prints libtest's lines, which the libtest node reads
    /// and the criterion node refuses.
    ///
    /// Kills: a criterion node that falls back to libtest's text leaf.
    #[test]
    fn magic_v1_libtest_lines_are_libtest_nodes() {
        let settings = Settings::new(None, BmfVersion::V1);
        let input =
            std::fs::read_to_string(format!("{FIXTURES}/rust/criterion/bencher_format.txt"))
                .expect("Failed to read a fixture");
        assert_eq!(Adapter::RustCriterion.convert(&input, settings), None);
        assert_eq!(
            Adapter::RustBench
                .convert(&input, settings)
                .and_then(|results| results.resolved_adapter),
            Some(Adapter::RustBenchText)
        );
    }

    /// The leaf that owns a fixture, by its directory and name.
    fn owner(fixture: &str) -> Option<Adapter> {
        if let Some((_, owner)) = EXCEPTIONS
            .iter()
            .find(|(exception, _)| *exception == fixture)
        {
            return *owner;
        }
        let (directory, name) = fixture
            .rsplit_once('/')
            .unwrap_or_else(|| panic!("no directory for {fixture}"));
        let owner = rule(directory, name);
        assert!(
            owner.is_some(),
            "no owner for {fixture}: give it a rule, or list it with a reason"
        );
        owner
    }

    /// The leaf that owns a fixture in `directory` named `name`, if a rule decides it.
    fn rule(directory: &str, name: &str) -> Option<Adapter> {
        if let Some((_, owner)) = DIRECTORY_OWNERS
            .iter()
            .find(|(owned, _)| *owned == directory)
        {
            return Some(*owner);
        }
        let json = name.starts_with("json");
        let extension = Path::new(name).extension().and_then(OsStr::to_str);
        let (structured, (structured_leaf, text_leaf)) = match directory {
            "json" => return name.starts_with("report_v1_").then_some(Adapter::JsonV1),
            "cpp/nanobench" => (
                extension == Some("json"),
                (Adapter::CppNanobenchJson, Adapter::CppNanobenchText),
            ),
            "cpp/catch2" => (
                extension == Some("xml"),
                (Adapter::CppCatch2Xml, Adapter::CppCatch2Text),
            ),
            "go/bench" => (json, (Adapter::GoBenchJson, Adapter::GoBenchText)),
            "grpc/ghz" => (
                extension == Some("json"),
                (Adapter::GrpcGhzJson, Adapter::GrpcGhzText),
            ),
            "http/k6" => {
                return Some(if name.starts_with("machine_readable") {
                    Adapter::HttpK6Json
                } else {
                    Adapter::HttpK6JsonSummary
                });
            },
            "http/oha" => (
                extension == Some("json"),
                (Adapter::HttpOhaJson, Adapter::HttpOhaText),
            ),
            "http/vegeta" => (
                extension == Some("json"),
                (Adapter::HttpVegetaJson, Adapter::HttpVegetaText),
            ),
            "http/locust" => (
                extension == Some("json"),
                (Adapter::HttpLocustJson, Adapter::HttpLocustCsv),
            ),
            "js/vitest" => (
                name.starts_with("v5"),
                (Adapter::JsVitestV5, Adapter::JsVitestV1),
            ),
            "python/asv" => (
                extension == Some("json"),
                (Adapter::PythonAsvJson, Adapter::PythonAsvText),
            ),
            "rust/bench" => (json, (Adapter::RustBenchJson, Adapter::RustBenchText)),
            "rust/criterion" => (
                json,
                (Adapter::RustCriterionJson, Adapter::RustCriterionText),
            ),
            "rust/gungraun" => (
                json,
                (Adapter::RustGungraunJson, Adapter::RustGungraunStdout),
            ),
            "shell/hyperfine" => (
                name.starts_with("v2"),
                (Adapter::ShellHyperfineV2, Adapter::ShellHyperfineV1),
            ),
            "shell/time" => {
                return Some(if name.contains("_v.") || name.contains("_v_") {
                    Adapter::ShellTimeGnu
                } else {
                    Adapter::ShellTimePosix
                });
            },
            "storage/fio" => (
                extension == Some("json"),
                (Adapter::StorageFioJson, Adapter::StorageFioText),
            ),
            "swift/benchmark" => (
                name.starts_with("influx"),
                (Adapter::SwiftBenchmarkInflux, Adapter::SwiftBenchmarkText),
            ),
            _ => return None,
        };
        Some(if structured {
            structured_leaf
        } else {
            text_leaf
        })
    }

    /// The directories whose fixtures one leaf owns by directory alone, whatever the name.
    const DIRECTORY_OWNERS: [(&str, Adapter); 29] = [
        ("c_sharp/dot_net", Adapter::CSharpDotNet),
        ("cpp/google", Adapter::CppGoogle),
        ("dart/benchmark_harness", Adapter::DartBenchmarkHarness),
        ("http/wrk", Adapter::HttpWrk),
        ("http/autocannon", Adapter::HttpAutocannon),
        ("http/fortio", Adapter::HttpFortio),
        ("http/bombardier", Adapter::HttpBombardier),
        ("http/jmeter", Adapter::HttpJmeter),
        ("http/artillery", Adapter::HttpArtillery),
        ("http/gatling", Adapter::HttpGatling),
        ("http/hey", Adapter::HttpHey),
        ("haskell/criterion", Adapter::HaskellCriterion),
        ("java/jmh", Adapter::JavaJmh),
        ("js/benchmark", Adapter::JsBenchmark),
        ("js/deno", Adapter::JsDeno),
        ("js/mitata", Adapter::JsMitata),
        ("js/reassure", Adapter::JsReassure),
        ("js/time", Adapter::JsTime),
        ("js/tinybench", Adapter::JsTinybench),
        ("kotlin/kotlinx", Adapter::KotlinKotlinx),
        ("php/phpbench", Adapter::PhpPhpbench),
        ("python/pytest", Adapter::PythonPytest),
        ("python/pyperf", Adapter::PythonPyperf),
        ("ruby/benchmark", Adapter::RubyBenchmark),
        ("ruby/benchmark_ips", Adapter::RubyBenchmarkIps),
        ("rust/iai", Adapter::RustIai),
        ("rust/divan", Adapter::RustDivan),
        ("network/iperf3", Adapter::NetworkIperf3),
        ("web/lighthouse", Adapter::WebLighthouse),
    ];

    /// Every fixture under `directory`, named by its path below the fixtures' root.
    fn fixtures(directory: &Path) -> Vec<(String, PathBuf)> {
        let mut fixtures = Vec::new();
        for entry in std::fs::read_dir(directory).expect("Failed to read the fixtures") {
            let path = entry.expect("Failed to read a fixture").path();
            if path.is_dir() {
                fixtures.extend(self::fixtures(&path));
            } else {
                let fixture = path
                    .strip_prefix(FIXTURES)
                    .expect("Failed to name a fixture")
                    .to_str()
                    .expect("Failed to name a fixture")
                    .to_owned();
                fixtures.push((fixture, path));
            }
        }
        fixtures
    }
}
