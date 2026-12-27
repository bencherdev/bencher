#![expect(
    clippy::indexing_slicing,
    clippy::panic,
    clippy::tests_outside_test_module,
    clippy::unwrap_used,
    reason = "integration test file"
)]
//! The work of a parser grows in line with the size of its input, also where many results share one
//! long part, such as a suite's name or a parameter's value.
//!
//! The work is the bytes that the parse allocates, which count every copy and are the same on
//! every run. The memory is the most of them that are held at the same time.

use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
    fs,
};

use bencher_adapter::{Adaptable as _, AdapterResults, AdapterResultsArray, Folding, Settings};
use bencher_json::{
    BmfVersion,
    project::report::{Adapter, JsonFold},
};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

thread_local! {
    static ALLOCATED: Cell<usize> = const { Cell::new(0) };
    static HELD: Cell<usize> = const { Cell::new(0) };
    static MOST_HELD: Cell<usize> = const { Cell::new(0) };
}

/// The system's allocator, counting the bytes each thread asks for and holds.
struct Counting;

#[expect(unsafe_code, reason = "an allocator is unsafe to implement")]
// SAFETY: every call goes to the system's allocator as it came.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCATED.set(ALLOCATED.get() + layout.size());
        HELD.set(HELD.get() + layout.size());
        MOST_HELD.set(MOST_HELD.get().max(HELD.get()));
        // SAFETY: the caller keeps the contract of `alloc`.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // Another thread may have asked for what this one gives back.
        HELD.set(HELD.get().saturating_sub(layout.size()));
        // SAFETY: the caller keeps the contract of `dealloc`, and `ptr` is from `System`.
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static COUNTING: Counting = Counting;

/// The bytes that `work` allocates.
fn allocated<T, F: FnOnce() -> T>(work: F) -> usize {
    let before = ALLOCATED.get();
    drop(work());
    ALLOCATED.get() - before
}

/// The most bytes that `work` holds at the same time, its output among them.
fn most_held<T, F: FnOnce() -> T>(work: F) -> usize {
    let before = HELD.get();
    MOST_HELD.set(before);
    drop(work());
    MOST_HELD.get() - before
}

/// An input with about `size` bytes of results, which all share one part.
type Input = fn(shared: &str, size: usize) -> String;

const SHARED_PARTS: [(&str, Adapter, BmfVersion, Input); 26] = [
    (
        "test case",
        Adapter::CppCatch2Text,
        BmfVersion::V0,
        catch2_v0,
    ),
    ("test case", Adapter::CppCatch2Text, BmfVersion::V1, catch2),
    (
        "test case",
        Adapter::CppCatch2Xml,
        BmfVersion::V1,
        catch2_xml,
    ),
    ("aggregate", Adapter::CppGoogle, BmfVersion::V1, google),
    (
        "title",
        Adapter::CppNanobenchText,
        BmfVersion::V1,
        nanobench,
    ),
    ("package", Adapter::GoBenchText, BmfVersion::V1, go),
    ("group", Adapter::HttpK6JsonSummary, BmfVersion::V1, k6),
    ("column", Adapter::HttpLocustCsv, BmfVersion::V1, locust),
    ("parameter", Adapter::JavaJmh, BmfVersion::V1, jmh),
    ("group", Adapter::JsMitata, BmfVersion::V1, mitata_group),
    ("alias", Adapter::JsMitata, BmfVersion::V1, mitata_alias),
    ("suite", Adapter::JsVitestV1, BmfVersion::V0, vitest),
    ("suite", Adapter::JsVitestV1, BmfVersion::V1, vitest),
    ("file", Adapter::JsVitestV5, BmfVersion::V1, vitest_5),
    ("class", Adapter::PhpPhpbench, BmfVersion::V1, phpbench),
    (
        "parameter",
        Adapter::PythonAsvJson,
        BmfVersion::V1,
        asv_json,
    ),
    (
        "parameter",
        Adapter::PythonAsvText,
        BmfVersion::V1,
        |value, size| asv_text("p", value, size),
    ),
    (
        "parameter's name",
        Adapter::PythonAsvText,
        BmfVersion::V1,
        |name, size| asv_text(name, "1", size),
    ),
    ("suite", Adapter::PythonPyperf, BmfVersion::V1, pyperf),
    ("crate", Adapter::RustDivan, BmfVersion::V1, divan),
    ("id", Adapter::RustGungraunJson, BmfVersion::V1, gungraun),
    ("option", Adapter::StorageFioJson, BmfVersion::V1, fio),
    ("target", Adapter::SwiftBenchmarkText, BmfVersion::V1, swift),
    (
        "form factor",
        Adapter::WebLighthouse,
        BmfVersion::V1,
        |form_factor, size| lighthouse([form_factor, "provided", "1"], size),
    ),
    (
        "throttling method",
        Adapter::WebLighthouse,
        BmfVersion::V1,
        |method, size| lighthouse(["mobile", method, "1"], size),
    ),
    (
        "screen's width",
        Adapter::WebLighthouse,
        BmfVersion::V1,
        |width, size| lighthouse(["mobile", "provided", width], size),
    ),
];

/// How much more work an input 4 times the size may take: 4 times, and room for what grows in
/// steps. Work that grows with the square of the size takes 16 times as much.
const MAX_GROWTH: usize = 6;

/// Kills a parser that copies the shared part for each result.
#[test]
fn shared_parts_are_not_copied_for_each_result() {
    let mut superlinear = Vec::new();
    for (part, adapter, bmf_version, input) in SHARED_PARTS {
        let settings = Settings::new(None, bmf_version);
        assert!(
            adapter
                .convert(&input("7", 1 << 12), settings)
                .is_some_and(|results| results.has_metrics()),
            "{adapter} reads no results that share a short {part} at version {bmf_version}"
        );
        let [small, large] = [1 << 15, 1 << 17].map(|size| {
            let input = input(&"7".repeat(size), size);
            allocated(|| adapter.convert(&input, settings))
        });
        if large > MAX_GROWTH * small {
            superlinear.push(format!(
                "{adapter} {part} at version {bmf_version}: {small} to {large}"
            ));
        }
    }
    assert_eq!(superlinear, Vec::<String>::new());
}

/// Payloads of as many results as their size has room for, in the shortest form that each takes.
const SHORT_RESULTS: [(&str, Adapter, BmfVersion, Input); 5] = [
    ("benchmarks", Adapter::Json, BmfVersion::V0, |_, size| {
        let results = results(size, |index| {
            format!(r#""{index:x}":{{"m":{{"value":1}}}}"#)
        });
        format!("{{{}}}", results.join(","))
    }),
    ("measures", Adapter::Json, BmfVersion::V0, |_, size| {
        let results = results(size, |index| format!(r#""{index:x}":{{"value":1}}"#));
        format!(r#"{{"b":{{{}}}}}"#, results.join(","))
    }),
    ("benchmarks", Adapter::Json, BmfVersion::V1, |_, size| {
        let results = results(size, |index| {
            format!(r#""{index:x}":[{{"measures":{{"m":{{"v":1}}}}}}]"#)
        });
        format!("{{{}}}", results.join(","))
    }),
    ("variants", Adapter::Json, BmfVersion::V1, |_, size| {
        let results = results(size, |index| {
            format!(r#"{{"parameters":{{"p":{index}}},"measures":{{"m":{{"v":1}}}}}}"#)
        });
        format!(r#"{{"b":[{}]}}"#, results.join(","))
    }),
    ("benchmarks", Adapter::GoBench, BmfVersion::V0, |_, size| {
        results(size, |index| format!("BenchmarkB{index:x} 1 1 ns/op\n")).concat()
    }),
];

/// How many times its own size a payload may hold in memory while it is parsed, its results
/// included.
const MAX_HELD: usize = 64;

/// Kills results that hold each benchmark, variant, or measure in a map with room for many more.
#[test]
fn results_take_little_more_than_their_entries() {
    let mut large = Vec::new();
    for (part, adapter, bmf_version, input) in SHORT_RESULTS.into_iter().chain(SHARED_PARTS) {
        let input = input("7", 1 << 17);
        let settings = Settings::new(None, bmf_version);
        let held = most_held(|| AdapterResultsArray::new(&[&input], adapter, settings).unwrap());
        if held > MAX_HELD * input.len() {
            large.push(format!(
                "{adapter} {part} at version {bmf_version}: {} times its size",
                held.div_euclid(input.len())
            ));
        }
    }
    assert_eq!(large, Vec::<String>::new());
}

/// Drops all of the results but 1 measure.
type DropMost = fn(&mut AdapterResults);

/// Kills the units of measures that a filter or a cut dropped, or the room that they took.
#[test]
fn results_hold_nothing_of_what_is_dropped() {
    let units = results(1 << 15, |index| format!(" 1 u{index:x}")).concat();
    let input = format!("BenchmarkB 1 1 ns/op{units}\n");
    let drops: [(&str, DropMost); 2] = [
        ("filter", |results| {
            results.retain_measures(&|measure| measure.to_string() == "latency");
        }),
        ("cut", |results| {
            results.cut(&mut 1, |_, _, metric| metric.inner.len());
        }),
    ];
    for (part, drop_most) in drops {
        let before = HELD.get();
        let settings = Settings::new(None, BmfVersion::V1);
        let mut results = Adapter::GoBench.convert(&input, settings).unwrap();
        let whole = HELD.get() - before;
        assert!(whole > 1 << 18, "{whole} bytes are held before the {part}");
        drop_most(&mut results);
        let held = HELD.get() - before;
        assert!(held < 1 << 11, "{held} bytes are held after the {part}");
        assert!(results.has_metrics(), "nothing is left after the {part}");
    }
}

/// Kills a map of results that copies all that it holds for each further entry.
#[test]
fn results_cost_their_own_size() {
    let mut superlinear = Vec::new();
    for (part, adapter, bmf_version, input) in SHORT_RESULTS.into_iter().chain(SHARED_PARTS) {
        let settings = Settings::new(None, bmf_version);
        let [small, large] = [1 << 14, 1 << 16].map(|size| {
            let input = input("7", size);
            allocated(|| adapter.convert(&input, settings).unwrap())
        });
        if large > MAX_GROWTH * small {
            superlinear.push(format!(
                "{adapter} {part} at version {bmf_version}: {small} to {large}"
            ));
        }
    }
    assert_eq!(superlinear, Vec::<String>::new());
}

/// A table whose rows and columns each grow in line with `size`.
type Table = fn(size: usize) -> String;

/// Tables with as many columns, or parameters, as rows, or results, that hold none of them. Each
/// counts its results as skipped.
const WIDE_TABLES: [(&str, Adapter, Table); 3] = [
    ("columns", Adapter::CppNanobenchText, nanobench_wide),
    ("columns", Adapter::PythonAsvText, asv_text_wide),
    ("parameters", Adapter::PythonAsvJson, asv_json_wide),
];

/// Kills a parser that goes through every column of a table for a row that holds few of them, or
/// through every parameter for a result that is refused for their number.
#[test]
fn rows_cost_their_own_size() {
    let settings = Settings::new(None, BmfVersion::V1);
    let mut superlinear = Vec::new();
    for (part, adapter, input) in WIDE_TABLES {
        let [small, large] = [1 << 12, 1 << 14].map(|size| {
            let input = input(size);
            allocated(|| {
                let results = adapter.convert(&input, settings);
                assert!(
                    results.is_some_and(|results| !results.skipped.is_empty()),
                    "{adapter} skips no result of many {part}"
                );
            })
        });
        if large > MAX_GROWTH * small {
            superlinear.push(format!("{adapter} {part}: {small} to {large}"));
        }
    }
    assert_eq!(superlinear, Vec::<String>::new());
}

/// Kills a leaf that makes every combination of a benchmark's parameters for its few results.
#[test]
fn asv_parameters_are_combined_only_for_results() {
    let [small, large] = [1 << 8, 1 << 10].map(|count| {
        let values = (0..count)
            .map(|index| format!(r#""{index}""#))
            .collect::<Vec<_>>()
            .join(",");
        let input = format!(
            r#"{{"result_columns":["result","params"],"results":{{"b.time_b":[[1],[[{values}],[{values}]]]}}}}"#
        );
        allocated(|| {
            Adapter::PythonAsvJson
                .convert(&input, Settings::new(None, BmfVersion::V1))
                .unwrap()
        })
    });
    assert!(
        large <= MAX_GROWTH * small,
        "{small} bytes for 256 values, {large} for 1,024"
    );
}

/// Kills a fold that goes through every benchmark folded so far for each further payload.
#[test]
fn fold_costs_the_size_of_its_payloads() {
    let fold = |count: usize| {
        let benchmarks = (0..count)
            .map(|index| format!(r#""b{index}":{{"latency":{{"value":1}}}}"#))
            .collect::<Vec<_>>()
            .join(",");
        let benchmarks = format!("{{{benchmarks}}}");
        let mut payloads = vec![benchmarks.as_str()];
        payloads.resize(count, "{}");
        let results = AdapterResultsArray::new(&payloads, Adapter::JsonV0, Settings::default());
        let mut folding = Folding::new(JsonFold::Mean, BmfVersion::V0, count).unwrap();
        allocated(|| {
            for results in results.unwrap().inner {
                folding.add(results);
            }
            folding.finish()
        })
    };
    let (small, large) = (fold(256), fold(1_024));
    assert!(
        large <= MAX_GROWTH * small,
        "{small} bytes for 256 payloads, {large} for 1,024"
    );
}

/// As many of `result` as fill `size` bytes, each with its index.
fn results<F: Fn(usize) -> String>(size: usize, result: F) -> Vec<String> {
    let count = size.div_euclid(result(0).len()).max(1);
    (0..count).map(result).collect()
}

fn catch2_v0(test_case: &str, size: usize) -> String {
    let rule = "-".repeat(79);
    let results = results(size, |index| {
        format!("b{index} 100 2 8.3 ms \n 1 us 1 us 1 us \n 1 ns 1 ns 1 ns \n\n")
    });
    format!("{rule}\n{test_case}\n{rule}\n{}\n\n", results.concat())
}

fn catch2(test_case: &str, size: usize) -> String {
    let rule = "-".repeat(79);
    let row = |name: &str, cells: [&str; 3]| {
        let [first, second, third] = cells.map(|cell| format!("{cell:>13} "));
        format!("{name:<43}{first}{second}{third}\n")
    };
    let results = results(size, |index| {
        [
            row(&format!("b{index}"), ["100", "1", "1 ms"]),
            row("", ["1 ns", "1 ns", "1 ns"]),
            row("", ["1 ns", "1 ns", "1 ns"]),
            row("", ["", "", ""]),
        ]
        .concat()
    });
    let titles: String = [
        ["benchmark name", "samples", "iterations", "est run time"],
        ["", "mean", "low mean", "high mean"],
        ["", "std dev", "low std dev", "high std dev"],
    ]
    .map(|[name, first, second, third]| format!("{name:<43}{first:<14}{second:<14}{third}\n"))
    .concat();
    format!(
        "{rule}\n{test_case}\n{rule}\n{titles}{}\n{}\n",
        "-".repeat(85),
        results.concat()
    )
}

fn catch2_xml(test_case: &str, size: usize) -> String {
    let results = results(size, |index| {
        format!(
            r#"<BenchmarkResults name="b{index}"><mean value="1" lowerBound="1" upperBound="1" ci="0.95"/></BenchmarkResults>"#
        )
    });
    format!(
        r#"<Catch2TestRun><TestCase name="{test_case}">{}</TestCase></Catch2TestRun>"#,
        results.concat()
    )
}

fn google(aggregate: &str, size: usize) -> String {
    let results = results(size, |index| format!(r#""c{index}":1"#));
    format!(
        r#"{{"context":{{}},"benchmarks":[{{"name":"b","run_name":"b","run_type":"aggregate","aggregate_name":"{aggregate}","aggregate_unit":"time","time_unit":"ns","real_time":1,"cpu_time":1,{}}}]}}"#,
        results.join(",")
    )
}

fn nanobench(title: &str, size: usize) -> String {
    let results = results(size, |index| {
        format!("|                1.00 |    1,000,000,000.00 |    1.0% |      0.01 | `b{index}`\n")
    });
    format!(
        "|               ns/op |                op/s |    err% |     total | {title}\n|--------------------:|--------------------:|--------:|----------:|:-----\n{}",
        results.concat()
    )
}

/// A table with many context columns, and rows of a name alone.
fn nanobench_wide(size: usize) -> String {
    let columns = size.div_euclid(16);
    format!(
        "|{}ns/op|op/s| t\n|{}---:|---:|:---\n{}",
        "a|".repeat(columns),
        "---:|".repeat(columns),
        "|`b`\n".repeat(columns)
    )
}

fn go(package: &str, size: usize) -> String {
    let results = results(size, |index| format!("BenchmarkB{index} 1 1 ns/op\n"));
    format!("pkg: {package}\n{}", results.concat())
}

fn k6(group: &str, size: usize) -> String {
    let results = results(size, |index| {
        format!(r#"{{"name":"c{index}","passes":1,"fails":0}}"#)
    });
    format!(
        r#"{{"root_group":{{"path":"{group}","groups":[],"checks":[{}]}},"metrics":{{}}}}"#,
        results.join(",")
    )
}

fn locust(level: &str, size: usize) -> String {
    let results = results(size, |index| {
        format!("GET,/b{index},1,0,1,1.0,1,1,1.0,1.0,0.0,1\r\n")
    });
    format!(
        "Type,Name,Request Count,Failure Count,Median Response Time,Average Response Time,Min Response Time,Max Response Time,Average Content Size,Requests/s,Failures/s,99.{}%\r\n{},Aggregated,1,0,1,1.0,1,1,1.0,1.0,0.0,1\r\n",
        level,
        results.concat()
    )
}

fn jmh(value: &str, size: usize) -> String {
    let results = results(size, |index| {
        format!(r#""l{index}":{{"score":1,"scoreUnit":"ns/op"}}"#)
    });
    format!(
        r#"[{{"jmhVersion":"1.37","benchmark":"b","mode":"avgt","params":{{"p":"{value}"}},"primaryMetric":{{"score":1,"scoreUnit":"ns/op"}},"secondaryMetrics":{{{}}}}}]"#,
        results.join(",")
    )
}

const MITATA_RUN: &str =
    r#"{"args":{},"stats":{"avg":1,"min":1,"max":1,"p25":1,"p50":1,"p75":1,"p99":1,"p999":1}}"#;

fn mitata_group(group: &str, size: usize) -> String {
    let results = results(size, |index| {
        format!(r#"{{"alias":"b{index}","group":0,"args":{{}},"runs":[{MITATA_RUN}]}}"#)
    });
    format!(
        r#"{{"context":{{}},"layout":[{{"name":"{group}"}}],"benchmarks":[{}]}}"#,
        results.join(",")
    )
}

fn mitata_alias(alias: &str, size: usize) -> String {
    let results = results(size, |_| MITATA_RUN.to_owned());
    format!(
        r#"{{"context":{{}},"layout":[{{"name":null}}],"benchmarks":[{{"alias":"{alias}","group":0,"args":{{}},"runs":[{}]}}]}}"#,
        results.join(",")
    )
}

fn vitest(suite: &str, size: usize) -> String {
    let results = results(size, |index| {
        format!(r#"{{"name":"b{index}","hz":1,"mean":1,"median":1,"sd":1,"rme":1}}"#)
    });
    format!(
        r#"{{"files":[{{"groups":[{{"fullName":"{suite}","benchmarks":[{}]}}]}}]}}"#,
        results.join(",")
    )
}

fn vitest_5(file: &str, size: usize) -> String {
    let results = results(size, |index| {
        format!(r#"{{"name":"b{index}","latency":{{"mean":1}},"throughput":{{"mean":1}}}}"#)
    });
    format!(
        r#"{{"testResults":[{{"name":"{file}","assertionResults":[{{"ancestorTitles":[],"title":"t","benchmarks":[{{"name":"t","tasks":[{}]}}]}}]}}]}}"#,
        results.join(",")
    )
}

fn phpbench(class: &str, size: usize) -> String {
    let results = results(size, |index| {
        format!(r#"<subject name="s{index}"><variant><stats mean="1"/></variant></subject>"#)
    });
    format!(
        r#"<phpbench version="1.7.0"><suite><benchmark class="{class}">{}</benchmark></suite></phpbench>"#,
        results.concat()
    )
}

fn asv_json(value: &str, size: usize) -> String {
    let results = results(size, |index| format!(r#""{index}""#));
    format!(
        r#"{{"result_columns":["result","params"],"results":{{"b.time_b":[[{}],[["{value}"],[{}]]]}}}}"#,
        vec!["1"; results.len()].join(","),
        results.join(",")
    )
}

/// More parameters than a variant holds, each of one value but the first, which has one for each
/// result.
fn asv_json_wide(size: usize) -> String {
    let results = results(size.div_euclid(16), |index| format!(r#""{index}""#));
    format!(
        r#"{{"result_columns":["result","params"],"results":{{"b.time_b":[[{}],[[{}]{}]]}}}}"#,
        vec!["1"; results.len()].join(","),
        results.join(","),
        r#",["1"]"#.repeat(results.len())
    )
}

const ASV_PROGRESS: &str = "[50.00%] \u{b7}\u{b7}\u{b7} ";

/// A table with one row, of the value of a parameter named `name` and then many results.
fn asv_text(name: &str, value: &str, size: usize) -> String {
    let progress = ASV_PROGRESS;
    let indent = " ".repeat(progress.chars().count());
    let columns = size.div_euclid(64);
    let width = name.len().max(value.len());
    let row = |first: &str, column: fn(usize) -> String| {
        let columns = (0..columns)
            .map(|index| format!(" {:<4}", column(index)))
            .collect::<Vec<_>>()
            .concat();
        format!("{first}{}{columns}", " ".repeat(width - first.len()))
    };
    let rule = row(&"=".repeat(width), |_| "====".to_owned());
    [
        format!("{progress}b.time_b  ok"),
        format!("{progress}{rule}"),
        format!("{indent}-- c"),
        format!(
            "{indent}{} {}",
            "-".repeat(width),
            "-".repeat(5 * columns - 1)
        ),
        format!("{indent}{}", row(name, |index| format!("{index:x}"))),
        format!("{indent}{rule}"),
        format!("{indent}{}", row(value, |_| "1ns".to_owned())),
        format!("{indent}{rule}"),
    ]
    .join("\n")
}

/// A table with many columns, and rows of a parameter's value alone.
fn asv_text_wide(size: usize) -> String {
    let progress = ASV_PROGRESS;
    let indent = " ".repeat(progress.chars().count());
    let columns = size.div_euclid(16);
    let rule = "=== ".repeat(columns);
    let rows = format!("{indent}1\n").repeat(columns);
    format!(
        "{progress}b.time_b  ok\n{progress}{rule}\n{indent}-- c\n{indent}--- ---\n{indent}p\n{indent}{rule}\n{rows}{indent}{rule}\n"
    )
}

fn pyperf(suite: &str, size: usize) -> String {
    let results = results(size, |_| r#"{"runs":[{"values":[1.0]}]}"#.to_owned());
    format!(
        r#"{{"version":"1.0","metadata":{{"name":"{suite}"}},"benchmarks":[{}]}}"#,
        results.join(",")
    )
}

fn divan(root: &str, size: usize) -> String {
    let results = results(size, |index| {
        format!("├─ b{index}  1 ns │ 1 ns │ 1 ns │ 1 ns │ 100 │ 100\n")
    });
    format!(
        "{root}  fastest │ slowest │ median │ mean │ samples │ iters\n{}",
        results.concat()
    )
}

fn gungraun(id: &str, size: usize) -> String {
    let mut summary = fixture("rust/gungraun/json_one_callgrind_no_diff_new.txt");
    let profile = summary["profiles"][0].take();
    let profiles = results(size, |_| profile.to_string());
    summary["id"] = id.into();
    summary["profiles"] = vec![profile; profiles.len()].into();
    summary.to_string()
}

fn fio(option: &str, size: usize) -> String {
    let mut job = fixture("storage/fio/randread.json")["jobs"][0].take();
    job["job options"] = json!({});
    let jobs = results(size, |_| job.to_string());
    format!(
        r#"{{"fio version":"fio-3.36","global options":{{"rw":"{option}"}},"jobs":[{}]}}"#,
        jobs.join(",")
    )
}

fn swift(target: &str, size: usize) -> String {
    let rule = |left: &str, fill: &str, mark: &str, right: &str| {
        let columns = [6, 2, 3, 3, 3, 3, 3, 4, 7].map(|width| fill.repeat(width));
        format!("{left}{}{right}", columns.join(mark))
    };
    let results = results(size, |index| {
        [
            format!("b{index}"),
            rule("╒", "═", "╤", "╕"),
            "│Metric│p0│p25│p50│p75│p90│p99│p100│Samples│".to_owned(),
            rule("╞", "═", "╪", "╡"),
            "│Custom│ 1│  1│  1│  1│  1│  1│   1│      1│".to_owned(),
            rule("╘", "═", "╧", "╛"),
            String::new(),
        ]
        .join("\n")
    });
    let target_rule = "=".repeat(target.len());
    format!(
        "Host 'h' with 1 'x86_64' processors with 1 GB memory, running:\nOS\n\n{target_rule}\n{target}\n{target_rule}\n\n{}",
        results.join("\n")
    )
}

fn lighthouse([form_factor, method, width]: [&str; 3], size: usize) -> String {
    let results = results(size, |index| format!(r#""c{index}":{{"score":1}}"#));
    format!(
        r#"{{"lighthouseVersion":"13.6.0","gatherMode":"navigation","requestedUrl":"http://a.test/","configSettings":{{"formFactor":"{form_factor}","throttlingMethod":"{method}","throttling":{{}},"screenEmulation":{{"width":"{width}"}}}},"audits":{{}},"categories":{{{}}}}}"#,
        results.join(",")
    )
}

/// The first JSON value of a fixture.
fn fixture(suffix: &str) -> Value {
    let path = format!("./tool_output/{suffix}");
    let text = fs::read_to_string(&path).unwrap_or_else(|e| panic!("Failed to read {path}: {e}"));
    let json = text.get(text.find('{').unwrap()..).unwrap();
    serde_json::Deserializer::from_str(json)
        .into_iter()
        .next()
        .unwrap()
        .unwrap()
}
