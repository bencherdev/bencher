#![expect(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::tests_outside_test_module,
    clippy::too_many_lines,
    reason = "integration test file"
)]
//! The console's plot query: `/v0/console/projects/{project}/perf`.
//!
//! Every report here is posted through the API with a fixed time, so the
//! thresholds compute real boundaries and alerts from a known history.

use bencher_api_tests::TestServer;
use bencher_json::{
    BenchmarkUuid, BranchUuid, DateTime, DateTimeMillis, JsonReport, MeasureUuid, ModelTest,
    ProjectSlug, ProjectUuid, Scale, TestbedUuid,
    project::{
        Visibility,
        alert::AlertStatus,
        boundary::BoundaryLimit,
        console::{JsonConsolePerf, JsonConsolePerfLine, MAX_CONSOLE_PLOT_LINES},
    },
    urlencoded::to_urlencoded_element_list,
};
#[cfg(feature = "plus")]
use bencher_json::{ChangepointUuid, ParameterSet, project::changepoint::ChangepointStatus};
#[cfg(feature = "plus")]
use bencher_schema::model::project::threshold::changepoint::ChangepointState;
use bencher_schema::schema;
use diesel::{ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _};
use http::StatusCode;

/// The server's frozen clock.
const NOW: &str = "2024-03-01T00:00:00Z";

fn at(time: &str) -> DateTime {
    serde_json::from_value(serde_json::json!(time)).expect("Failed to parse the time")
}

fn millis(time: &str) -> i64 {
    DateTimeMillis::from(at(time)).into()
}

struct Fixture {
    slug: ProjectSlug,
    uuid: ProjectUuid,
    token: String,
}

async fn fixture(server: &TestServer, label: &str) -> Fixture {
    let user = server
        .signup("Test User", &format!("consoleperf{label}@example.com"))
        .await;
    let org = server
        .create_org(&user, &format!("Console Perf Org {label}"))
        .await;
    let project = server
        .create_project(&user, &org, &format!("Console Perf Project {label}"))
        .await;
    Fixture {
        slug: project.slug,
        uuid: project.uuid,
        token: user.token,
    }
}

/// One variant of one benchmark and the measures it reports.
fn variant(
    benchmark: &str,
    parameters: serde_json::Value,
    measures: serde_json::Value,
) -> (String, serde_json::Value) {
    let mut entry = serde_json::Map::new();
    entry.insert("parameters".to_owned(), parameters);
    entry.insert("measures".to_owned(), measures);
    (benchmark.to_owned(), serde_json::Value::Object(entry))
}

/// A BMF v1 payload of the given variants, grouped by benchmark in order.
fn results(variants: &[(String, serde_json::Value)]) -> String {
    let mut payload = serde_json::Map::new();
    for (benchmark, entry) in variants {
        payload
            .entry(benchmark.clone())
            .or_insert_with(|| serde_json::Value::Array(Vec::new()))
            .as_array_mut()
            .expect("an array")
            .push(entry.clone());
    }
    serde_json::Value::Object(payload).to_string()
}

struct Post<'a> {
    time: &'a str,
    branch: &'a str,
    start_point: Option<serde_json::Value>,
    testbed: &'a str,
    hash: String,
    results: String,
    /// The results of every iteration after the first.
    iterations: Vec<String>,
    thresholds: Option<serde_json::Value>,
}

impl<'a> Post<'a> {
    fn main(time: &'a str, results: String) -> Self {
        Self {
            time,
            branch: "main",
            start_point: None,
            testbed: "localhost",
            hash: format!("{:0>40x}", at(time).timestamp()),
            results,
            iterations: Vec::new(),
            thresholds: None,
        }
    }
}

async fn post(server: &TestServer, fixture: &Fixture, post: Post<'_>) -> JsonReport {
    let Post {
        time,
        branch,
        start_point,
        testbed,
        hash,
        results,
        mut iterations,
        thresholds,
    } = post;
    iterations.insert(0, results);
    let start_time = at(time);
    let end_time = DateTime::try_from(start_time.timestamp() + 60).expect("Failed to end the run");
    let body = serde_json::json!({
        "branch": branch,
        "start_point": start_point,
        "testbed": testbed,
        "hash": hash,
        "start_time": start_time,
        "end_time": end_time,
        "results": iterations,
        "bmf_version": 1,
        "thresholds": thresholds,
        "settings": { "adapter": "json" },
    });
    let resp = server
        .client
        .post(server.api_url(&format!("/v0/projects/{}/reports", fixture.slug)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&fixture.token),
        )
        .json(&body)
        .send()
        .await
        .expect("Request failed");
    let status = resp.status();
    let text = resp.text().await.expect("Failed to read the response");
    assert_eq!(status, StatusCode::CREATED, "POST report at {time}: {text}");
    serde_json::from_str(&text).expect("Failed to parse the report")
}

fn branch(report: &JsonReport) -> BranchUuid {
    report.branch.uuid
}

fn testbed(report: &JsonReport) -> TestbedUuid {
    report.testbed.uuid
}

fn benchmark(report: &JsonReport, name: &str) -> BenchmarkUuid {
    report
        .results
        .as_ref()
        .expect("results")
        .iter()
        .flatten()
        .find(|result| result.benchmark.name.as_ref() == name)
        .map(|result| result.benchmark.uuid)
        .expect("the report has the benchmark")
}

fn measure(report: &JsonReport, slug: &str) -> MeasureUuid {
    report
        .results
        .as_ref()
        .expect("results")
        .iter()
        .flatten()
        .flat_map(|result| result.measures.iter())
        .find(|measure| measure.measure.slug.to_string() == slug)
        .map(|measure| measure.measure.uuid)
        .expect("the report has the measure")
}

fn list<T: ToString>(items: &[T]) -> String {
    items
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(",")
}

/// The boxes of a plot query, spelled as its query string.
#[derive(Clone, Default)]
struct Query {
    branches: Vec<BranchUuid>,
    testbeds: Vec<TestbedUuid>,
    benchmarks: Vec<BenchmarkUuid>,
    measures: Vec<MeasureUuid>,
    heads: Option<String>,
    specs: Option<String>,
    metrics: Option<Vec<&'static str>>,
    parameters: Option<&'static str>,
    formulas: Option<serde_json::Value>,
    start_time: Option<&'static str>,
    end_time: Option<&'static str>,
}

impl Query {
    fn pairs(&self) -> Vec<(&'static str, String)> {
        let mut pairs = vec![
            ("branches", list(&self.branches)),
            ("testbeds", list(&self.testbeds)),
            ("benchmarks", list(&self.benchmarks)),
        ];
        if !self.measures.is_empty() {
            pairs.push(("measures", list(&self.measures)));
        }
        if let Some(formulas) = &self.formulas {
            let formulas = formulas.as_array().expect("a list of formulas");
            pairs.push(("formulas", to_urlencoded_element_list(formulas)));
        }
        if let Some(heads) = &self.heads {
            pairs.push(("heads", heads.clone()));
        }
        if let Some(specs) = &self.specs {
            pairs.push(("specs", specs.clone()));
        }
        if let Some(metrics) = &self.metrics {
            pairs.push(("metrics", metrics.join(",")));
        }
        if let Some(parameters) = self.parameters {
            pairs.push(("parameters", parameters.to_owned()));
        }
        if let Some(start_time) = self.start_time {
            pairs.push(("start_time", millis(start_time).to_string()));
        }
        if let Some(end_time) = self.end_time {
            pairs.push(("end_time", millis(end_time).to_string()));
        }
        pairs
    }
}

async fn try_console_perf(
    server: &TestServer,
    project: &ProjectSlug,
    query: &Query,
    token: Option<&str>,
) -> (StatusCode, String) {
    let mut request = server
        .client
        .get(server.api_url(&format!("/v0/console/projects/{project}/perf")))
        .query(&query.pairs());
    if let Some(token) = token {
        request = request.header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(token),
        );
    }
    let resp = request.send().await.expect("Request failed");
    let status = resp.status();
    (
        status,
        resp.text().await.expect("Failed to read the response"),
    )
}

async fn console_perf(server: &TestServer, fixture: &Fixture, query: &Query) -> JsonConsolePerf {
    let (status, text) = try_console_perf(server, &fixture.slug, query, Some(&fixture.token)).await;
    assert_eq!(status, StatusCode::OK, "GET console perf: {text}");
    serde_json::from_str(&text).expect("Failed to parse the console perf")
}

/// A line as its key names it: a calculated line by its expression, and one that reads more than
/// one metric name with none.
fn name(perf: &JsonConsolePerf, line: &JsonConsolePerfLine) -> String {
    let mut name = format!(
        "{} {} {} {} {}",
        perf.branches[line.branch as usize].name,
        perf.testbeds[line.testbed as usize].name,
        perf.benchmarks[line.benchmark as usize].name,
        perf.variants[line.variant as usize].parameters,
        line.measure.map_or_else(
            || perf.formulas[line.formula as usize].expression.clone(),
            |measure| perf.measures[measure as usize].name.to_string()
        ),
    );
    if let Some(metric) = &line.metric {
        name.push(' ');
        name.push_str(metric.as_ref());
    }
    name
}

fn names(perf: &JsonConsolePerf) -> Vec<String> {
    perf.lines.iter().map(|line| name(perf, line)).collect()
}

fn x(perf: &JsonConsolePerf) -> Vec<i64> {
    perf.points.x.iter().copied().map(i64::from).collect()
}

fn latency(value: f64) -> serde_json::Value {
    serde_json::json!({ "latency": { "value": value } })
}

/// Two variants of `alpha`, the larger one missing from the middle report.
async fn two_variants(server: &TestServer, fixture: &Fixture) -> Vec<JsonReport> {
    let mut reports = Vec::new();
    for (time, small, large) in [
        ("2024-02-10T00:00:00Z", 100.0, Some(200.0)),
        ("2024-02-15T00:00:00Z", 101.0, None),
        ("2024-02-20T00:00:00Z", 102.0, Some(202.0)),
    ] {
        let mut variants = vec![variant(
            "alpha",
            serde_json::json!({ "size": 2 }),
            latency(small),
        )];
        if let Some(large) = large {
            variants.push(variant(
                "alpha",
                serde_json::json!({ "size": 10 }),
                latency(large),
            ));
        }
        reports.push(post(server, fixture, Post::main(time, results(&variants))).await);
    }
    reports
}

fn alpha_latency(report: &JsonReport) -> Query {
    Query {
        branches: vec![branch(report)],
        testbeds: vec![testbed(report)],
        benchmarks: vec![benchmark(report, "alpha")],
        measures: vec![measure(report, "latency")],
        metrics: Some(vec!["value"]),
        ..Query::default()
    }
}

// Kills: points that are not shared across lines, a missing point that is
// dropped instead of drawn as null, and a report table out of step with x.
#[tokio::test]
async fn console_perf_columns_share_one_x() {
    let server = TestServer::new_at(at(NOW)).await;
    let fixture = fixture(&server, "columns").await;
    let reports = two_variants(&server, &fixture).await;

    let perf = console_perf(
        &server,
        &fixture,
        &Query {
            start_time: Some("2024-02-01T00:00:00Z"),
            ..alpha_latency(&reports[0])
        },
    )
    .await;

    assert_eq!(perf.total, 2);
    assert_eq!(
        names(&perf),
        vec![
            r#"main localhost alpha {"size":2} Latency value"#,
            r#"main localhost alpha {"size":10} Latency value"#,
        ]
    );
    assert_eq!(
        x(&perf),
        vec![
            millis("2024-02-10T00:00:00Z"),
            millis("2024-02-15T00:00:00Z"),
            millis("2024-02-20T00:00:00Z"),
        ]
    );
    assert_eq!(perf.points.report, vec![0, 1, 2]);
    assert!(perf.points.iteration.is_none());
    assert_eq!(
        perf.reports
            .iter()
            .map(|report| report.uuid)
            .collect::<Vec<_>>(),
        reports.iter().map(|report| report.uuid).collect::<Vec<_>>()
    );
    assert_eq!(
        perf.lines[0].series.y,
        vec![Some(100.0), Some(101.0), Some(102.0)]
    );
    assert_eq!(perf.lines[1].series.y, vec![Some(200.0), None, Some(202.0)]);
    assert_eq!(
        i64::from(perf.window.start_time),
        millis("2024-02-01T00:00:00Z")
    );
    assert_eq!(i64::from(perf.window.end_time), millis(NOW));
    assert!(!perf.window.clamped);
}

// Kills: lines ordered by name instead of the boxes' order, a nesting other than
// branch, testbed, benchmark, variant, measure, metric, and lines with no point
// left out of the product.
#[tokio::test]
async fn console_perf_lines_follow_the_boxes() {
    let server = TestServer::new_at(at(NOW)).await;
    let fixture = fixture(&server, "order").await;
    let payload = results(&[
        variant(
            "alpha",
            serde_json::json!({ "size": 2 }),
            serde_json::json!({ "latency": { "value": 1.0, "p99": 2.0 }, "throughput": { "value": 3.0 } }),
        ),
        variant(
            "alpha",
            serde_json::json!({ "size": 10 }),
            serde_json::json!({ "latency": { "value": 1.0, "p99": 2.0 }, "throughput": { "value": 3.0 } }),
        ),
        variant(
            "beta",
            serde_json::json!({ "size": 1 }),
            serde_json::json!({ "latency": { "value": 1.0, "p99": 2.0 }, "throughput": { "value": 3.0 } }),
        ),
    ]);
    let main = post(
        &server,
        &fixture,
        Post::main("2024-02-10T00:00:00Z", payload.clone()),
    )
    .await;
    let elsewhere = post(
        &server,
        &fixture,
        Post {
            testbed: "elsewhere",
            ..Post::main("2024-02-11T00:00:00Z", payload.clone())
        },
    )
    .await;
    let feature = post(
        &server,
        &fixture,
        Post {
            branch: "feature",
            ..Post::main("2024-02-12T00:00:00Z", payload)
        },
    )
    .await;

    let perf = console_perf(
        &server,
        &fixture,
        &Query {
            branches: vec![branch(&feature), branch(&main)],
            testbeds: vec![testbed(&elsewhere), testbed(&main)],
            benchmarks: vec![benchmark(&main, "beta"), benchmark(&main, "alpha")],
            measures: vec![measure(&main, "throughput"), measure(&main, "latency")],
            metrics: Some(vec!["value", "p99"]),
            start_time: Some("2024-02-01T00:00:00Z"),
            ..Query::default()
        },
    )
    .await;

    // 2 branches, 2 testbeds, 3 variants, 2 measures, and 2 metric names.
    assert_eq!(perf.total, 48);
    assert_eq!(perf.lines.len(), 48);
    assert_eq!(
        names(&perf)[..13].to_vec(),
        vec![
            r#"feature elsewhere beta {"size":1} Throughput value"#,
            r#"feature elsewhere beta {"size":1} Throughput p99"#,
            r#"feature elsewhere beta {"size":1} Latency value"#,
            r#"feature elsewhere beta {"size":1} Latency p99"#,
            r#"feature elsewhere alpha {"size":2} Throughput value"#,
            r#"feature elsewhere alpha {"size":2} Throughput p99"#,
            r#"feature elsewhere alpha {"size":2} Latency value"#,
            r#"feature elsewhere alpha {"size":2} Latency p99"#,
            r#"feature elsewhere alpha {"size":10} Throughput value"#,
            r#"feature elsewhere alpha {"size":10} Throughput p99"#,
            r#"feature elsewhere alpha {"size":10} Latency value"#,
            r#"feature elsewhere alpha {"size":10} Latency p99"#,
            r#"feature localhost beta {"size":1} Throughput value"#,
        ]
    );
    assert_eq!(
        names(&perf)[47],
        r#"main localhost alpha {"size":10} Latency p99"#
    );
    assert!(
        perf.lines[0].series.y.iter().all(Option::is_none),
        "nothing ran on feature at elsewhere"
    );
    let feature_here = perf
        .lines
        .iter()
        .find(|line| name(&perf, line) == r#"feature localhost beta {"size":1} Latency p99"#)
        .expect("the line");
    assert!(feature_here.series.y.contains(&Some(2.0)));

    // The boxes' order wins whichever way the measures were created.
    let reversed = console_perf(
        &server,
        &fixture,
        &Query {
            branches: vec![branch(&main)],
            testbeds: vec![testbed(&main)],
            benchmarks: vec![benchmark(&main, "beta")],
            measures: vec![measure(&main, "latency"), measure(&main, "throughput")],
            metrics: Some(vec!["value"]),
            start_time: Some("2024-02-01T00:00:00Z"),
            ..Query::default()
        },
    )
    .await;
    assert_eq!(
        names(&reversed),
        vec![
            r#"main localhost beta {"size":1} Latency value"#,
            r#"main localhost beta {"size":1} Throughput value"#,
        ]
    );
}

// Kills: no line cap, a total that counts what was drawn rather than the
// product of the boxes, and a cut that is not in the boxes' order.
#[tokio::test]
async fn console_perf_cap_counts_the_product() {
    let server = TestServer::new_at(at(NOW)).await;
    let fixture = fixture(&server, "cap").await;
    // Seven names do not divide the cap, so the cut falls inside a variant.
    let names_of = ["value", "p1", "p2", "p3", "p4", "p5", "p6"];
    let measures = serde_json::json!({
        "latency": names_of.iter().map(|name| ((*name).to_owned(), serde_json::json!(1.0))).collect::<serde_json::Map<_, _>>(),
    });
    let variants = (0..11)
        .map(|index| {
            variant(
                "wide",
                serde_json::json!({ "index": index }),
                measures.clone(),
            )
        })
        .collect::<Vec<_>>();
    let report = post(
        &server,
        &fixture,
        Post::main("2024-02-10T00:00:00Z", results(&variants)),
    )
    .await;

    let perf = console_perf(
        &server,
        &fixture,
        &Query {
            branches: vec![branch(&report)],
            testbeds: vec![testbed(&report)],
            benchmarks: vec![benchmark(&report, "wide")],
            measures: vec![measure(&report, "latency")],
            metrics: Some(names_of.to_vec()),
            start_time: Some("2024-02-01T00:00:00Z"),
            ..Query::default()
        },
    )
    .await;

    assert_eq!(perf.total, 77, "11 variants by 7 metric names");
    assert_eq!(perf.lines.len(), MAX_CONSOLE_PLOT_LINES);
    assert_eq!(
        names(&perf).last().map(String::as_str),
        Some(r#"main localhost wide {"index":9} Latency value"#)
    );
    assert_eq!(
        perf.lines.last().map(|line| line.series.y.clone()),
        Some(vec![Some(1.0)]),
        "the series the cut falls inside is read"
    );
}

/// Give a benchmark `count` more variants, `{"commit":n}`, that each reported a latency in `report`.
fn grow_variants(server: &TestServer, report: &JsonReport, benchmark: BenchmarkUuid, count: usize) {
    let uuid = "printf('00000000-0000-4000-8000-%012x', n)";
    let mut conn = server.db_conn();
    for sql in [
        format!(
            "WITH RECURSIVE commits(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM commits WHERE n < {count})
            INSERT INTO variant (uuid, benchmark_id, parameters, created, modified)
            SELECT {uuid}, benchmark.id, jsonb(printf('{{\"commit\":%d}}', n)), 0, 0
            FROM commits, benchmark WHERE benchmark.uuid = '{benchmark}'"
        ),
        format!(
            "INSERT INTO report_benchmark (uuid, report_id, iteration, benchmark_id, variant_id)
            SELECT variant.uuid, report.id, 0, variant.benchmark_id, variant.id
            FROM variant JOIN benchmark ON benchmark.id = variant.benchmark_id, report
            WHERE benchmark.uuid = '{benchmark}' AND report.uuid = '{report}'
                AND variant.uuid LIKE '00000000-0000-4000-8000-%'",
            report = report.uuid,
        ),
        format!(
            "INSERT INTO metric (uuid, report_benchmark_id, measure_id, name, value)
            SELECT report_benchmark.uuid, report_benchmark.id, measure.id, 'value', 1.0
            FROM report_benchmark, measure
            WHERE report_benchmark.uuid LIKE '00000000-0000-4000-8000-%'
                AND measure.uuid = '{measure}'",
            measure = measure(report, "latency"),
        ),
    ] {
        diesel::sql_query(sql)
            .execute(&mut conn)
            .expect("Failed to grow the variants");
    }
}

// Kills: lines looked for among every variant a benchmark ever had, which SQLite
// refuses past its 32,766 bound values, or among only its first, which leaves out
// the one that still reports.
#[tokio::test]
async fn console_perf_absent_metrics_draw_the_variants_that_report() {
    let server = TestServer::new_at(at(NOW)).await;
    let fixture = fixture(&server, "commits").await;
    let of_size = |size: u32| {
        results(&[variant(
            "alpha",
            serde_json::json!({ "size": size }),
            latency(f64::from(size)),
        )])
    };
    let old = post(
        &server,
        &fixture,
        Post::main("2024-01-01T00:00:00Z", of_size(1)),
    )
    .await;
    grow_variants(&server, &old, benchmark(&old, "alpha"), 33_000);
    post(
        &server,
        &fixture,
        Post::main("2024-02-20T00:00:00Z", of_size(2)),
    )
    .await;

    for parameters in [None, Some("%7B%22size%22%3A2%7D"), Some("%7B%7D")] {
        let query = Query {
            metrics: None,
            parameters,
            start_time: Some("2024-02-01T00:00:00Z"),
            ..alpha_latency(&old)
        };
        let (status, text) =
            try_console_perf(&server, &fixture.slug, &query, Some(&fixture.token)).await;
        assert_eq!(status, StatusCode::OK, "{parameters:?}: {text}");
        let perf: JsonConsolePerf = serde_json::from_str(&text).expect("Failed to parse");
        assert_eq!(
            names(&perf),
            vec![r#"main localhost alpha {"size":2} Latency value"#],
            "{parameters:?}"
        );
        assert_eq!(perf.total, 1, "{parameters:?}");
        assert!(
            !text.contains(r#""more""#),
            "every line was counted: {text}"
        );
    }
}

// Kills: a count of a benchmark's variants with no limit, and one that stops
// without a sign.
#[tokio::test]
async fn console_perf_total_stops_at_the_variants_one_request_reads() {
    const READ: u32 = 1 << 16;
    let server = TestServer::new_at(at(NOW)).await;
    let fixture = fixture(&server, "manyvariants").await;
    let report = post(
        &server,
        &fixture,
        Post::main(
            "2024-02-20T00:00:00Z",
            results(&[variant(
                "alpha",
                serde_json::json!({ "size": 1 }),
                latency(1.0),
            )]),
        ),
    )
    .await;
    grow_variants(&server, &report, benchmark(&report, "alpha"), 66_000);

    let (status, text) = try_console_perf(
        &server,
        &fixture.slug,
        &alpha_latency(&report),
        Some(&fixture.token),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let json: serde_json::Value = serde_json::from_str(&text).expect("Failed to parse");
    assert_eq!(
        json["total"],
        READ - 1,
        "the empty variant every benchmark is born with never reported"
    );
    assert_eq!(json["more"], true);
    assert_eq!(
        json["lines"].as_array().map(Vec::len),
        Some(MAX_CONSOLE_PLOT_LINES)
    );
}

/// Give a report's first result `count` more iterations, each a `value` of its own number.
fn grow_iterations(server: &TestServer, report: &JsonReport, count: u32) {
    let mut conn = server.db_conn();
    for sql in [
        format!(
            "WITH RECURSIVE ran(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM ran WHERE n < {count})
            INSERT INTO report_benchmark (uuid, report_id, iteration, benchmark_id, variant_id)
            SELECT printf('00000000-0000-4000-8000-%012x', n), first.report_id, n,
                first.benchmark_id, first.variant_id
            FROM (
                SELECT report_benchmark.* FROM report_benchmark
                JOIN report ON report.id = report_benchmark.report_id
                WHERE report.uuid = '{report}' ORDER BY report_benchmark.id LIMIT 1
            ) AS first, ran",
            report = report.uuid,
        ),
        format!(
            "INSERT INTO metric (uuid, report_benchmark_id, measure_id, name, value)
            SELECT report_benchmark.uuid, report_benchmark.id, measure.id, 'value',
                report_benchmark.iteration
            FROM report_benchmark, measure
            WHERE report_benchmark.uuid LIKE '00000000-0000-4000-8000-%'
                AND measure.uuid = '{measure}'",
            measure = measure(report, "latency"),
        ),
    ] {
        diesel::sql_query(sql)
            .execute(&mut conn)
            .expect("Failed to grow the iterations");
    }
}

// Kills: columns as long as every point the project stores, a cut that is not said or that is
// said as the three months of an unauthenticated window, one that keeps the oldest points, one
// that leaves a quiet line with none, and one that differs from one request to the next.
#[tokio::test]
async fn console_perf_points_stop_at_what_one_request_holds() {
    /// 2^21 values over 64 lines.
    const POINTS: usize = 1 << 15;
    const ITERATIONS: u32 = 33_000;
    let server = TestServer::new_at(at(NOW)).await;
    let fixture = fixture(&server, "points").await;
    let size = |size: u32, value: f64| {
        variant("alpha", serde_json::json!({ "size": size }), latency(value))
    };
    let quiet = post(
        &server,
        &fixture,
        Post::main("2024-02-10T00:00:00Z", results(&[size(2, 1.0)])),
    )
    .await;
    let busy = post(
        &server,
        &fixture,
        Post::main("2024-02-20T00:00:00Z", results(&[size(10, 0.0)])),
    )
    .await;
    grow_iterations(&server, &busy, ITERATIONS);

    let names_of = [
        "value", "p1", "p2", "p3", "p4", "p5", "p6", "p7", "p8", "p9", "p10", "p11", "p12", "p13",
        "p14", "p15", "p16", "p17", "p18", "p19", "p20", "p21", "p22", "p23", "p24", "p25", "p26",
        "p27", "p28", "p29", "p30", "p31",
    ];
    let query = Query {
        metrics: Some(names_of.to_vec()),
        start_time: Some("2024-02-01T00:00:00Z"),
        ..alpha_latency(&quiet)
    };
    let (status, text) =
        try_console_perf(&server, &fixture.slug, &query, Some(&fixture.token)).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let json: serde_json::Value = serde_json::from_str(&text).expect("Failed to parse");
    assert_eq!(json["window"]["cut"], true);
    assert_eq!(json["window"]["clamped"], false);

    let perf: JsonConsolePerf = serde_json::from_str(&text).expect("Failed to parse");
    assert_eq!(perf.lines.len(), MAX_CONSOLE_PLOT_LINES);
    assert_eq!(perf.points.x.len(), POINTS);
    let drawn = |name_of: &str| {
        perf.lines
            .iter()
            .find(|line| name(&perf, line) == name_of)
            .expect("the line is drawn")
            .series
            .y
            .iter()
            .copied()
            .flatten()
            .collect::<Vec<_>>()
    };
    assert_eq!(
        drawn(r#"main localhost alpha {"size":2} Latency value"#),
        vec![1.0],
        "the quiet line keeps its point"
    );
    let newest = drawn(r#"main localhost alpha {"size":10} Latency value"#);
    assert_eq!(newest.len(), POINTS - 1);
    assert_eq!(newest.last(), Some(&f64::from(ITERATIONS)));

    let (_, again) = try_console_perf(&server, &fixture.slug, &query, Some(&fixture.token)).await;
    assert_eq!(text, again);
}

// Kills: an absent metrics box that draws only `value`, names that do not come
// from the window or from the query's branches, testbeds, and variants, and a
// measure drawn with a name only another measure reports.
#[tokio::test]
async fn console_perf_absent_metrics_draw_every_name() {
    let server = TestServer::new_at(at(NOW)).await;
    let fixture = fixture(&server, "names").await;
    post(
        &server,
        &fixture,
        Post::main(
            "2024-01-10T00:00:00Z",
            results(&[variant(
                "alpha",
                serde_json::json!({ "size": 2 }),
                serde_json::json!({ "latency": { "value": 1.0 }, "throughput": { "value": 3.0, "p50": 4.0 } }),
            )]),
        ),
    )
    .await;
    let report = post(
        &server,
        &fixture,
        Post::main(
            "2024-02-10T00:00:00Z",
            results(&[variant(
                "alpha",
                serde_json::json!({ "size": 2 }),
                serde_json::json!({ "latency": { "value": 1.0, "p99": 2.0 }, "throughput": { "value": 3.0 } }),
            )]),
        ),
    )
    .await;
    // Names that only runs outside the query report.
    for (post_with, payload) in [
        (
            Post {
                branch: "feature",
                ..Post::main("2024-02-11T00:00:00Z", String::new())
            },
            variant(
                "alpha",
                serde_json::json!({ "size": 2 }),
                serde_json::json!({ "latency": { "value": 1.0, "p90": 2.0 } }),
            ),
        ),
        (
            Post {
                testbed: "elsewhere",
                ..Post::main("2024-02-12T00:00:00Z", String::new())
            },
            variant(
                "alpha",
                serde_json::json!({ "size": 2 }),
                serde_json::json!({ "latency": { "value": 1.0, "p95": 2.0 } }),
            ),
        ),
        (
            Post::main("2024-02-13T00:00:00Z", String::new()),
            variant(
                "beta",
                serde_json::json!({ "size": 2 }),
                serde_json::json!({ "latency": { "value": 1.0, "p75": 2.0 } }),
            ),
        ),
        (
            Post::main("2024-02-25T00:00:00Z", String::new()),
            variant(
                "alpha",
                serde_json::json!({ "size": 2 }),
                serde_json::json!({ "throughput": { "value": 3.0, "p25": 4.0 } }),
            ),
        ),
    ] {
        post(
            &server,
            &fixture,
            Post {
                results: results(&[payload]),
                ..post_with
            },
        )
        .await;
    }

    let perf = console_perf(
        &server,
        &fixture,
        &Query {
            metrics: None,
            measures: vec![measure(&report, "latency"), measure(&report, "throughput")],
            start_time: Some("2024-02-01T00:00:00Z"),
            end_time: Some("2024-02-20T00:00:00Z"),
            ..alpha_latency(&report)
        },
    )
    .await;

    assert_eq!(perf.total, 3);
    assert_eq!(
        names(&perf),
        vec![
            r#"main localhost alpha {"size":2} Latency p99"#,
            r#"main localhost alpha {"size":2} Latency value"#,
            r#"main localhost alpha {"size":2} Throughput value"#,
        ]
    );
    assert_eq!(perf.lines[2].series.y, vec![Some(3.0)]);
}

// Kills: names gathered only from the series that are read, which undercounts
// the total when a name first appears past the drawn lines, and names gathered
// per measure, which draws a name for every variant when one reported it.
#[tokio::test]
async fn console_perf_absent_metrics_count_names_past_the_cap() {
    let server = TestServer::new_at(at(NOW)).await;
    let fixture = fixture(&server, "pastcap").await;
    let variants = (0..71)
        .map(|index| {
            let measures = if index == 70 {
                serde_json::json!({ "latency": { "value": 1.0, "p99": 2.0 } })
            } else {
                latency(1.0)
            };
            variant("wide", serde_json::json!({ "index": index }), measures)
        })
        .collect::<Vec<_>>();
    let report = post(
        &server,
        &fixture,
        Post::main("2024-02-10T00:00:00Z", results(&variants)),
    )
    .await;

    let perf = console_perf(
        &server,
        &fixture,
        &Query {
            branches: vec![branch(&report)],
            testbeds: vec![testbed(&report)],
            benchmarks: vec![benchmark(&report, "wide")],
            measures: vec![measure(&report, "latency")],
            start_time: Some("2024-02-01T00:00:00Z"),
            ..Query::default()
        },
    )
    .await;

    assert_eq!(
        perf.total, 72,
        "71 variants with value, and p99 for the one that reported it"
    );
    assert_eq!(perf.lines.len(), MAX_CONSOLE_PLOT_LINES);
    assert_eq!(
        names(&perf)[..2].to_vec(),
        vec![
            r#"main localhost wide {"index":0} Latency value"#,
            r#"main localhost wide {"index":1} Latency value"#,
        ]
    );
}

// Kills: names gathered across the query's branches or testbeds, which draws an
// empty line on a branch or testbed that never reported the name.
#[tokio::test]
async fn console_perf_absent_metrics_are_per_series() {
    let server = TestServer::new_at(at(NOW)).await;
    let fixture = fixture(&server, "perseries").await;
    let size_2 = || serde_json::json!({ "size": 2 });
    let report = post(
        &server,
        &fixture,
        Post::main(
            "2024-02-10T00:00:00Z",
            results(&[variant(
                "alpha",
                size_2(),
                serde_json::json!({ "latency": { "value": 1.0, "p99": 2.0 } }),
            )]),
        ),
    )
    .await;
    let feature = post(
        &server,
        &fixture,
        Post {
            branch: "feature",
            ..Post::main(
                "2024-02-11T00:00:00Z",
                results(&[variant("alpha", size_2(), latency(1.0))]),
            )
        },
    )
    .await;
    let elsewhere = post(
        &server,
        &fixture,
        Post {
            testbed: "elsewhere",
            ..Post::main(
                "2024-02-12T00:00:00Z",
                results(&[variant("alpha", size_2(), latency(1.0))]),
            )
        },
    )
    .await;

    let perf = console_perf(
        &server,
        &fixture,
        &Query {
            branches: vec![branch(&report), branch(&feature)],
            testbeds: vec![testbed(&report), testbed(&elsewhere)],
            metrics: None,
            start_time: Some("2024-02-01T00:00:00Z"),
            ..alpha_latency(&report)
        },
    )
    .await;

    assert_eq!(perf.total, 4);
    assert_eq!(
        names(&perf),
        vec![
            r#"main localhost alpha {"size":2} Latency p99"#,
            r#"main localhost alpha {"size":2} Latency value"#,
            r#"main elsewhere alpha {"size":2} Latency value"#,
            r#"feature localhost alpha {"size":2} Latency value"#,
        ]
    );
}

// Kills: a series without its limits, baseline, or alert, and a model that is
// not referenced from its line.
#[tokio::test]
async fn console_perf_series_carry_limits_and_alerts() {
    let server = TestServer::new_at(at(NOW)).await;
    let fixture = fixture(&server, "limits").await;
    let thresholds = serde_json::json!({ "models": [{
        "measure": "latency",
        "metric": "value",
        "model": { "test": "percentage", "upper_boundary": 0.25 },
    }]});
    let mut last = None;
    for (time, value) in [
        ("2024-02-10T00:00:00Z", 200.0),
        ("2024-02-11T00:00:00Z", 200.0),
        ("2024-02-12T00:00:00Z", 200.0),
        ("2024-02-13T00:00:00Z", 260.0),
    ] {
        let payload = results(&[variant(
            "alpha",
            serde_json::json!({ "size": 10 }),
            serde_json::json!({ "latency": { "value": value }, "throughput": { "value": 3.0 } }),
        )]);
        last = Some(
            post(
                &server,
                &fixture,
                Post {
                    thresholds: Some(thresholds.clone()),
                    ..Post::main(time, payload)
                },
            )
            .await,
        );
    }
    let last = last.expect("a report");

    let perf = console_perf(
        &server,
        &fixture,
        &Query {
            measures: vec![measure(&last, "latency"), measure(&last, "throughput")],
            start_time: Some("2024-02-01T00:00:00Z"),
            ..alpha_latency(&last)
        },
    )
    .await;

    let checked = &perf.lines[0];
    assert_eq!(
        checked.series.y,
        vec![Some(200.0), Some(200.0), Some(200.0), Some(260.0)]
    );
    assert_eq!(
        checked.series.baseline,
        Some(vec![None, Some(200.0), Some(200.0), Some(200.0)])
    );
    assert_eq!(
        checked.series.upper,
        Some(vec![None, Some(250.0), Some(250.0), Some(250.0)])
    );
    assert!(checked.series.lower.is_none());
    let alert = last
        .alerts
        .as_ref()
        .and_then(|alerts| alerts.first())
        .expect("the spike alerted");
    assert_eq!(checked.series.alerts.len(), 1);
    assert_eq!(checked.series.alerts[0].index, 3);
    assert_eq!(checked.series.alerts[0].uuid, alert.uuid);
    assert!(matches!(
        checked.series.alerts[0].limit,
        BoundaryLimit::Upper
    ));
    assert!(matches!(
        checked.series.alerts[0].status,
        AlertStatus::Active
    ));
    let model = &perf.models[checked.model.expect("a threshold checked it") as usize];
    assert_eq!(model.threshold, alert.threshold.uuid);
    assert!(matches!(model.test, ModelTest::Percentage));
    assert_eq!(model.upper_boundary.map(f64::from), Some(0.25));

    let unchecked = &perf.lines[1];
    assert!(unchecked.model.is_none());
    assert!(unchecked.series.baseline.is_none());
    assert!(unchecked.series.upper.is_none());
    assert!(unchecked.series.alerts.is_empty());
    assert_eq!(perf.models.len(), 1);
}

// Kills: an end that does not bound the window, a default start other than four
// weeks before the end, and an unauthenticated window longer than three months
// that is drawn whole or is not echoed.
#[tokio::test]
async fn console_perf_window_and_clamp() {
    let server = TestServer::new_at(at(NOW)).await;
    let fixture = fixture(&server, "window").await;
    let old = post(
        &server,
        &fixture,
        Post::main(
            "2023-11-01T00:00:00Z",
            results(&[variant(
                "alpha",
                serde_json::json!({ "size": 2 }),
                latency(99.0),
            )]),
        ),
    )
    .await;
    two_variants(&server, &fixture).await;

    let ended = console_perf(
        &server,
        &fixture,
        &Query {
            end_time: Some("2024-02-15T00:01:00Z"),
            ..alpha_latency(&old)
        },
    )
    .await;
    assert_eq!(
        x(&ended),
        vec![
            millis("2024-02-10T00:00:00Z"),
            millis("2024-02-15T00:00:00Z"),
        ]
    );
    assert_eq!(
        i64::from(ended.window.start_time),
        millis("2024-01-18T00:01:00Z"),
        "four weeks before the end"
    );

    let long_ago = Query {
        start_time: Some("2023-10-01T00:00:00Z"),
        ..alpha_latency(&old)
    };
    let all = console_perf(&server, &fixture, &long_ago).await;
    assert!(!all.window.clamped);
    assert_eq!(x(&all).len(), 4);

    let (status, text) = try_console_perf(&server, &fixture.slug, &long_ago, None).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let clamped: JsonConsolePerf = serde_json::from_str(&text).expect("Failed to parse");
    assert!(clamped.window.clamped);
    assert_eq!(
        i64::from(clamped.window.start_time),
        millis("2023-11-30T00:00:00Z"),
        "92 days before its end, now"
    );
    assert_eq!(
        x(&clamped).len(),
        3,
        "the report from November is out of reach"
    );
}

// Kills: a start after the end that is served rather than refused, and an
// unauthenticated window wholly older than three months that is not drawn.
#[tokio::test]
async fn console_perf_window_edges() {
    let server = TestServer::new_at(at(NOW)).await;
    let fixture = fixture(&server, "edges").await;
    let old = post(
        &server,
        &fixture,
        Post::main(
            "2023-11-01T00:00:00Z",
            results(&[variant(
                "alpha",
                serde_json::json!({ "size": 2 }),
                latency(99.0),
            )]),
        ),
    )
    .await;

    let inverted = Query {
        start_time: Some("2024-02-20T00:00:00Z"),
        end_time: Some("2024-02-10T00:00:00Z"),
        ..alpha_latency(&old)
    };
    let (status, text) =
        try_console_perf(&server, &fixture.slug, &inverted, Some(&fixture.token)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{text}");

    let long_ago = Query {
        start_time: Some("2023-10-01T00:00:00Z"),
        end_time: Some("2023-11-15T00:00:00Z"),
        ..alpha_latency(&old)
    };
    let (status, text) = try_console_perf(&server, &fixture.slug, &long_ago, None).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let drawn: JsonConsolePerf = serde_json::from_str(&text).expect("Failed to parse");
    assert!(!drawn.window.clamped);
    assert_eq!(
        i64::from(drawn.window.start_time),
        millis("2023-10-01T00:00:00Z")
    );
    assert_eq!(
        i64::from(drawn.window.end_time),
        millis("2023-11-15T00:00:00Z")
    );
    assert_eq!(x(&drawn), vec![millis("2023-11-01T00:00:00Z")]);
}

// Kills: an unauthenticated window clamped by how far back it reaches rather
// than by its length, and a long one cut anywhere but the three months ending
// at its end.
#[tokio::test]
async fn console_perf_unauthenticated_window_by_length() {
    let server = TestServer::new_at(at(NOW)).await;
    let fixture = fixture(&server, "length").await;
    let mut reports = Vec::new();
    for time in [
        "2023-08-01T00:00:00Z",
        "2023-09-01T00:00:00Z",
        "2023-11-26T00:00:00Z",
        "2023-12-10T00:00:00Z",
    ] {
        let alpha = variant("alpha", serde_json::json!({ "size": 2 }), latency(99.0));
        reports.push(post(&server, &fixture, Post::main(time, results(&[alpha]))).await);
    }

    // 28 days, ending 70 days before now.
    let month = Query {
        start_time: Some("2023-11-24T00:00:00Z"),
        end_time: Some("2023-12-22T00:00:00Z"),
        ..alpha_latency(&reports[0])
    };
    let (status, text) = try_console_perf(&server, &fixture.slug, &month, None).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let whole: JsonConsolePerf = serde_json::from_str(&text).expect("Failed to parse");
    assert!(!whole.window.clamped);
    assert_eq!(
        i64::from(whole.window.start_time),
        millis("2023-11-24T00:00:00Z")
    );
    assert_eq!(
        x(&whole),
        vec![
            millis("2023-11-26T00:00:00Z"),
            millis("2023-12-10T00:00:00Z"),
        ]
    );

    // 120 days, ending 100 days before now.
    let long = Query {
        start_time: Some("2023-07-25T00:00:00Z"),
        end_time: Some("2023-11-22T00:00:00Z"),
        ..alpha_latency(&reports[0])
    };
    let (status, text) = try_console_perf(&server, &fixture.slug, &long, None).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let cut: JsonConsolePerf = serde_json::from_str(&text).expect("Failed to parse");
    assert!(cut.window.clamped);
    assert_eq!(
        i64::from(cut.window.start_time),
        millis("2023-08-22T00:00:00Z"),
        "92 days before its end"
    );
    assert_eq!(
        i64::from(cut.window.end_time),
        millis("2023-11-22T00:00:00Z")
    );
    assert_eq!(
        x(&cut),
        vec![millis("2023-09-01T00:00:00Z")],
        "the report from August is cut"
    );
}

// Kills: a box entry named twice that draws its lines twice or counts them twice.
#[tokio::test]
async fn console_perf_duplicate_boxes_draw_once() {
    let server = TestServer::new_at(at(NOW)).await;
    let fixture = fixture(&server, "duplicates").await;
    let reports = two_variants(&server, &fixture).await;
    let query = alpha_latency(&reports[0]);

    let perf = console_perf(
        &server,
        &fixture,
        &Query {
            branches: vec![query.branches[0], query.branches[0]],
            testbeds: vec![query.testbeds[0], query.testbeds[0]],
            benchmarks: vec![query.benchmarks[0], query.benchmarks[0]],
            measures: vec![query.measures[0], query.measures[0]],
            metrics: Some(vec!["value", "value"]),
            start_time: Some("2024-02-01T00:00:00Z"),
            ..Query::default()
        },
    )
    .await;

    assert_eq!(perf.total, 2);
    assert_eq!(
        names(&perf),
        vec![
            r#"main localhost alpha {"size":2} Latency value"#,
            r#"main localhost alpha {"size":10} Latency value"#,
        ]
    );
}

// Kills: a window that takes in the points or the metric names of a run which
// started before it and ended inside it.
#[tokio::test]
async fn console_perf_run_straddling_the_start_is_outside() {
    let server = TestServer::new_at(at(NOW)).await;
    let fixture = fixture(&server, "straddle").await;
    let reports = two_variants(&server, &fixture).await;
    post(
        &server,
        &fixture,
        Post::main(
            "2024-02-10T00:00:20Z",
            results(&[variant(
                "alpha",
                serde_json::json!({ "size": 2 }),
                serde_json::json!({ "latency": { "value": 1.0, "p99": 2.0 } }),
            )]),
        ),
    )
    .await;

    let perf = console_perf(
        &server,
        &fixture,
        &Query {
            metrics: None,
            start_time: Some("2024-02-10T00:00:30Z"),
            ..alpha_latency(&reports[0])
        },
    )
    .await;

    assert_eq!(
        x(&perf),
        vec![
            millis("2024-02-15T00:00:00Z"),
            millis("2024-02-20T00:00:00Z"),
        ]
    );
    assert_eq!(perf.total, 2, "no p99 line");
    assert_eq!(
        names(&perf),
        vec![
            r#"main localhost alpha {"size":2} Latency value"#,
            r#"main localhost alpha {"size":10} Latency value"#,
        ]
    );
}

// Kills: a head of another branch read under the branch the query names.
#[tokio::test]
async fn console_perf_head_of_another_branch_draws_nothing() {
    let server = TestServer::new_at(at(NOW)).await;
    let fixture = fixture(&server, "heads").await;
    let payload = || {
        results(&[variant(
            "alpha",
            serde_json::json!({ "size": 2 }),
            latency(1.0),
        )])
    };
    let main = post(
        &server,
        &fixture,
        Post::main("2024-02-10T00:00:00Z", payload()),
    )
    .await;
    let feature = post(
        &server,
        &fixture,
        Post {
            branch: "feature",
            ..Post::main("2024-02-11T00:00:00Z", payload())
        },
    )
    .await;
    let on_main = |head: &JsonReport| Query {
        heads: Some(head.branch.head.uuid.to_string()),
        start_time: Some("2024-02-01T00:00:00Z"),
        ..alpha_latency(&main)
    };

    let own = console_perf(&server, &fixture, &on_main(&main)).await;
    assert_eq!(x(&own), vec![millis("2024-02-10T00:00:00Z")]);

    let other = console_perf(&server, &fixture, &on_main(&feature)).await;
    assert_eq!(other.total, 0);
    assert!(other.lines.is_empty());
}

// Kills: a parameters filter that is ignored, or that counts unmatched variants
// in the product.
#[tokio::test]
async fn console_perf_parameters_filter_the_variants() {
    let server = TestServer::new_at(at(NOW)).await;
    let fixture = fixture(&server, "parameters").await;
    let reports = two_variants(&server, &fixture).await;

    let perf = console_perf(
        &server,
        &fixture,
        &Query {
            parameters: Some(r#"{"size":10}"#),
            start_time: Some("2024-02-01T00:00:00Z"),
            ..alpha_latency(&reports[0])
        },
    )
    .await;

    assert_eq!(perf.total, 1);
    assert_eq!(
        names(&perf),
        vec![r#"main localhost alpha {"size":10} Latency value"#]
    );
}

// Kills: a query that fails, rather than drops, a benchmark that does not exist,
// and a benchmark of another project read into this one.
#[tokio::test]
async fn console_perf_unknown_benchmark_is_dropped() {
    let server = TestServer::new_at(at(NOW)).await;
    let theirs = fixture(&server, "theirs").await;
    let fixture = fixture(&server, "unknown").await;
    let reports = two_variants(&server, &fixture).await;
    let their_reports = two_variants(&server, &theirs).await;
    let query = alpha_latency(&reports[0]);

    let perf = console_perf(
        &server,
        &fixture,
        &Query {
            benchmarks: vec![
                BenchmarkUuid::new(),
                benchmark(&their_reports[0], "alpha"),
                query.benchmarks[0],
            ],
            start_time: Some("2024-02-01T00:00:00Z"),
            ..query
        },
    )
    .await;

    assert_eq!(perf.total, 2);
    assert_eq!(perf.benchmarks.len(), 1);
}

// Kills: a private project served without `view`.
#[tokio::test]
async fn console_perf_private_project_needs_view() {
    let server = TestServer::new_at(at(NOW)).await;
    let fixture = fixture(&server, "private").await;
    let reports = two_variants(&server, &fixture).await;
    let mut conn = server.db_conn();
    diesel::update(schema::project::table.filter(schema::project::uuid.eq(fixture.uuid)))
        .set(schema::project::visibility.eq(Visibility::Private))
        .execute(&mut conn)
        .expect("Failed to make the project private");
    drop(conn);
    let query = alpha_latency(&reports[0]);

    let (status, _) = try_console_perf(&server, &fixture.slug, &query, None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, text) =
        try_console_perf(&server, &fixture.slug, &query, Some(&fixture.token)).await;
    assert_eq!(status, StatusCode::OK, "{text}");
}

// Kills: a line that follows the oldest threshold when a later one raised the
// alert, and limits taken from a threshold the line does not follow.
#[tokio::test]
async fn console_perf_alerted_threshold_wins() {
    let server = TestServer::new_at(at(NOW)).await;
    let fixture = fixture(&server, "two").await;
    // The bare threshold comes first and is looser than the filtered one.
    let thresholds = serde_json::json!({ "models": [
        {
            "measure": "latency",
            "metric": "value",
            "model": { "test": "percentage", "upper_boundary": 0.5 },
        },
        {
            "parameters": [{ "size": 10 }],
            "measure": "latency",
            "metric": "value",
            "model": { "test": "percentage", "upper_boundary": 0.25 },
        },
    ]});
    let mut last = None;
    for (time, value) in [
        ("2024-02-10T00:00:00Z", 200.0),
        ("2024-02-11T00:00:00Z", 200.0),
        ("2024-02-12T00:00:00Z", 260.0),
    ] {
        let payload = results(&[variant(
            "alpha",
            serde_json::json!({ "size": 10 }),
            latency(value),
        )]);
        last = Some(
            post(
                &server,
                &fixture,
                Post {
                    thresholds: Some(thresholds.clone()),
                    ..Post::main(time, payload)
                },
            )
            .await,
        );
    }
    let last = last.expect("a report");

    let perf = console_perf(
        &server,
        &fixture,
        &Query {
            start_time: Some("2024-02-01T00:00:00Z"),
            ..alpha_latency(&last)
        },
    )
    .await;

    let line = &perf.lines[0];
    assert_eq!(
        line.series.upper,
        Some(vec![None, Some(250.0), Some(250.0)])
    );
    assert_eq!(line.series.alerts.len(), 1);
    let model = &perf.models[line.model.expect("checked") as usize];
    assert_eq!(model.upper_boundary.map(f64::from), Some(0.25));
}

// Kills: a pull request branch's line drawn with limits only on the branch's own run,
// because the runs it inherited from its start point carry the boundaries of the start
// point's threshold rather than its clone; inherited limits dropped where the start
// point's threshold used another model; and the start point's own alert drawn on it.
#[tokio::test]
async fn console_perf_pull_request_draws_its_start_points_limits() {
    let server = TestServer::new_at(at(NOW)).await;
    let fixture = fixture(&server, "pullrequest").await;
    let thresholds = |upper_boundary: f64| {
        serde_json::json!({ "models": [{
            "measure": "latency",
            "metric": "value",
            "model": { "test": "percentage", "upper_boundary": upper_boundary },
        }]})
    };
    let payload = |value: f64| {
        results(&[variant(
            "alpha",
            serde_json::json!({ "size": 10 }),
            latency(value),
        )])
    };
    // `main` changes its model after its second run and alerts on its last; the pull
    // request inherits all four runs and clones the newer model.
    let mut main_alerts = Vec::new();
    for (time, value, upper_boundary) in [
        ("2024-02-10T00:00:00Z", 200.0, 0.5),
        ("2024-02-11T00:00:00Z", 200.0, 0.5),
        ("2024-02-12T00:00:00Z", 200.0, 0.25),
        ("2024-02-13T00:00:00Z", 400.0, 0.25),
    ] {
        let report = post(
            &server,
            &fixture,
            Post {
                thresholds: Some(thresholds(upper_boundary)),
                ..Post::main(time, payload(value))
            },
        )
        .await;
        main_alerts.extend(report.alerts.into_iter().flatten());
    }
    assert_eq!(main_alerts.len(), 1, "main alerts on its last run");
    let pull_request = post(
        &server,
        &fixture,
        Post {
            branch: "feature",
            start_point: Some(serde_json::json!({
                "branch": "main",
                "clone_thresholds": true,
                "reset": true,
            })),
            ..Post::main("2024-02-14T00:00:00Z", payload(400.0))
        },
    )
    .await;
    let alerts = pull_request.alerts.as_ref().expect("the report's alerts");
    assert_eq!(alerts.len(), 1);
    let alert = &alerts[0];
    assert_ne!(alert.threshold.uuid, main_alerts[0].threshold.uuid);

    let perf = console_perf(
        &server,
        &fixture,
        &Query {
            start_time: Some("2024-02-01T00:00:00Z"),
            ..alpha_latency(&pull_request)
        },
    )
    .await;

    assert_eq!(
        names(&perf),
        vec![r#"feature localhost alpha {"size":10} Latency value"#]
    );
    let line = &perf.lines[0];
    assert_eq!(x(&perf).len(), 5, "the four inherited runs and its own");
    assert_eq!(
        line.series.upper,
        Some(vec![
            None,
            Some(300.0),
            Some(250.0),
            Some(250.0),
            Some(312.5)
        ]),
        "the start point's limits under both of its models"
    );
    assert_eq!(
        line.series
            .alerts
            .iter()
            .map(|point| (point.index, point.uuid))
            .collect::<Vec<_>>(),
        vec![(4, alert.uuid)],
        "main's alert on the fourth run is not the pull request's"
    );
    let model = &perf.models[line.model.expect("checked") as usize];
    assert_eq!(model.threshold, alert.threshold.uuid);
}

// Kills: a line that follows a threshold from an earlier point rather than the
// one that checked its latest point.
#[tokio::test]
async fn console_perf_line_follows_its_latest_threshold() {
    let server = TestServer::new_at(at(NOW)).await;
    let fixture = fixture(&server, "latest").await;
    let bare = serde_json::json!({ "models": [{
        "measure": "latency",
        "metric": "value",
        "model": { "test": "percentage", "upper_boundary": 0.5 },
    }]});
    // The second set replaces the first: the bare threshold stops checking.
    let filtered = serde_json::json!({
        "models": [{
            "parameters": [{ "size": 10 }],
            "measure": "latency",
            "metric": "value",
            "model": { "test": "percentage", "upper_boundary": 0.25 },
        }],
        "reset": true,
    });
    let mut last = None;
    for (time, thresholds) in [
        ("2024-02-10T00:00:00Z", &bare),
        ("2024-02-11T00:00:00Z", &bare),
        ("2024-02-12T00:00:00Z", &filtered),
        ("2024-02-13T00:00:00Z", &filtered),
    ] {
        let payload = results(&[variant(
            "alpha",
            serde_json::json!({ "size": 10 }),
            latency(200.0),
        )]);
        last = Some(
            post(
                &server,
                &fixture,
                Post {
                    thresholds: Some(thresholds.clone()),
                    ..Post::main(time, payload)
                },
            )
            .await,
        );
    }
    let last = last.expect("a report");

    let perf = console_perf(
        &server,
        &fixture,
        &Query {
            start_time: Some("2024-02-01T00:00:00Z"),
            ..alpha_latency(&last)
        },
    )
    .await;

    let line = &perf.lines[0];
    assert_eq!(
        line.series.upper,
        Some(vec![None, None, Some(250.0), Some(250.0)]),
        "the bare threshold's limit on the second point is not the line's"
    );
    let model = &perf.models[line.model.expect("checked") as usize];
    assert_eq!(model.upper_boundary.map(f64::from), Some(0.25));
}

// Kills: a line that follows the newest of the thresholds that checked its latest
// point quietly, rather than the oldest.
#[tokio::test]
async fn console_perf_quiet_thresholds_follow_the_oldest() {
    let server = TestServer::new_at(at(NOW)).await;
    let fixture = fixture(&server, "quiet").await;
    // The bare threshold is created first, so it is the oldest.
    let thresholds = serde_json::json!({ "models": [
        {
            "measure": "latency",
            "metric": "value",
            "model": { "test": "percentage", "upper_boundary": 0.5 },
        },
        {
            "parameters": [{ "size": 10 }],
            "measure": "latency",
            "metric": "value",
            "model": { "test": "percentage", "upper_boundary": 0.25 },
        },
    ]});
    let mut last = None;
    for time in [
        "2024-02-10T00:00:00Z",
        "2024-02-11T00:00:00Z",
        "2024-02-12T00:00:00Z",
    ] {
        let payload = results(&[variant(
            "alpha",
            serde_json::json!({ "size": 10 }),
            latency(200.0),
        )]);
        last = Some(
            post(
                &server,
                &fixture,
                Post {
                    thresholds: Some(thresholds.clone()),
                    ..Post::main(time, payload)
                },
            )
            .await,
        );
    }
    let last = last.expect("a report");

    let perf = console_perf(
        &server,
        &fixture,
        &Query {
            start_time: Some("2024-02-01T00:00:00Z"),
            ..alpha_latency(&last)
        },
    )
    .await;

    let line = &perf.lines[0];
    assert!(line.series.alerts.is_empty());
    assert_eq!(
        line.series.upper,
        Some(vec![None, Some(300.0), Some(300.0)])
    );
    let model = &perf.models[line.model.expect("checked") as usize];
    assert_eq!(model.upper_boundary.map(f64::from), Some(0.5));
}

// Kills: a line that draws runs on another spec of its testbed, names taken from
// runs on another spec, and a testbed entry that does not name its spec.
#[cfg(feature = "plus")]
#[tokio::test]
async fn console_perf_spec_draws_only_its_runs() {
    let server = TestServer::new_at(at(NOW)).await;
    let fixture = fixture(&server, "spec").await;
    let elsewhere = post(
        &server,
        &fixture,
        Post::main(
            "2024-02-10T00:00:00Z",
            results(&[variant(
                "alpha",
                serde_json::json!({ "size": 2 }),
                serde_json::json!({ "latency": { "value": 1.0, "p50": 2.0 } }),
            )]),
        ),
    )
    .await;
    let on_spec = post(
        &server,
        &fixture,
        Post::main(
            "2024-02-11T00:00:00Z",
            results(&[variant(
                "alpha",
                serde_json::json!({ "size": 2 }),
                serde_json::json!({ "latency": { "value": 3.0, "p90": 4.0 } }),
            )]),
        ),
    )
    .await;
    let spec = bencher_json::SpecUuid::new();
    let mut conn = server.db_conn();
    diesel::insert_into(schema::spec::table)
        .values((
            schema::spec::uuid.eq(&spec),
            schema::spec::name.eq("console-spec"),
            schema::spec::slug.eq("console-spec"),
            schema::spec::os.eq("linux"),
            schema::spec::architecture.eq("x86_64"),
            schema::spec::cpu.eq(4),
            schema::spec::memory.eq(0x0002_0000_0000i64),
            schema::spec::disk.eq(0x0005_0000_0000i64),
            schema::spec::network.eq(true),
            schema::spec::created.eq(at(NOW)),
            schema::spec::modified.eq(at(NOW)),
        ))
        .execute(&mut conn)
        .expect("Failed to insert the spec");
    let spec_id: i32 = schema::spec::table
        .filter(schema::spec::uuid.eq(&spec))
        .select(schema::spec::id)
        .first(&mut conn)
        .expect("Failed to read the spec");
    diesel::update(schema::report::table.filter(schema::report::uuid.eq(on_spec.uuid)))
        .set(schema::report::spec_id.eq(Some(spec_id)))
        .execute(&mut conn)
        .expect("Failed to put the run on the spec");
    drop(conn);

    let perf = console_perf(
        &server,
        &fixture,
        &Query {
            specs: Some(spec.to_string()),
            metrics: None,
            start_time: Some("2024-02-01T00:00:00Z"),
            ..alpha_latency(&elsewhere)
        },
    )
    .await;

    assert_eq!(
        names(&perf),
        vec![
            r#"main localhost alpha {"size":2} Latency p90"#,
            r#"main localhost alpha {"size":2} Latency value"#,
        ]
    );
    assert_eq!(x(&perf), vec![millis("2024-02-11T00:00:00Z")]);
    assert_eq!(perf.lines[1].series.y, vec![Some(3.0)]);
    assert_eq!(perf.testbeds[0].spec, Some(spec));

    // The same testbed with and without the spec: one table entry each.
    let query = alpha_latency(&elsewhere);
    let both = console_perf(
        &server,
        &fixture,
        &Query {
            testbeds: vec![query.testbeds[0], query.testbeds[0]],
            specs: Some(format!("{spec},")),
            start_time: Some("2024-02-01T00:00:00Z"),
            ..query
        },
    )
    .await;
    assert_eq!(
        both.testbeds
            .iter()
            .map(|testbed| testbed.spec)
            .collect::<Vec<_>>(),
        vec![Some(spec), None]
    );
    assert_eq!(both.lines[1].testbed, 1);
    assert_eq!(both.lines[1].series.y, vec![Some(1.0), Some(3.0)]);

    // With no metric names, each entry draws only the names of its own runs.
    let names_absent = console_perf(
        &server,
        &fixture,
        &Query {
            testbeds: vec![testbed(&elsewhere), testbed(&elsewhere)],
            specs: Some(format!("{spec},")),
            metrics: None,
            start_time: Some("2024-02-01T00:00:00Z"),
            ..alpha_latency(&elsewhere)
        },
    )
    .await;
    assert_eq!(
        names(&names_absent),
        vec![
            r#"main localhost alpha {"size":2} Latency p90"#,
            r#"main localhost alpha {"size":2} Latency value"#,
            r#"main localhost alpha {"size":2} Latency p50"#,
            r#"main localhost alpha {"size":2} Latency p90"#,
            r#"main localhost alpha {"size":2} Latency value"#,
        ]
    );

    // A formula reads the runs of the entry its line is on.
    let formula = console_perf(
        &server,
        &fixture,
        &Query {
            testbeds: vec![testbed(&elsewhere), testbed(&elsewhere)],
            specs: Some(format!("{spec},")),
            measures: Vec::new(),
            formulas: Some(serde_json::json!([{ "expression": "2 * latency", "units": "x" }])),
            start_time: Some("2024-02-01T00:00:00Z"),
            ..alpha_latency(&elsewhere)
        },
    )
    .await;
    assert_eq!(
        formula
            .lines
            .iter()
            .map(|line| (line.testbed, line.series.y.clone()))
            .collect::<Vec<_>>(),
        vec![(0, vec![None, Some(6.0)]), (1, vec![Some(2.0), Some(6.0)])]
    );
}

// Kills: a branch entry that names the branch's current head rather than the
// head its lines read, and one entry for a branch read at two heads.
#[tokio::test]
async fn console_perf_branches_name_the_head_each_line_reads() {
    let server = TestServer::new_at(at(NOW)).await;
    let fixture = fixture(&server, "headtable").await;
    let report = post(
        &server,
        &fixture,
        Post::main(
            "2024-02-10T00:00:00Z",
            results(&[variant(
                "alpha",
                serde_json::json!({ "size": 2 }),
                latency(1.0),
            )]),
        ),
    )
    .await;
    let old = report.branch.head.uuid;
    let mut conn = server.db_conn();
    let branch_id: i32 = schema::branch::table
        .filter(schema::branch::uuid.eq(report.branch.uuid))
        .select(schema::branch::id)
        .first(&mut conn)
        .expect("Failed to read the branch");
    let current = bencher_json::HeadUuid::new();
    diesel::insert_into(schema::head::table)
        .values((
            schema::head::uuid.eq(current),
            schema::head::branch_id.eq(branch_id),
            schema::head::created.eq(at(NOW)),
        ))
        .execute(&mut conn)
        .expect("Failed to add a head");
    let current_id: i32 = schema::head::table
        .filter(schema::head::uuid.eq(current))
        .select(schema::head::id)
        .first(&mut conn)
        .expect("Failed to read the head");
    diesel::update(schema::branch::table.filter(schema::branch::id.eq(branch_id)))
        .set(schema::branch::head_id.eq(current_id))
        .execute(&mut conn)
        .expect("Failed to move the branch to its new head");
    drop(conn);
    let query = alpha_latency(&report);

    let perf = console_perf(
        &server,
        &fixture,
        &Query {
            branches: vec![query.branches[0], query.branches[0]],
            heads: Some(format!("{old},")),
            start_time: Some("2024-02-01T00:00:00Z"),
            ..query
        },
    )
    .await;

    assert_eq!(
        perf.branches
            .iter()
            .map(|branch| branch.head)
            .collect::<Vec<_>>(),
        vec![old, current]
    );
    assert_eq!(
        perf.lines
            .iter()
            .map(|line| (line.branch, line.series.y.clone()))
            .collect::<Vec<_>>(),
        vec![(0, vec![Some(1.0)]), (1, vec![None])]
    );
}

/// The rows a changepoint on a plotted line points at.
#[cfg(feature = "plus")]
struct ChangepointLine {
    project: i32,
    head: i32,
    testbed: i32,
    benchmark: i32,
    variant: i32,
    measure: i32,
    threshold: i32,
    model: i32,
}

/// The rows of the line of `benchmark`'s one variant and latency in `report`, after a threshold
/// with a changepoint model watches its branch, testbed, and measure.
#[cfg(feature = "plus")]
async fn changepoint_line(
    server: &TestServer,
    fixture: &Fixture,
    report: &JsonReport,
    benchmark_name: &str,
) -> ChangepointLine {
    let resp = server
        .client
        .post(server.api_url(&format!("/v0/projects/{}/thresholds", fixture.slug)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&fixture.token),
        )
        .json(&serde_json::json!({
            "branch": branch(report).to_string(),
            "testbed": testbed(report).to_string(),
            "measure": measure(report, "latency").to_string(),
            "test": "t_test",
            "upper_boundary": 0.99,
            "changepoint_model": {
                "test": "changepoint",
                "max_sample_size": 50,
                "upper_boundary": 0.05,
                "significance": 0.001,
            },
        }))
        .send()
        .await
        .expect("Request failed");
    // A second benchmark on the same branch, testbed, and measure shares the threshold.
    assert!(
        matches!(resp.status(), StatusCode::CREATED | StatusCode::CONFLICT),
        "POST threshold: {}",
        resp.status()
    );
    let mut conn = server.db_conn();
    let project_id = schema::project::table
        .filter(schema::project::uuid.eq(fixture.uuid))
        .select(schema::project::id)
        .first::<i32>(&mut conn)
        .expect("Failed to read the project");
    let head_id = schema::head::table
        .filter(schema::head::uuid.eq(report.branch.head.uuid))
        .select(schema::head::id)
        .first::<i32>(&mut conn)
        .expect("Failed to read the head");
    let testbed_id = schema::testbed::table
        .filter(schema::testbed::uuid.eq(testbed(report)))
        .select(schema::testbed::id)
        .first::<i32>(&mut conn)
        .expect("Failed to read the testbed");
    let benchmark_id = schema::benchmark::table
        .filter(schema::benchmark::uuid.eq(benchmark(report, benchmark_name)))
        .select(schema::benchmark::id)
        .first::<i32>(&mut conn)
        .expect("Failed to read the benchmark");
    let variant_id = schema::variant::table
        .filter(schema::variant::benchmark_id.eq(benchmark_id))
        .filter(schema::variant::parameters.ne(ParameterSet::default()))
        .select(schema::variant::id)
        .first::<i32>(&mut conn)
        .expect("Failed to read the variant");
    let measure_id = schema::measure::table
        .filter(schema::measure::uuid.eq(measure(report, "latency")))
        .select(schema::measure::id)
        .first::<i32>(&mut conn)
        .expect("Failed to read the measure");
    let (threshold_id, model_id) = schema::threshold::table
        .filter(schema::threshold::testbed_id.eq(testbed_id))
        .filter(schema::threshold::measure_id.eq(measure_id))
        .select((
            schema::threshold::id,
            schema::threshold::changepoint_model_id,
        ))
        .first::<(i32, Option<i32>)>(&mut conn)
        .expect("Failed to read the threshold");
    ChangepointLine {
        project: project_id,
        head: head_id,
        testbed: testbed_id,
        benchmark: benchmark_id,
        variant: variant_id,
        measure: measure_id,
        threshold: threshold_id,
        model: model_id.expect("a changepoint model"),
    }
}

/// Insert a changepoint on the line at the version of `report`, read under `spec_id`, and give
/// its UUID and its version's number.
#[cfg(feature = "plus")]
fn insert_changepoint(
    server: &TestServer,
    line: &ChangepointLine,
    report: &JsonReport,
    spec_id: Option<i32>,
    state: ChangepointState,
    mean_before: f64,
) -> (ChangepointUuid, u32) {
    let uuid = ChangepointUuid::new();
    let mut conn = server.db_conn();
    let (version_id, number) = schema::report::table
        .inner_join(schema::version::table)
        .filter(schema::report::uuid.eq(report.uuid))
        .select((schema::version::id, schema::version::number))
        .first::<(i32, i32)>(&mut conn)
        .expect("Failed to read the version");
    diesel::insert_into(schema::changepoint::table)
        .values((
            schema::changepoint::uuid.eq(uuid),
            schema::changepoint::project_id.eq(line.project),
            schema::changepoint::head_id.eq(line.head),
            schema::changepoint::testbed_id.eq(line.testbed),
            schema::changepoint::spec_id.eq(spec_id),
            schema::changepoint::benchmark_id.eq(line.benchmark),
            schema::changepoint::variant_id.eq(line.variant),
            schema::changepoint::measure_id.eq(line.measure),
            schema::changepoint::metric.eq("value"),
            schema::changepoint::version_id.eq(version_id),
            schema::changepoint::threshold_id.eq(line.threshold),
            schema::changepoint::model_id.eq(line.model),
            schema::changepoint::mean_before.eq(mean_before),
            schema::changepoint::mean_after.eq(mean_before * 1.25),
            schema::changepoint::stddev_before.eq(2.0),
            schema::changepoint::stddev_after.eq(2.5),
            schema::changepoint::pvalue.eq(0.000_1),
            schema::changepoint::tstatistic.eq(Some(-21.5)),
            schema::changepoint::degrees_of_freedom.eq(98),
            schema::changepoint::status.eq(state),
            schema::changepoint::created.eq(at(NOW)),
            schema::changepoint::modified.eq(at(NOW)),
        ))
        .execute(&mut conn)
        .expect("Failed to insert a changepoint");
    (uuid, u32::try_from(number).expect("a version number"))
}

/// Each line's changepoints as their UUID, version, means, and status.
/// A changepoint's UUID, version number, means, and status.
#[cfg(feature = "plus")]
type Marked = (ChangepointUuid, u32, f64, f64, ChangepointStatus);

#[cfg(feature = "plus")]
fn changepoints_of(perf: &JsonConsolePerf) -> Vec<Vec<Marked>> {
    perf.lines
        .iter()
        .map(|line| {
            line.changepoints
                .iter()
                .map(|changepoint| {
                    (
                        changepoint.uuid,
                        changepoint.version.0,
                        changepoint.mean_before,
                        changepoint.mean_after,
                        changepoint.status,
                    )
                })
                .collect()
        })
        .collect()
}

// Kills: a changepoint left off its line or put on another line, a silenced, withdrawn, or
// candidate one drawn, one drawn on a version the line has no point at, inside the window or
// out of it, and changepoints out of version order.
#[cfg(feature = "plus")]
#[tokio::test]
async fn console_perf_lines_carry_their_changepoints() {
    let server = TestServer::new_at(at(NOW)).await;
    let fixture = fixture(&server, "changepoints").await;
    let mut reports = Vec::new();
    for (time, value, alpha) in [
        ("2024-01-20T00:00:00Z", 100.0, true),
        ("2024-02-10T00:00:00Z", 101.0, true),
        ("2024-02-12T00:00:00Z", 101.5, false),
        ("2024-02-15T00:00:00Z", 102.0, true),
        ("2024-02-20T00:00:00Z", 103.0, true),
    ] {
        let variants = [
            variant("alpha", serde_json::json!({ "size": 2 }), latency(value)),
            variant("beta", serde_json::json!({ "size": 2 }), latency(value)),
        ];
        let variants = if alpha { &variants[..] } else { &variants[1..] };
        reports.push(post(&server, &fixture, Post::main(time, results(variants))).await);
    }
    let last = reports.last().expect("a report");
    let alpha = changepoint_line(&server, &fixture, last, "alpha").await;
    let beta = changepoint_line(&server, &fixture, last, "beta").await;

    let (outside, second, beta_only, third, fourth) = (
        &reports[0],
        &reports[1],
        &reports[2],
        &reports[3],
        &reports[4],
    );
    // The first report is outside the window, so its version has no point on the line.
    insert_changepoint(
        &server,
        &alpha,
        outside,
        None,
        ChangepointState::Active,
        1.0,
    );
    // Inside the window, `alpha` has no point on the version only `beta` ran.
    insert_changepoint(
        &server,
        &alpha,
        beta_only,
        None,
        ChangepointState::Active,
        1.5,
    );
    let (active, three) =
        insert_changepoint(&server, &alpha, third, None, ChangepointState::Active, 3.0);
    let (dismissed, two) = insert_changepoint(
        &server,
        &alpha,
        second,
        None,
        ChangepointState::Dismissed,
        2.0,
    );
    for state in [
        ChangepointState::Silenced,
        ChangepointState::Withdrawn,
        ChangepointState::Candidate,
    ] {
        insert_changepoint(&server, &alpha, fourth, None, state, 4.0);
    }
    let (on_beta, four) =
        insert_changepoint(&server, &beta, fourth, None, ChangepointState::Active, 5.0);

    let perf = console_perf(
        &server,
        &fixture,
        &Query {
            benchmarks: vec![benchmark(last, "alpha"), benchmark(last, "beta")],
            start_time: Some("2024-02-01T00:00:00Z"),
            ..alpha_latency(last)
        },
    )
    .await;

    assert_eq!(
        changepoints_of(&perf),
        vec![
            vec![
                (dismissed, two, 2.0, 2.5, ChangepointStatus::Dismissed),
                (active, three, 3.0, 3.75, ChangepointStatus::Active),
            ],
            vec![(on_beta, four, 5.0, 6.25, ChangepointStatus::Active)],
        ]
    );
}

// Kills: a line read under a spec that draws a changepoint read under another spec or none, and a
// line read under every spec that draws only the changepoints read under none.
#[cfg(feature = "plus")]
#[tokio::test]
async fn console_perf_changepoints_follow_the_spec_a_line_reads() {
    let server = TestServer::new_at(at(NOW)).await;
    let fixture = fixture(&server, "changepointspec").await;
    let mut reports = Vec::new();
    for (time, value) in [("2024-02-10T00:00:00Z", 1.0), ("2024-02-11T00:00:00Z", 2.0)] {
        let variants = [variant(
            "alpha",
            serde_json::json!({ "size": 2 }),
            latency(value),
        )];
        reports.push(post(&server, &fixture, Post::main(time, results(&variants))).await);
    }
    let last = reports.last().expect("a report");
    let spec = bencher_json::SpecUuid::new();
    let mut conn = server.db_conn();
    diesel::insert_into(schema::spec::table)
        .values((
            schema::spec::uuid.eq(&spec),
            schema::spec::name.eq("changepoint-spec"),
            schema::spec::slug.eq("changepoint-spec"),
            schema::spec::os.eq("linux"),
            schema::spec::architecture.eq("x86_64"),
            schema::spec::cpu.eq(4),
            schema::spec::memory.eq(0x0002_0000_0000i64),
            schema::spec::disk.eq(0x0005_0000_0000i64),
            schema::spec::network.eq(true),
            schema::spec::created.eq(at(NOW)),
            schema::spec::modified.eq(at(NOW)),
        ))
        .execute(&mut conn)
        .expect("Failed to insert the spec");
    let spec_id: i32 = schema::spec::table
        .filter(schema::spec::uuid.eq(&spec))
        .select(schema::spec::id)
        .first(&mut conn)
        .expect("Failed to read the spec");
    diesel::update(schema::report::table.filter(schema::report::uuid.eq(last.uuid)))
        .set(schema::report::spec_id.eq(Some(spec_id)))
        .execute(&mut conn)
        .expect("Failed to put the run on the spec");
    drop(conn);
    let line = changepoint_line(&server, &fixture, last, "alpha").await;
    let first = reports.first().expect("a report");
    let (unspecified, _) =
        insert_changepoint(&server, &line, first, None, ChangepointState::Active, 1.0);
    let (on_spec, _) = insert_changepoint(
        &server,
        &line,
        last,
        Some(spec_id),
        ChangepointState::Active,
        2.0,
    );
    let (off_spec, _) =
        insert_changepoint(&server, &line, last, None, ChangepointState::Active, 3.0);

    let uuids = |perf: &JsonConsolePerf| {
        perf.lines
            .iter()
            .map(|line| {
                line.changepoints
                    .iter()
                    .map(|changepoint| changepoint.uuid)
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>()
    };
    let query = alpha_latency(last);
    let both = console_perf(
        &server,
        &fixture,
        &Query {
            testbeds: vec![query.testbeds[0], query.testbeds[0]],
            specs: Some(format!("{spec},")),
            start_time: Some("2024-02-01T00:00:00Z"),
            ..query
        },
    )
    .await;
    assert_eq!(
        uuids(&both),
        vec![vec![on_spec], vec![unspecified, on_spec, off_spec]]
    );
}

/// Each line by its name, with the UUIDs of its changepoints.
#[cfg(feature = "plus")]
fn changepoints_by_name(perf: &JsonConsolePerf) -> Vec<(String, Vec<ChangepointUuid>)> {
    perf.lines
        .iter()
        .map(|line| {
            (
                name(perf, line),
                line.changepoints
                    .iter()
                    .map(|changepoint| changepoint.uuid)
                    .collect(),
            )
        })
        .collect()
}

// Kills: a pull request branch's line that draws its start point's changepoints, on the versions
// it inherited from it.
#[cfg(feature = "plus")]
#[tokio::test]
async fn console_perf_changepoints_stay_on_their_head() {
    let server = TestServer::new_at(at(NOW)).await;
    let fixture = fixture(&server, "changepointhead").await;
    let payload = |value: f64| {
        results(&[variant(
            "alpha",
            serde_json::json!({ "size": 2 }),
            latency(value),
        )])
    };
    let mut main = Vec::new();
    for (time, value) in [("2024-02-10T00:00:00Z", 1.0), ("2024-02-11T00:00:00Z", 2.0)] {
        main.push(post(&server, &fixture, Post::main(time, payload(value))).await);
    }
    let pull_request = post(
        &server,
        &fixture,
        Post {
            branch: "feature",
            start_point: Some(serde_json::json!({
                "branch": "main",
                "clone_thresholds": true,
                "reset": true,
            })),
            ..Post::main("2024-02-12T00:00:00Z", payload(3.0))
        },
    )
    .await;
    let last = main.last().expect("a report");
    let line = changepoint_line(&server, &fixture, last, "alpha").await;
    let (on_main, _) =
        insert_changepoint(&server, &line, last, None, ChangepointState::Active, 2.0);

    let perf = console_perf(
        &server,
        &fixture,
        &Query {
            branches: vec![branch(last), branch(&pull_request)],
            start_time: Some("2024-02-01T00:00:00Z"),
            ..alpha_latency(last)
        },
    )
    .await;

    assert_eq!(x(&perf).len(), 3, "the pull request inherits main's runs");
    assert_eq!(
        changepoints_by_name(&perf),
        vec![
            (
                r#"main localhost alpha {"size":2} Latency value"#.to_owned(),
                vec![on_main]
            ),
            (
                r#"feature localhost alpha {"size":2} Latency value"#.to_owned(),
                Vec::new()
            ),
        ]
    );
}

// Kills: a changepoint found on one metric of a measure drawn on another metric's line.
#[cfg(feature = "plus")]
#[tokio::test]
async fn console_perf_changepoints_stay_on_their_metric() {
    let server = TestServer::new_at(at(NOW)).await;
    let fixture = fixture(&server, "changepointmetric").await;
    let mut reports = Vec::new();
    for (time, value) in [
        ("2024-02-10T00:00:00Z", 10.0),
        ("2024-02-11T00:00:00Z", 20.0),
    ] {
        let variants = [variant(
            "alpha",
            serde_json::json!({ "size": 2 }),
            serde_json::json!({ "latency": { "value": value, "lower_value": value - 1.0 } }),
        )];
        reports.push(post(&server, &fixture, Post::main(time, results(&variants))).await);
    }
    let last = reports.last().expect("a report");
    let line = changepoint_line(&server, &fixture, last, "alpha").await;
    let (on_value, _) =
        insert_changepoint(&server, &line, last, None, ChangepointState::Active, 10.0);

    let perf = console_perf(
        &server,
        &fixture,
        &Query {
            metrics: Some(vec!["value", "lower_value"]),
            start_time: Some("2024-02-01T00:00:00Z"),
            ..alpha_latency(last)
        },
    )
    .await;

    assert_eq!(
        changepoints_by_name(&perf),
        vec![
            (
                r#"main localhost alpha {"size":2} Latency value"#.to_owned(),
                vec![on_value]
            ),
            (
                r#"main localhost alpha {"size":2} Latency lower_value"#.to_owned(),
                Vec::new()
            ),
        ]
    );
}

/// Every line by its name after the benchmark, with its values.
fn drawn(perf: &JsonConsolePerf) -> Vec<(String, Vec<Option<f64>>)> {
    perf.lines
        .iter()
        .map(|line| {
            let name = name(perf, line)
                .strip_prefix("main localhost alpha ")
                .expect("a line of alpha on main at localhost")
                .to_owned();
            (name, line.series.y.clone())
        })
        .collect()
}

fn expected(lines: &[(&str, &[Option<f64>])]) -> Vec<(String, Vec<Option<f64>>)> {
    lines
        .iter()
        .map(|(name, values)| ((*name).to_owned(), values.to_vec()))
        .collect()
}

/// A plot of `formulas` over `alpha`, with every metric name.
fn plot(report: &JsonReport, formulas: serde_json::Value) -> Query {
    Query {
        branches: vec![branch(report)],
        testbeds: vec![testbed(report)],
        benchmarks: vec![benchmark(report, "alpha")],
        formulas: Some(formulas),
        start_time: Some("2024-02-01T00:00:00Z"),
        ..Query::default()
    }
}

fn alpha(size: u32, measures: serde_json::Value) -> (String, serde_json::Value) {
    variant("alpha", serde_json::json!({ "size": size }), measures)
}

/// The status, code, and message of a query that is refused.
async fn refusal(server: &TestServer, fixture: &Fixture, query: &Query) -> String {
    let (status, text) = try_console_perf(server, &fixture.slug, query, Some(&fixture.token)).await;
    let error: serde_json::Value = serde_json::from_str(&text).expect("Failed to parse the error");
    format!(
        "{} {}: {}",
        status.as_u16(),
        error["error_code"].as_str().unwrap_or_default(),
        // The last line links the code's docs page.
        error["message"]
            .as_str()
            .and_then(|message| message.lines().next())
            .unwrap_or_default()
    )
}

// Kills: any change to what a query of measures alone answers, to the byte.
#[cfg(feature = "plus")]
#[tokio::test]
async fn console_perf_measures_alone_answer_to_the_byte() {
    let server = TestServer::new_at(at(NOW)).await;
    let fixture = fixture(&server, "golden").await;
    let thresholds = serde_json::json!({ "models": [{
        "measure": "throughput",
        "metric": "value",
        "model": { "test": "percentage", "lower_boundary": 0.25, "upper_boundary": 0.5 },
    }]});
    let run = |value: f64| {
        results(&[
            alpha(
                2,
                serde_json::json!({
                    "latency": { "value": value, "p99": value * 2.0 },
                    "throughput": { "value": 1.0 / value },
                }),
            ),
            alpha(
                10,
                serde_json::json!({ "latency": { "value": value + 1.0 } }),
            ),
        ])
    };
    let mut reports = Vec::new();
    for (time, branch, first, second) in [
        ("2024-02-10T00:00:00Z", "main", 100.0, 101.5),
        ("2024-02-11T00:00:00Z", "main", 102.0, 99.25),
        ("2024-02-12T00:00:00Z", "feature", 97.0, 98.0),
        ("2024-02-13T00:00:00Z", "main", 180.0, 100.1),
    ] {
        reports.push(
            post(
                &server,
                &fixture,
                Post {
                    branch,
                    iterations: vec![run(second)],
                    thresholds: Some(thresholds.clone()),
                    ..Post::main(time, run(first))
                },
            )
            .await,
        );
    }
    let last = &reports[3];
    let line = changepoint_line(&server, &fixture, last, "alpha").await;
    insert_changepoint(&server, &line, last, None, ChangepointState::Active, 3.0);

    let query = Query {
        branches: vec![branch(last), branch(&reports[2])],
        measures: vec![measure(last, "throughput"), measure(last, "latency")],
        metrics: None,
        start_time: Some("2024-02-01T00:00:00Z"),
        ..alpha_latency(last)
    };
    let mut answers = String::new();
    for query in [
        Query {
            metrics: Some(vec!["p99", "value"]),
            ..query.clone()
        },
        query,
    ] {
        let (status, text) =
            try_console_perf(&server, &fixture.slug, &query, Some(&fixture.token)).await;
        assert_eq!(status, StatusCode::OK, "{text}");
        answers.push_str(&numbered(&text));
        answers.push('\n');
    }
    assert_eq!(answers, include_str!("console_perf.jsonl"));
}

/// The text with each UUID replaced by its place among them.
#[cfg(feature = "plus")]
fn numbered(text: &str) -> String {
    let mut uuids = Vec::new();
    text.split('"')
        .map(|part| {
            if part.len() == 36 && part.matches('-').count() == 4 {
                let place = uuids.iter().position(|uuid| *uuid == part);
                let place = place.unwrap_or_else(|| {
                    uuids.push(part);
                    uuids.len() - 1
                });
                format!("uuid {place}")
            } else {
                part.to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join("\"")
}

/// 3 reports of `alpha` at sizes 2 and 10. The second has 2 iterations, and only the first of
/// those has instructions; the third has cycles alone.
async fn cycles_and_instructions(server: &TestServer, fixture: &Fixture) -> Vec<JsonReport> {
    let run = |cycles: serde_json::Value, instructions: Option<serde_json::Value>| {
        let mut measures = serde_json::json!({ "cycles": cycles });
        if let Some(instructions) = instructions {
            measures["instructions"] = instructions;
        }
        results(&[alpha(2, measures.clone()), alpha(10, measures)])
    };
    vec![
        post(
            server,
            fixture,
            Post::main(
                "2024-02-10T00:00:00Z",
                run(
                    serde_json::json!({ "value": 10.0, "p99": 20.0 }),
                    Some(serde_json::json!({ "value": 30.0 })),
                ),
            ),
        )
        .await,
        post(
            server,
            fixture,
            Post {
                iterations: vec![run(serde_json::json!({ "value": 12.0 }), None)],
                ..Post::main(
                    "2024-02-11T00:00:00Z",
                    run(
                        serde_json::json!({ "value": 20.0 }),
                        Some(serde_json::json!({ "value": 10.0 })),
                    ),
                )
            },
        )
        .await,
        post(
            server,
            fixture,
            Post::main(
                "2024-02-12T00:00:00Z",
                run(serde_json::json!({ "value": 15.0 }), None),
            ),
        )
        .await,
    ]
}

// Kills: values of 2 reports or iterations in 1 calculation, a point on x that no line has a value
// at, a parameter read from another variant, and a stored line that a formula beside it changes.
#[tokio::test]
async fn console_perf_formulas_calculate_each_report_and_iteration() {
    let server = TestServer::new_at(at(NOW)).await;
    let fixture = fixture(&server, "calculate").await;
    let reports = cycles_and_instructions(&server, &fixture).await;
    let cycles = serde_json::json!({ "measure": measure(&reports[0], "cycles") });
    let instructions = serde_json::json!({ "measure": measure(&reports[0], "instructions") });
    let ipc = serde_json::json!({
        "name": "IPC",
        "expression": "size * instructions / cycles",
        "variables": {
            "size": { "parameter": "size" },
            "instructions": instructions,
            "cycles": cycles,
        },
        "units": "operations / second (ops/s)",
    });

    let alone = console_perf(
        &server,
        &fixture,
        &plot(&reports[0], serde_json::json!([ipc])),
    )
    .await;
    assert_eq!(
        drawn(&alone),
        expected(&[
            (
                r#"{"size":2} size * instructions / cycles value"#,
                &[Some(6.0), Some(1.0)]
            ),
            (
                r#"{"size":10} size * instructions / cycles value"#,
                &[Some(30.0), Some(5.0)]
            ),
        ])
    );
    assert_eq!(
        x(&alone),
        [
            millis("2024-02-10T00:00:00Z"),
            millis("2024-02-11T00:00:00Z")
        ]
    );
    assert_eq!(alone.reports.len(), 2);
    assert!(alone.measures.is_empty(), "no line draws a measure");
    assert_eq!(
        serde_json::to_value(&alone.formulas).expect("Failed to serialize"),
        serde_json::json!([{
            "name": "IPC",
            "expression": "size * instructions / cycles",
            "variables": ipc["variables"],
            "units": "operations / second (ops/s)",
            "scale": [
                { "factor": 1e3, "units": "thousand operations / second (Kops/s)" },
                { "factor": 1e6, "units": "million operations / second (Mops/s)" },
                { "factor": 1e9, "units": "billion operations / second (Gops/s)" },
            ],
        }])
    );

    // Beside a stored line, x is every point that it has.
    let query = Query {
        measures: vec![measure(&reports[0], "cycles")],
        metrics: Some(vec!["value"]),
        parameters: Some(r#"{"size":2}"#),
        ..plot(&reports[0], serde_json::json!([ipc]))
    };
    let beside = console_perf(&server, &fixture, &query).await;
    assert_eq!(
        drawn(&beside),
        expected(&[
            (
                r#"{"size":2} Cycles value"#,
                &[Some(10.0), Some(20.0), Some(12.0), Some(15.0)]
            ),
            (
                r#"{"size":2} size * instructions / cycles value"#,
                &[Some(6.0), Some(1.0), None, None]
            ),
        ])
    );
    assert_eq!(
        beside
            .lines
            .iter()
            .map(|line| line.formula)
            .collect::<Vec<_>>(),
        [0, 1]
    );
}

// Kills: a formula that pairs a metric name only one of its measures reported, or a name the
// `metrics` filter leaves out, or in another order than the stored lines beside it.
#[tokio::test]
async fn console_perf_formulas_pair_by_metric_name() {
    let server = TestServer::new_at(at(NOW)).await;
    let fixture = fixture(&server, "pair").await;
    let report = post(
        &server,
        &fixture,
        Post::main(
            "2024-02-10T00:00:00Z",
            results(&[alpha(
                2,
                serde_json::json!({
                    "cycles": { "p50": 1.0, "p90": 2.0, "p99": 4.0 },
                    "instructions": { "p50": 10.0, "p99": 30.0, "max": 40.0 },
                }),
            )]),
        ),
    )
    .await;
    let cycles = measure(&report, "cycles");
    let instructions = measure(&report, "instructions");
    let formula = |expression: &str, i: Option<&str>, c: Option<&str>| {
        let bound = |measure: MeasureUuid, metric: Option<&str>| {
            metric.map_or_else(
                || serde_json::json!({ "measure": measure }),
                |metric| serde_json::json!({ "measure": measure, "metric": metric }),
            )
        };
        serde_json::json!({
            "expression": expression,
            "variables": { "i": bound(instructions, i), "c": bound(cycles, c) },
            "units": "x",
        })
    };
    let paired = serde_json::json!([formula("i / c", None, None)]);

    let every = console_perf(&server, &fixture, &plot(&report, paired.clone())).await;
    assert_eq!(
        drawn(&every),
        expected(&[
            (r#"{"size":2} i / c p50"#, &[Some(10.0)]),
            (r#"{"size":2} i / c p99"#, &[Some(7.5)]),
        ])
    );
    let filtered = Query {
        metrics: Some(vec!["p99", "max", "p50"]),
        measures: vec![cycles],
        ..plot(&report, paired)
    };
    assert_eq!(
        drawn(&console_perf(&server, &fixture, &filtered).await),
        expected(&[
            (r#"{"size":2} Cycles p99"#, &[Some(4.0)]),
            (r#"{"size":2} Cycles max"#, &[None]),
            (r#"{"size":2} Cycles p50"#, &[Some(1.0)]),
            (r#"{"size":2} i / c p99"#, &[Some(7.5)]),
            (r#"{"size":2} i / c p50"#, &[Some(10.0)]),
        ])
    );

    // A variable that names its metric reads it on every line, whatever the filter.
    let named = Query {
        metrics: Some(vec!["p99"]),
        ..plot(
            &report,
            serde_json::json!([
                formula("i - c", None, Some("p90")),
                formula("i + c", Some("max"), Some("p50")),
                formula("i * c", Some("p50"), Some("p50")),
                formula("c - i", Some("p90"), None),
            ]),
        )
    };
    let perf = console_perf(&server, &fixture, &named).await;
    assert_eq!(perf.total, 3);
    assert_eq!(
        drawn(&perf),
        expected(&[
            (r#"{"size":2} i - c p99"#, &[Some(28.0)]),
            (r#"{"size":2} i + c"#, &[Some(41.0)]),
            (r#"{"size":2} i * c p50"#, &[Some(10.0)]),
        ])
    );
}

// Kills: a value that comes from another branch or testbed.
#[tokio::test]
async fn console_perf_formulas_stay_on_their_branch_and_testbed() {
    let server = TestServer::new_at(at(NOW)).await;
    let fixture = fixture(&server, "stay").await;
    let both = serde_json::json!({ "cycles": { "value": 2.0 }, "latency": { "value": 6.0 } });
    let main = post(
        &server,
        &fixture,
        Post::main("2024-02-10T00:00:00Z", results(&[alpha(2, both)])),
    )
    .await;
    let feature = post(
        &server,
        &fixture,
        Post {
            branch: "feature",
            ..Post::main("2024-02-11T00:00:00Z", results(&[alpha(2, latency(7.0))]))
        },
    )
    .await;
    let elsewhere = post(
        &server,
        &fixture,
        Post {
            testbed: "elsewhere",
            ..Post::main(
                "2024-02-12T00:00:00Z",
                results(&[alpha(2, serde_json::json!({ "cycles": { "value": 8.0 } }))]),
            )
        },
    )
    .await;
    let query = Query {
        branches: vec![branch(&feature), branch(&main)],
        testbeds: vec![testbed(&elsewhere), testbed(&main)],
        ..plot(
            &main,
            serde_json::json!([{ "expression": "latency / cycles", "units": "x" }]),
        )
    };
    let perf = console_perf(&server, &fixture, &query).await;
    assert_eq!(perf.total, 1);
    assert_eq!(
        drawn(&perf),
        expected(&[(r#"{"size":2} latency / cycles value"#, &[Some(3.0)])])
    );
}

// Kills: a line for a variant whose parameter is missing or is no number, and one that takes a
// place in `total`.
#[tokio::test]
async fn console_perf_formulas_need_a_number() {
    let server = TestServer::new_at(at(NOW)).await;
    let fixture = fixture(&server, "number").await;
    let report = post(
        &server,
        &fixture,
        Post::main(
            "2024-02-10T00:00:00Z",
            results(
                &[
                    serde_json::json!({ "n": 4 }),
                    serde_json::json!({ "n": "4" }),
                    serde_json::json!({ "n": true }),
                    serde_json::json!({ "m": 4 }),
                    serde_json::json!({ "n": 0 }),
                ]
                .map(|parameters| variant("alpha", parameters, latency(2.0))),
            ),
        ),
    )
    .await;
    let formulas = serde_json::json!([{ "expression": "latency / n", "units": "x" }]);
    let perf = console_perf(&server, &fixture, &plot(&report, formulas)).await;
    assert_eq!(perf.total, 2);
    assert_eq!(
        drawn(&perf),
        // A result that is not finite is no value.
        expected(&[
            (r#"{"n":0} latency / n value"#, &[None]),
            (r#"{"n":4} latency / n value"#, &[Some(0.5)]),
        ])
    );
}

// Kills: a name bound to a parameter before a measure, one that is not found when its slug or key
// holds a `-`, a space, or a capital, and an answer that leaves a binding out.
#[tokio::test]
async fn console_perf_formulas_bind_by_name() {
    let server = TestServer::new_at(at(NOW)).await;
    let fixture = fixture(&server, "bind").await;
    let report = post(
        &server,
        &fixture,
        Post::main(
            "2024-02-10T00:00:00Z",
            results(&[variant(
                "alpha",
                serde_json::json!({ "latency": 1000, "Input-size": 8 }),
                serde_json::json!({ "latency": { "value": 2.0 }, "build-time": { "value": 3.0 } }),
            )]),
        ),
    )
    .await;
    let formulas =
        serde_json::json!([{ "expression": "_nput_size * build_time / latency", "units": "x" }]);
    let perf = console_perf(&server, &fixture, &plot(&report, formulas)).await;
    assert_eq!(perf.lines[0].series.y, [Some(12.0)]);
    assert_eq!(
        serde_json::to_value(&perf.formulas[0].variables).expect("Failed to serialize"),
        serde_json::json!({
            "_nput_size": { "parameter": "Input-size" },
            "build_time": { "measure": measure(&report, "build-time") },
            "latency": { "measure": measure(&report, "latency") },
        })
    );
}

// Kills: a refusal with no code or no fault, and a limit counted before the query is expanded.
#[tokio::test]
async fn console_perf_formulas_that_are_wrong_say_why() {
    let server = TestServer::new_at(at(NOW)).await;
    let fixture = fixture(&server, "refuse").await;
    let reports = two_variants(&server, &fixture).await;
    let latency = measure(&reports[0], "latency");
    let multiples = |count: usize| {
        (0..count)
            .map(|n| serde_json::json!({ "expression": format!("{n} * latency"), "units": "x" }))
            .collect::<Vec<_>>()
    };
    for (formulas, refused) in [
        (
            serde_json::json!([{ "expression": "log(latency)", "units": "x" }]),
            "400 invalid_query: Formula 1: Failed to validate expression: log is not a function \
             at line 1 column 28",
        ),
        (
            serde_json::json!([{ "expression": "latency" }, { "expression": "sizes / latency", "units": "x" }]),
            "400 invalid_query: Formula 2: sizes is not bound",
        ),
        (
            serde_json::json!([{ "expression": "1 / latency" }]),
            "400 invalid_query: Formula 1: no units",
        ),
        (
            serde_json::json!([{ "expression": "latency", "units": "seconds (s)" }]),
            "400 invalid_query: A formula that is only a measure has the units of that measure, \
             `nanoseconds (ns)`",
        ),
        (
            serde_json::json!(multiples(9)),
            "400 invalid_query: A plot may have at most 8 measures and formulas",
        ),
    ] {
        let query = plot(&reports[0], formulas);
        assert_eq!(refusal(&server, &fixture, &query).await, refused);
    }
    let query = Query {
        measures: vec![latency],
        ..plot(&reports[0], serde_json::json!(multiples(8)))
    };
    assert_eq!(
        refusal(&server, &fixture, &query).await,
        "400 invalid_query: A plot may have at most 8 measures and formulas"
    );
    let query = Query {
        formulas: None,
        ..plot(&reports[0], serde_json::Value::Null)
    };
    assert_eq!(
        refusal(&server, &fixture, &query).await,
        "400 invalid_query: Empty `measures` and `formulas` parameters"
    );

    let units = serde_json::json!([{ "expression": "latency", "units": "nanoseconds (ns)", "name": "Time" }]);
    let perf = console_perf(&server, &fixture, &plot(&reports[0], units)).await;
    assert_eq!(perf.total, 2, "its own units are no others");
}

// Kills: a formula of one measure that loses its name, or answers with the default scale for its
// units, and a calculation in the same units that takes the measure's scale.
#[tokio::test]
async fn console_perf_formula_of_one_measure_has_its_name_and_scale() {
    let server = TestServer::new_at(at(NOW)).await;
    let fixture = fixture(&server, "scale").await;
    let reports = two_variants(&server, &fixture).await;
    let latency = measure(&reports[0], "latency");
    let own = serde_json::json!([{ "factor": 7.0, "units": "sevens (7s)" }]);
    let scale = serde_json::from_value::<Scale>(own.clone()).expect("Failed to parse the scale");
    diesel::update(schema::measure::table.filter(schema::measure::uuid.eq(latency)))
        .set(schema::measure::scale.eq(scale))
        .execute(&mut server.db_conn())
        .expect("Failed to update the measure");

    let units = "nanoseconds (ns)";
    let formulas = serde_json::json!([
        { "expression": "latency", "name": "Time" },
        { "expression": "2 * latency", "name": "Twice", "units": units },
    ]);
    let perf = console_perf(&server, &fixture, &plot(&reports[0], formulas)).await;
    let variables = serde_json::json!({ "latency": { "measure": latency } });
    assert_eq!(
        serde_json::to_value(&perf.formulas).expect("Failed to serialize"),
        serde_json::json!([
            {
                "name": "Time",
                "expression": "latency",
                "variables": variables,
                "units": units,
                "scale": own,
            },
            {
                "name": "Twice",
                "expression": "2 * latency",
                "variables": variables,
                "units": units,
                "scale": [
                    { "factor": 1e3, "units": "microseconds (µs)" },
                    { "factor": 1e6, "units": "milliseconds (ms)" },
                    { "factor": 1e9, "units": "seconds (s)" },
                    { "factor": 60e9, "units": "minutes (m)" },
                    { "factor": 3600e9, "units": "hours (h)" },
                ],
            },
        ])
    );
}

// Kills: a query that fails for a formula of a measure the project does not have, and one that
// draws such a formula, or lists it, though another project has the measure.
#[tokio::test]
async fn console_perf_formulas_of_a_measure_the_project_does_not_have_are_skipped() {
    let server = TestServer::new_at(at(NOW)).await;
    let other = fixture(&server, "other").await;
    let others = two_variants(&server, &other).await;
    let fixture = fixture(&server, "skipped").await;
    let reports = two_variants(&server, &fixture).await;
    let latency = serde_json::json!({ "measure": measure(&reports[0], "latency") });
    let gone = serde_json::json!({ "measure": MeasureUuid::new() });
    let theirs = serde_json::json!({ "measure": measure(&others[0], "latency") });
    let formulas = serde_json::json!([
        { "expression": "gone", "variables": { "gone": gone } },
        { "expression": "t / gone", "variables": { "t": latency, "gone": gone }, "units": "x" },
        { "expression": "theirs", "variables": { "theirs": theirs } },
        { "expression": "t / theirs", "variables": { "t": latency, "theirs": theirs }, "units": "x" },
        { "expression": "2 * t", "variables": { "t": latency }, "units": "x" },
    ]);
    let query = Query {
        parameters: Some(r#"{"size":2}"#),
        ..plot(&reports[0], formulas)
    };
    let perf = console_perf(&server, &fixture, &query).await;
    assert_eq!(perf.total, 1);
    assert_eq!(perf.formulas.len(), 1);
    assert_eq!(
        drawn(&perf),
        expected(&[(
            r#"{"size":2} 2 * t value"#,
            &[Some(200.0), Some(202.0), Some(204.0)]
        )])
    );
}

// Kills: a stored line drawn by 2 formulas, or by the second of them, and a line order in which
// the formulas are not inside the variant.
#[tokio::test]
async fn console_perf_formulas_draw_a_stored_line_once() {
    let server = TestServer::new_at(at(NOW)).await;
    let fixture = fixture(&server, "once").await;
    let measures = serde_json::json!({ "latency": { "value": 1.0, "p99": 2.0 } });
    let report = post(
        &server,
        &fixture,
        Post::main(
            "2024-02-10T00:00:00Z",
            results(&[alpha(2, measures.clone()), alpha(10, measures)]),
        ),
    )
    .await;
    let latency = measure(&report, "latency");
    let p99 = serde_json::json!({ "measure": latency, "metric": "p99" });
    let formulas = serde_json::json!([
        { "expression": "tail", "variables": { "tail": p99 }, "name": "Tail" },
        { "expression": "2 * latency", "units": "x" },
        { "expression": "latency" },
        { "expression": "(t)", "variables": { "t": p99 } },
    ]);
    let perf = console_perf(&server, &fixture, &plot(&report, formulas.clone())).await;
    let of_formula = |perf: &JsonConsolePerf| {
        drawn(perf)
            .into_iter()
            .zip(&perf.lines)
            .map(|((name, _), line)| (line.formula, name))
            .collect::<Vec<_>>()
    };
    let lines = |lines: &[(u32, &str)]| {
        lines
            .iter()
            .map(|(formula, name)| (*formula, (*name).to_owned()))
            .collect::<Vec<_>>()
    };
    assert_eq!(perf.total, 8);
    assert_eq!(
        of_formula(&perf),
        lines(&[
            (0, r#"{"size":2} Latency p99"#),
            (1, r#"{"size":2} 2 * latency p99"#),
            (1, r#"{"size":2} 2 * latency value"#),
            (2, r#"{"size":2} Latency value"#),
            (0, r#"{"size":10} Latency p99"#),
            (1, r#"{"size":10} 2 * latency p99"#),
            (1, r#"{"size":10} 2 * latency value"#),
            (2, r#"{"size":10} Latency value"#),
        ])
    );
    assert_eq!(perf.formulas.len(), 3, "the same formula twice is one");

    // The measure comes first, so it draws the line that the formula names too. The filter leaves
    // the formula's own metric in.
    let query = Query {
        measures: vec![latency],
        parameters: Some(r#"{"size":2}"#),
        ..plot(&report, serde_json::json!([formulas[0]]))
    };
    let first = console_perf(&server, &fixture, &query).await;
    assert_eq!(
        of_formula(&first),
        lines(&[
            (0, r#"{"size":2} Latency p99"#),
            (0, r#"{"size":2} Latency value"#),
        ])
    );
    let query = Query {
        metrics: Some(vec!["value"]),
        ..query
    };
    let filtered = console_perf(&server, &fixture, &query).await;
    assert_eq!(
        of_formula(&filtered),
        lines(&[
            (0, r#"{"size":2} Latency value"#),
            (1, r#"{"size":2} Latency p99"#),
        ])
    );
}

// Kills: a total that counts only what is drawn, a cut in another order than the lines, and a
// line inside the cap that is not read whole.
#[tokio::test]
async fn console_perf_formulas_count_past_the_cap() {
    let server = TestServer::new_at(at(NOW)).await;
    let fixture = fixture(&server, "formulacap").await;
    let variants = (0..40)
        .map(|size| {
            alpha(
                size,
                serde_json::json!({ "latency": { "value": 1.0 }, "cycles": { "value": f64::from(size) } }),
            )
        })
        .collect::<Vec<_>>();
    let report = post(
        &server,
        &fixture,
        Post::main("2024-02-10T00:00:00Z", results(&variants)),
    )
    .await;
    let query = Query {
        measures: vec![measure(&report, "latency")],
        ..plot(
            &report,
            serde_json::json!([
                { "expression": "cycles / size", "units": "x" },
                { "expression": "cycles + latency", "units": "x" },
            ]),
        )
    };
    let perf = console_perf(&server, &fixture, &query).await;
    assert_eq!(perf.total, 120);
    assert_eq!(perf.lines.len(), MAX_CONSOLE_PLOT_LINES);
    let drawn = drawn(&perf);
    assert_eq!(
        drawn[61..],
        expected(&[
            (r#"{"size":20} cycles / size value"#, &[Some(1.0)]),
            (r#"{"size":20} cycles + latency value"#, &[Some(21.0)]),
            (r#"{"size":21} Latency value"#, &[Some(1.0)]),
        ])
    );
}

// Kills: a calculated line that carries its input's limits, baseline, model, alert, or changepoint.
#[cfg(feature = "plus")]
#[tokio::test]
async fn console_perf_formulas_are_never_checked() {
    let server = TestServer::new_at(at(NOW)).await;
    let fixture = fixture(&server, "unchecked").await;
    let thresholds = serde_json::json!({ "models": [{
        "measure": "throughput",
        "metric": "value",
        "model": { "test": "percentage", "upper_boundary": 0.25 },
    }]});
    let mut last = None;
    for (time, value) in [
        ("2024-02-10T00:00:00Z", 100.0),
        ("2024-02-11T00:00:00Z", 100.0),
        ("2024-02-12T00:00:00Z", 200.0),
    ] {
        let measures =
            serde_json::json!({ "throughput": { "value": value }, "latency": { "value": value } });
        let report = Post {
            thresholds: Some(thresholds.clone()),
            ..Post::main(time, results(&[alpha(2, measures)]))
        };
        last = Some(post(&server, &fixture, report).await);
    }
    let last = last.expect("a report");
    assert_eq!(last.alerts.as_ref().map(Vec::len), Some(1));
    let line = changepoint_line(&server, &fixture, &last, "alpha").await;
    insert_changepoint(&server, &line, &last, None, ChangepointState::Active, 3.0);

    let formulas = serde_json::json!([{ "expression": "throughput + latency", "units": "x" }]);
    let perf = console_perf(&server, &fixture, &plot(&last, formulas)).await;
    assert_eq!(
        serde_json::to_value(&perf.lines).expect("Failed to serialize"),
        serde_json::json!([{
            "branch": 0,
            "testbed": 0,
            "benchmark": 0,
            "variant": 0,
            "formula": 0,
            "metric": "value",
            "series": { "y": [200.0, 200.0, 400.0], "alerts": [] },
        }])
    );
    assert!(perf.models.is_empty());
}
