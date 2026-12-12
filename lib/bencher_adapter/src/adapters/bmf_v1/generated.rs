//! Harness output drawn for the properties of the adapter tree, each written as its harness
//! writes it, with the variants that its leaf reads from it.

use bencher_json::project::{
    measure::built_in::{
        BuiltInMeasure as _,
        default::{
            Allocations, BytesThroughput, CpuTime, Latency, PeakMemory, SystemTime, Throughput,
            UserTime,
        },
        dotnet::Allocated,
    },
    report::Adapter,
};
use hegel::{TestCase, generators as gs};
use pretty_assertions::assert_eq;
use serde_json::json;

use crate::{
    adapters::bmf_v1::test_util::{Expected, assert_variant, variants},
    results::adapter_results::AdapterResults,
};

/// A harness's output, the leaf that reads it, and each variant the leaf reads from it: its
/// benchmark, its parameters as JSON, and its measures.
pub(crate) struct Output {
    pub leaf: Adapter,
    pub text: String,
    pub variants: Vec<(String, String, Vec<Expected>)>,
}

impl Output {
    /// The results are the leaf's, and hold exactly the expected variants and nothing skipped.
    pub(crate) fn assert_read(&self, results: Option<AdapterResults>) {
        let results = results.unwrap_or_else(|| panic!("{} refused:\n{}", self.leaf, self.text));
        assert_eq!(results.resolved_adapter, Some(self.leaf));
        assert!(results.skipped.is_empty(), "{:?}", results.skipped);
        assert_eq!(variants(&results), self.variants.len());
        for (benchmark, parameters, expected) in &self.variants {
            assert_variant(&results, benchmark, parameters, expected);
        }
    }
}

/// The output of each harness drawn here.
pub(crate) fn outputs(tc: &TestCase) -> [Output; 7] {
    [
        libtest(tc, &[]).0,
        go(tc, &[]).0,
        bmf_v1(tc),
        google(tc),
        hyperfine_2(tc),
        hyperfine_1(tc),
        pytest(tc),
    ]
}

/// The benchmarks of a libtest bench run, `test NAME ... bench: N ns/iter (+/- R)` with
/// ` = M MB/s` when a benchmark sets its bytes, between the lines it prints around them and each
/// line of `noise`, in any order, and each benchmark's median and range.
pub(crate) fn libtest(tc: &TestCase, noise: &[&str]) -> (Output, Vec<(String, f64, f64)>) {
    let names = tc.draw(
        gs::vecs(
            gs::from_regex("[a-z_][a-z0-9_]{0,8}(::[a-z_][a-z0-9_]{0,8}){0,2}").fullmatch(true),
        )
        .min_size(1)
        .max_size(4)
        .unique(true),
    );
    let mut lines = vec!["running 3 tests".to_owned(), String::new()];
    let mut expected = Vec::new();
    let mut medians = Vec::new();
    for name in names {
        let (median_text, median) = decimal(tc, 1_000_000_000, true);
        let (range_text, range) = decimal(tc, 1_000_000, true);
        let mut line =
            format!("test {name} ... bench: {median_text:>11} ns/iter (+/- {range_text})");
        let mut measures = vec![(
            Latency::SLUG_STR,
            vec![("median", median), ("range", range)],
        )];
        if let Some(rate) = tc.draw(gs::optional(gs::integers::<u32>())) {
            line = format!("{line} = {rate} MB/s");
            measures.push((
                BytesThroughput::SLUG_STR,
                vec![("median", f64::from(rate) * 1_000_000.0)],
            ));
        } else {
            medians.push((name.clone(), median, range));
        }
        lines.push(line);
        expected.push((name, "{}".to_owned(), measures));
    }
    lines.extend(noise.iter().map(|line| (*line).to_owned()));
    lines.push("test result: ok. 0 passed; 0 failed; 0 ignored; 3 measured".to_owned());
    let lines = tc.draw(gs::permutations(lines));
    (
        Output {
            leaf: Adapter::RustBenchText,
            text: lines.join("\n"),
            variants: expected,
        },
        medians,
    )
}

/// The benchmarks of a `go test -bench` run, `NAME[-P] N V ns/op` with Go's other units after
/// it, between the lines Go prints around them and each line of `noise`, in any order, under a
/// `pkg:` line or none, and each benchmark's name as Go prints it with its time per operation.
pub(crate) fn go(tc: &TestCase, noise: &[&str]) -> (Output, Vec<(String, f64)>) {
    let names = tc.draw(
        gs::vecs(
            gs::from_regex("Benchmark[A-Z][a-z0-9]{0,6}(/[a-z0-9_]{1,6}){0,2}").fullmatch(true),
        )
        .min_size(1)
        .max_size(4)
        .unique(true),
    );
    let package = tc.draw(gs::optional(
        gs::from_regex(r"[a-z]{1,8}\.com/[a-z]{1,8}").fullmatch(true),
    ));
    let mut benchmarks = Vec::new();
    let mut expected = Vec::new();
    let mut times = Vec::new();
    for name in names {
        let procs = tc.draw(gs::optional(gs::integers::<u8>().min_value(1)));
        let printed = procs.map_or_else(|| name.clone(), |procs| format!("{name}-{procs}"));
        let separator = || tc.draw(gs::from_regex("[ \t]{1,4}").fullmatch(true));
        let iterations = tc.draw(gs::integers::<u32>().min_value(1));
        let (time_text, time) = decimal(tc, 100_000_000, false);
        let mut line = format!(
            "{printed}{}{iterations}{}{time_text} ns/op",
            separator(),
            separator()
        );
        let mut measures = vec![(Latency::SLUG_STR, vec![("mean", time)])];
        if tc.draw(gs::booleans()) {
            let (rate_text, rate) = decimal(tc, 100_000, false);
            line = format!("{line}{}{rate_text} MB/s", separator());
            measures.push((
                BytesThroughput::SLUG_STR,
                vec![("mean", rate * 1_000_000.0)],
            ));
        }
        if tc.draw(gs::booleans()) {
            let bytes = tc.draw(gs::integers::<u32>());
            let allocations = tc.draw(gs::integers::<u32>());
            line = format!(
                "{line}{}{bytes} B/op{}{allocations} allocs/op",
                separator(),
                separator()
            );
            measures.push((Allocated::SLUG_STR, vec![("mean", f64::from(bytes))]));
            measures.push((
                Allocations::SLUG_STR,
                vec![("mean", f64::from(allocations))],
            ));
        }
        benchmarks.push(line);
        let benchmark = match &package {
            Some(package) => format!("{package}.{name}"),
            None => name,
        };
        let parameters = format!(r#"{{"@gomaxprocs":{}}}"#, procs.unwrap_or(1));
        expected.push((benchmark, parameters, measures));
        times.push((printed, time));
    }
    benchmarks.extend(noise.iter().map(|line| (*line).to_owned()));
    let mut lines = vec!["goos: linux".to_owned(), "goarch: amd64".to_owned()];
    if let Some(package) = &package {
        lines.push(format!("pkg: {package}"));
    }
    lines.push("cpu: AMD EPYC 7763 64-Core Processor".to_owned());
    lines.extend(tc.draw(gs::permutations(benchmarks)));
    lines.push("PASS".to_owned());
    lines.push(format!("ok  \t{}\t1.234s", package.unwrap_or_default()));
    (
        Output {
            leaf: Adapter::GoBenchText,
            text: lines.join("\n"),
            variants: expected,
        },
        times,
    )
}

/// The measures a BMF payload names.
const MEASURES: [&str; 4] = ["latency", "throughput", "file-size", "Peak Memory"];
/// The metric names a BMF version 1 payload gives.
const METRICS: [&str; 6] = ["value", "mean", "median", "min", "max", "p99"];

/// A BMF version 1 payload: each benchmark with one variant or two, of no parameters or of
/// distinct parameters, and each variant with measures of named metrics.
pub(crate) fn bmf_v1(tc: &TestCase) -> Output {
    let names = benchmark_names(tc);
    let mut payload = serde_json::Map::new();
    let mut expected = Vec::new();
    for name in names {
        let sizes = tc.draw(
            gs::vecs(gs::optional(gs::integers::<i32>()))
                .min_size(1)
                .max_size(2)
                .unique(true),
        );
        let mut entries = Vec::new();
        for size in sizes {
            let mut measures = serde_json::Map::new();
            let mut expected_measures = Vec::new();
            for measure in tc.draw(
                gs::vecs(gs::sampled_from(MEASURES.as_slice()))
                    .min_size(1)
                    .max_size(3)
                    .unique(true),
            ) {
                let mut metrics = serde_json::Map::new();
                let mut expected_metrics = Vec::new();
                for metric in tc.draw(
                    gs::vecs(gs::sampled_from(METRICS.as_slice()))
                        .min_size(1)
                        .max_size(4)
                        .unique(true),
                ) {
                    let value = finite(tc);
                    metrics.insert(metric.to_owned(), json!(value));
                    expected_metrics.push((metric, value));
                }
                measures.insert(measure.to_owned(), metrics.into());
                expected_measures.push((measure, expected_metrics));
            }
            let parameters =
                size.map_or_else(|| "{}".to_owned(), |size| format!(r#"{{"size":{size}}}"#));
            entries.push(size.map_or_else(
                || json!({ "measures": measures }),
                |size| json!({ "parameters": { "size": size }, "measures": measures }),
            ));
            expected.push((name.clone(), parameters, expected_measures));
        }
        payload.insert(name, entries.into());
    }
    Output {
        leaf: Adapter::JsonV1,
        text: serde_json::Value::from(payload).to_string(),
        variants: expected,
    }
}

/// A BMF version 0 payload, each benchmark's measures a value with an optional lower and upper
/// bound, and the metrics its leaf names them.
pub(crate) fn bmf_v0(tc: &TestCase) -> (String, Vec<(String, String, Vec<Expected>)>) {
    let names = benchmark_names(tc);
    let mut payload = serde_json::Map::new();
    let mut expected = Vec::new();
    for name in names {
        let mut measures = serde_json::Map::new();
        let mut expected_measures = Vec::new();
        for measure in tc.draw(
            gs::vecs(gs::sampled_from(MEASURES.as_slice()))
                .min_size(1)
                .max_size(3)
                .unique(true),
        ) {
            let value = finite(tc);
            let lower = tc.draw(gs::optional(
                gs::floats::<f64>().allow_nan(false).allow_infinity(false),
            ));
            let upper = tc.draw(gs::optional(
                gs::floats::<f64>().allow_nan(false).allow_infinity(false),
            ));
            let mut metric = serde_json::Map::new();
            metric.insert("value".to_owned(), json!(value));
            let mut metrics = vec![("value", value)];
            if let Some(lower) = lower {
                metric.insert("lower_value".to_owned(), json!(lower));
                metrics.push(("lower_value", lower));
            }
            if let Some(upper) = upper {
                metric.insert("upper_value".to_owned(), json!(upper));
                metrics.push(("upper_value", upper));
            }
            measures.insert(measure.to_owned(), metric.into());
            expected_measures.push((measure, metrics));
        }
        payload.insert(name.clone(), measures.into());
        expected.push((name, "{}".to_owned(), expected_measures));
    }
    (serde_json::Value::from(payload).to_string(), expected)
}

/// Google Benchmark's JSON report of runs with no repetitions: each run's real and CPU time per
/// iteration in its time unit, its positional argument, and its rate when it sets items.
pub(crate) fn google(tc: &TestCase) -> Output {
    let names = tc.draw(
        gs::vecs(gs::from_regex("BM_[A-Za-z][A-Za-z0-9_]{0,10}").fullmatch(true))
            .min_size(1)
            .max_size(4)
            .unique(true),
    );
    let mut rows = Vec::new();
    let mut expected = Vec::new();
    for (index, name) in names.into_iter().enumerate() {
        let argument = tc.draw(gs::optional(gs::integers::<i32>()));
        let run_name =
            argument.map_or_else(|| name.clone(), |argument| format!("{name}/{argument}"));
        let (unit, nanos) = tc.draw(gs::sampled_from(
            [("ns", 1.0), ("us", 1e3), ("ms", 1e6), ("s", 1e9)].as_slice(),
        ));
        let (real, cpu) = (positive(tc), positive(tc));
        let mut row = json!({
            "name": run_name,
            "family_index": index,
            "per_family_instance_index": 0,
            "run_name": run_name,
            "run_type": "iteration",
            "repetitions": 1,
            "repetition_index": 0,
            "threads": 1,
            "iterations": tc.draw(gs::integers::<u32>().min_value(1)),
            "real_time": real,
            "cpu_time": cpu,
            "time_unit": unit,
        });
        let mut measures = vec![
            (Latency::SLUG_STR, vec![("mean", real * nanos)]),
            (CpuTime::SLUG_STR, vec![("mean", cpu * nanos)]),
        ];
        if tc.draw(gs::booleans()) {
            let rate = positive(tc);
            row["items_per_second"] = json!(rate);
            measures.push((Throughput::SLUG_STR, vec![("value", rate)]));
        }
        rows.push(row);
        let parameters = argument.map_or_else(
            || "{}".to_owned(),
            |argument| format!(r#"{{"@arg0":{argument}}}"#),
        );
        expected.push((name, parameters, measures));
    }
    let report = json!({
        "context": {
            "date": "2026-12-11T00:00:00+00:00",
            "host_name": "host",
            "executable": "./bench",
            "num_cpus": 8,
            "mhz_per_cpu": 3000,
            "cpu_scaling_enabled": false,
            "library_build_type": "release"
        },
        "benchmarks": rows,
    });
    Output {
        leaf: Adapter::CppGoogle,
        text: serde_json::to_string_pretty(&report).expect("a report"),
        variants: expected,
    }
}

/// hyperfine 2's JSON export: each command's summary of each metric it measured.
pub(crate) fn hyperfine_2(tc: &TestCase) -> Output {
    let metrics = [
        ("time_wall_clock", Latency::SLUG_STR, 1e9),
        ("time_user", UserTime::SLUG_STR, 1e9),
        ("time_system", SystemTime::SLUG_STR, 1e9),
        ("memory_peak_resident", PeakMemory::SLUG_STR, 1.0),
    ];
    let mut runs = Vec::new();
    let mut expected = Vec::new();
    for command in commands(tc) {
        let mut summary = serde_json::Map::new();
        let mut measures = Vec::new();
        for (metric, measure, factor) in tc.draw(
            gs::vecs(gs::sampled_from(metrics.as_slice()))
                .min_size(1)
                .unique(true),
        ) {
            let statistics = statistics(tc);
            summary.insert(metric.to_owned(), statistics.json());
            measures.push((measure, statistics.expected(factor)));
        }
        runs.push(json!({ "command": command, "summary": summary }));
        expected.push((command, "{}".to_owned(), measures));
    }
    Output {
        leaf: Adapter::ShellHyperfineV2,
        text: json!({ "results": runs }).to_string(),
        variants: expected,
    }
}

/// hyperfine 1's JSON export: each command's wall clock statistics, with its mean user and
/// system time.
pub(crate) fn hyperfine_1(tc: &TestCase) -> Output {
    let mut runs = Vec::new();
    let mut expected = Vec::new();
    for command in commands(tc) {
        let statistics = statistics(tc);
        let (user, system) = (positive(tc), positive(tc));
        let mut run = statistics.json();
        run["command"] = json!(command);
        run["user"] = json!(user);
        run["system"] = json!(system);
        run["times"] = json!([statistics.min, statistics.max]);
        runs.push(run);
        expected.push((
            command,
            "{}".to_owned(),
            vec![
                (Latency::SLUG_STR, statistics.expected(1e9)),
                (UserTime::SLUG_STR, vec![("mean", user * 1e9)]),
                (SystemTime::SLUG_STR, vec![("mean", system * 1e9)]),
            ],
        ));
    }
    Output {
        leaf: Adapter::ShellHyperfineV1,
        text: json!({ "results": runs }).to_string(),
        variants: expected,
    }
}

/// pytest-benchmark's `--benchmark-json` report of unparametrized tests: each test's statistics
/// of its rounds in seconds, and its rate of rounds.
pub(crate) fn pytest(tc: &TestCase) -> Output {
    let names = tc.draw(
        gs::vecs(gs::from_regex("test_[a-z0-9_]{1,10}").fullmatch(true))
            .min_size(1)
            .max_size(4)
            .unique(true),
    );
    let mut benchmarks = Vec::new();
    let mut expected = Vec::new();
    for name in names {
        let fullname = format!("tests/test_bench.py::{name}");
        let rounds = tc.draw(gs::integers::<u32>().min_value(1).max_value(100_000));
        let [
            mean,
            median,
            min,
            max,
            stddev,
            q1,
            q3,
            iqr,
            ld15iqr,
            hd15iqr,
            total,
        ] = std::array::from_fn(|_| positive(tc));
        let ops = positive(tc);
        benchmarks.push(json!({
            "group": null,
            "name": name,
            "fullname": fullname,
            "params": null,
            "param": null,
            "extra_info": {},
            "options": { "disable_gc": false, "timer": "perf_counter", "min_rounds": 5 },
            "stats": {
                "min": min, "max": max, "mean": mean, "stddev": stddev, "rounds": rounds,
                "median": median, "iqr": iqr, "q1": q1, "q3": q3, "iqr_outliers": 0,
                "stddev_outliers": 0, "outliers": "0;0", "ld15iqr": ld15iqr, "hd15iqr": hd15iqr,
                "ops": ops, "total": total, "iterations": 1
            }
        }));
        let mut latency = vec![
            ("mean", mean * 1e9),
            ("median", median * 1e9),
            ("min", min * 1e9),
            ("max", max * 1e9),
            ("p25", q1 * 1e9),
            ("p75", q3 * 1e9),
            ("lower_whisker", ld15iqr * 1e9),
            ("upper_whisker", hd15iqr * 1e9),
            ("sum", total * 1e9),
            ("iqr", iqr * 1e9),
        ];
        if rounds > 1 {
            latency.push(("std_dev", stddev * 1e9));
        }
        expected.push((
            fullname,
            "{}".to_owned(),
            vec![
                (Latency::SLUG_STR, latency),
                (Throughput::SLUG_STR, vec![("mean", ops)]),
            ],
        ));
    }
    let report = json!({
        "machine_info": { "node": "host", "python_implementation": "CPython" },
        "commit_info": { "id": "0000000", "dirty": false },
        "benchmarks": benchmarks,
        "datetime": "2026-12-11T00:00:00.000000+00:00",
        "version": "5.1.0"
    });
    Output {
        leaf: Adapter::PythonPytest,
        text: serde_json::to_string_pretty(&report).expect("a report"),
        variants: expected,
    }
}

/// The statistics hyperfine summarizes runs with.
struct Statistics {
    mean: f64,
    stddev: f64,
    median: f64,
    min: f64,
    max: f64,
}

impl Statistics {
    fn json(&self) -> serde_json::Value {
        json!({
            "mean": self.mean,
            "stddev": self.stddev,
            "median": self.median,
            "min": self.min,
            "max": self.max,
        })
    }

    fn expected(&self, factor: f64) -> Vec<(&'static str, f64)> {
        vec![
            ("mean", self.mean * factor),
            ("median", self.median * factor),
            ("min", self.min * factor),
            ("max", self.max * factor),
            ("std_dev", self.stddev * factor),
        ]
    }
}

fn statistics(tc: &TestCase) -> Statistics {
    Statistics {
        mean: positive(tc),
        stddev: positive(tc),
        median: positive(tc),
        min: positive(tc),
        max: positive(tc),
    }
}

/// Distinct commands, each a valid benchmark name.
fn commands(tc: &TestCase) -> Vec<String> {
    tc.draw(
        gs::vecs(gs::from_regex("[a-z]{1,8}( [a-z0-9./-]{1,6}){0,2}").fullmatch(true))
            .min_size(1)
            .max_size(4)
            .unique(true),
    )
}

/// Distinct benchmark names, none of which is a slug, which a BMF payload names a benchmark by.
fn benchmark_names(tc: &TestCase) -> Vec<String> {
    tc.draw(
        gs::vecs(gs::from_regex("[A-Z][A-Za-z0-9_:/ ]{0,15}").fullmatch(true))
            .min_size(1)
            .max_size(4)
            .unique(true),
    )
}

/// A finite number.
fn finite(tc: &TestCase) -> f64 {
    tc.draw(gs::floats::<f64>().allow_nan(false).allow_infinity(false))
}

/// A number above 0 of the size harnesses report.
fn positive(tc: &TestCase) -> f64 {
    tc.draw(
        gs::floats::<f64>()
            .min_value(1e-9)
            .max_value(1e9)
            .allow_nan(false),
    )
}

/// A decimal below `below` as harnesses print one, its whole part with thousands separators
/// where `separated`, and up to four decimal places, with the number it writes.
fn decimal(tc: &TestCase, below: u64, separated: bool) -> (String, f64) {
    let whole = tc.draw(gs::integers::<u64>().max_value(below - 1));
    let fraction = tc.draw(gs::optional(gs::from_regex("[0-9]{1,4}").fullmatch(true)));
    let digits = whole.to_string();
    let whole_text = if separated {
        let mut grouped = String::new();
        for (index, digit) in digits.chars().enumerate() {
            if index > 0 && (digits.len() - index).is_multiple_of(3) {
                grouped.push(',');
            }
            grouped.push(digit);
        }
        grouped
    } else {
        digits.clone()
    };
    let (text, plain) = match fraction {
        Some(fraction) => (
            format!("{whole_text}.{fraction}"),
            format!("{digits}.{fraction}"),
        ),
        None => (whole_text, digits),
    };
    (text, plain.parse().expect("a decimal"))
}
