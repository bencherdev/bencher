#![expect(
    clippy::expect_used,
    clippy::tests_outside_test_module,
    reason = "integration test file"
)]
//! What 1 report stores: at most 1,024 iterations, and 65,536 rows of its metrics and of their
//! boundaries. The rest is skipped with a warning, and nothing of it is counted or compared.

use std::collections::BTreeMap;

use bencher_api_tests::{TestServer, helpers::get_project_id};
use bencher_json::{
    JsonReport, ParameterSet, ProjectSlug,
    project::report::{JsonReportWarning, ReportWarningAction, ReportWarningResource},
};
use bencher_schema::{context::DbConnection, schema};
use diesel::{
    AggregateExpressionMethods as _, ExpressionMethods as _, OptionalExtension as _, QueryDsl as _,
    RunQueryDsl as _,
};
use http::StatusCode;

/// The names a measure may carry.
const NAMES: usize = 32;

struct Project {
    server: TestServer,
    token: String,
    slug: ProjectSlug,
}

impl Project {
    async fn new(label: &str) -> Self {
        let server = TestServer::new().await;
        let user = server
            .signup("Test User", &format!("limits{label}@example.com"))
            .await;
        let org = server
            .create_org(&user, &format!("Limits Org {label}"))
            .await;
        let project = server
            .create_project(&user, &org, &format!("Limits {label}"))
            .await;
        Self {
            server,
            token: user.token,
            slug: project.slug,
        }
    }

    /// Post a report of these iterations, with `more` fields, and return it.
    async fn report(&self, results: &[String], more: serde_json::Value) -> JsonReport {
        let (status, body) = self.post(results, more).await;
        assert_eq!(
            status,
            StatusCode::CREATED,
            "{}",
            body.get(..1_024).unwrap_or(&body)
        );
        serde_json::from_str(&body).expect("Failed to parse the report")
    }

    async fn post(&self, results: &[String], more: serde_json::Value) -> (StatusCode, String) {
        let mut body = serde_json::json!({
            "branch": "main",
            "testbed": "localhost",
            "start_time": "2024-01-01T00:00:00Z",
            "end_time": "2024-01-01T00:01:00Z",
            "bmf_version": 1,
            "results": results,
        });
        if let (Some(body), serde_json::Value::Object(more)) = (body.as_object_mut(), more) {
            body.extend(more);
        }
        let url = format!("/v0/projects/{}/reports", self.slug);
        let resp = self
            .server
            .client
            .post(self.server.api_url(&url))
            .header(
                bencher_json::AUTHORIZATION,
                bencher_json::bearer_header(&self.token),
            )
            .json(&body)
            .send()
            .await
            .expect("Request failed");
        let status = resp.status();
        let body = resp.text().await.expect("Failed to read the response");
        (status, body)
    }

    /// The units of the measure with this name, if there is one.
    fn units(&self, measure: &str) -> Option<String> {
        schema::measure::table
            .filter(schema::measure::name.eq(measure))
            .select(schema::measure::units)
            .first(&mut self.server.db_conn())
            .optional()
            .expect("Failed to look up the measure")
    }

    /// How many metrics the project stores of each iteration and variant.
    fn metrics(&self) -> BTreeMap<(i32, ParameterSet), usize> {
        let mut metrics = BTreeMap::new();
        for variant in schema::report_benchmark::table
            .inner_join(schema::variant::table)
            .inner_join(schema::metric::table)
            .select((
                schema::report_benchmark::iteration,
                schema::variant::parameters,
            ))
            .load::<(i32, ParameterSet)>(&mut self.server.db_conn())
            .expect("Failed to load the variant of each metric")
        {
            *metrics.entry(variant).or_default() += 1;
        }
        metrics
    }
}

fn line(line: usize) -> ParameterSet {
    format!(r#"{{"line":{line}}}"#)
        .parse()
        .expect("Failed to parse parameters")
}

/// An iteration with a variant for each of `lines`, which holds `measures` measures of 32 metrics.
fn iteration(lines: std::ops::Range<usize>, measures: usize) -> String {
    let names = (0..NAMES - 1)
        .map(|name| format!("m{name:02}"))
        .chain(std::iter::once("value".to_owned()))
        .map(|name| (name, serde_json::json!(1)))
        .collect::<serde_json::Map<_, _>>();
    let measures = (0..measures)
        .map(|measure| (format!("measure-{measure:02}"), names.clone().into()))
        .collect::<serde_json::Map<_, serde_json::Value>>();
    let variants = lines
        .map(|line| serde_json::json!({ "parameters": { "line": line }, "measures": measures }))
        .collect::<Vec<_>>();
    serde_json::json!({ "bench": variants }).to_string()
}

fn skipped(count: u32) -> Vec<JsonReportWarning> {
    vec![JsonReportWarning {
        resource: ReportWarningResource::Metric,
        action: ReportWarningAction::Skip,
        count,
    }]
}

// 64 variants of 1,024 metrics are exactly the 65,536 rows of a report. They are taken in order
// over both iterations, so the last variant of the second is cut, though its first measure has only
// 1 metric, and the count of metrics is of what is stored: 1 `value` for each of 32 measures of 64
// variants.
//
// Kills a limit for each iteration, a limit of 1 row more or less, a cut in no order, a report that
// is refused, and a count or a new variant of what is not stored.
#[tokio::test]
async fn a_report_stores_its_first_65_536_metrics() {
    let project = Project::new("rows").await;
    let mut second = serde_json::from_str::<serde_json::Value>(&iteration(63..65, NAMES))
        .expect("Failed to read the iteration");
    second["bench"][1]["measures"]["a"] = serde_json::json!({ "value": 1 });

    let report = project
        .report(
            &[iteration(0..63, NAMES), second.to_string()],
            serde_json::json!({}),
        )
        .await;

    assert_eq!(report.warnings, Some(skipped(1_025)));
    let expected = (0..64)
        .map(|index| ((i32::from(index == 63), line(index)), 1_024))
        .collect::<BTreeMap<_, _>>();
    assert_eq!(project.metrics(), expected);
    let mut conn = project.server.db_conn();
    let counted = schema::metric_count_by_report::table
        .select(schema::metric_count_by_report::metric_count)
        .load::<i32>(&mut conn)
        .expect("Failed to load the count of metrics");
    assert_eq!(counted, [32 * 64]);
    let variants = schema::variant::table
        .inner_join(schema::benchmark::table)
        .filter(
            schema::benchmark::project_id
                .eq(get_project_id(&project.server, project.slug.as_ref())),
        )
        .count()
        .get_result::<i64>(&mut conn);
    // The benchmark's empty variant is one of them.
    assert_eq!(variants, Ok(65));
}

// A variant with no measures takes 1 row and stores nothing, so the first iteration leaves room for
// just the 16 variants of the second: each has 32 metrics and a threshold on each of them, which is
// 64 rows. The checks of the third are not made, so they are in no family: each of the 512 that are
// made has 1 of 512 equal shares of the chance that the boundary leaves.
//
// Kills a limit on the metrics alone or on one check of each measure, a limit of 1 row more or less,
// and a family that counts what is not stored.
#[tokio::test]
async fn each_boundary_takes_1_of_the_65_536_rows_of_a_report() {
    const VARIANTS: usize = 16;
    const CHECKS: usize = VARIANTS * NAMES;
    let project = Project::new("boundaries").await;
    let models = (0..NAMES - 1)
        .map(|name| format!("m{name:02}"))
        .chain(std::iter::once("value".to_owned()))
        .map(|metric| {
            serde_json::json!({
                "measure": "measure-00",
                "metric": metric,
                "model": { "test": "t_test", "upper_boundary": 0.75 },
            })
        })
        .collect::<Vec<_>>();
    let mut cut = serde_json::from_str::<serde_json::Value>(&iteration(0..1, 1))
        .expect("Failed to read the iteration");
    cut["bench"][0]["measures"]["a"] = serde_json::json!({ "value": 1 });

    let report = project
        .report(
            &[
                iteration(0..(1 << 16) - 2 * CHECKS, 0),
                iteration(0..VARIANTS, 1),
                cut.to_string(),
            ],
            serde_json::json!({ "thresholds": { "models": models } }),
        )
        .await;

    assert_eq!(report.warnings, Some(skipped(33)));
    let mut conn = project.server.db_conn();
    let metrics = schema::metric::table.count().get_result::<i64>(&mut conn);
    assert_eq!(metrics, Ok(512));
    let checks = schema::boundary::table
        .group_by(schema::boundary::upper_level)
        .select((
            schema::boundary::upper_level,
            diesel::dsl::count(schema::boundary::metric_id).aggregate_distinct(),
        ))
        .load::<(Option<f64>, i64)>(&mut conn)
        .expect("Failed to load the levels");
    assert_eq!(checks, [(Some(1.0 - 0.25 / 512.0), 512)]);
}

// The metrics of a measure that the report does not list take no room, so the listed measure keeps
// every metric of 2 iterations of 65 variants, though each of the iterations holds 66,560.
//
// Kills a cut before the filter, and a filter that misses the iterations read before or after the
// report passes its limits.
#[tokio::test]
async fn a_measure_that_is_not_listed_takes_no_rows() {
    let project = Project::new("listed").await;

    let report = project
        .report(
            &[
                iteration(0..1, 2),
                iteration(0..65, NAMES),
                iteration(0..65, NAMES),
            ],
            serde_json::json!({ "settings": { "measures": ["measure-00"] } }),
        )
        .await;

    assert_eq!(report.warnings, None);
    let expected = (0..65)
        .flat_map(|index| [((1, line(index)), 32), ((2, line(index)), 32)])
        .chain([((0, line(0)), 32)])
        .collect::<BTreeMap<_, _>>();
    assert_eq!(project.metrics(), expected);
}

// The first iteration passes the limits of a report before the second is read, which cannot be, or
// whose `hits/op` is the only listed measure.
//
// Kills a listed measure that is created before every iteration is read, which a refused report
// leaves behind, and one that takes the generic unit although a later iteration has its own.
#[tokio::test]
async fn a_listed_measure_is_created_once_every_iteration_is_read() {
    let project = Project::new("created").await;
    let units = (0..8_200)
        .map(|unit| format!(" 1 u{unit}"))
        .collect::<Vec<_>>()
        .concat();
    let past_limits = (0..8)
        .map(|benchmark| format!("BenchmarkB{benchmark} 1 1 ns/op{units}\n"))
        .collect::<Vec<_>>()
        .concat();
    let settings = serde_json::json!({
        "settings": { "adapter": "go_bench", "measures": ["hits/op"] },
    });

    let refused = [past_limits.clone(), "not a result".to_owned()];
    let (status, _) = project.post(&refused, settings.clone()).await;

    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(project.units("hits/op"), None);

    let results = [past_limits, "BenchmarkZ 1 5 hits/op\n".to_owned()];
    let report = project.report(&results, settings).await;

    assert_eq!(report.warnings, None);
    assert_eq!(values(&mut project.server.db_conn()), [(1, 5.0)]);
    assert_eq!(project.units("hits/op").as_deref(), Some("hits/op"));
}

// Each iteration holds 32,800 metrics, so the report passes its limits with the second of 3. Only 1
// metric in 32 is of the listed measure.
//
// Kills a fold that leaves out the iterations read before or after the report passes its limits.
#[tokio::test]
async fn a_fold_past_the_limits_holds_every_iteration() {
    let project = Project::new("foldlimits").await;
    let results = [1.0, 2.0, 6.0].map(|value| {
        let measures = (0..NAMES)
            .map(|measure| {
                let metric = serde_json::json!({ "value": value });
                (format!("m{measure:02}"), metric)
            })
            .collect::<serde_json::Map<_, _>>();
        let benchmarks = (0..1_025)
            .map(|benchmark| (format!("bench-{benchmark}"), measures.clone().into()))
            .collect::<serde_json::Map<_, _>>();
        serde_json::Value::Object(benchmarks).to_string()
    });

    let report = project
        .report(
            &results,
            serde_json::json!({
                "bmf_version": 0,
                "settings": { "fold": "mean", "measures": ["m00"] },
            }),
        )
        .await;

    assert_eq!(report.warnings, None);
    assert_eq!(values(&mut project.server.db_conn()), vec![(0, 3.0); 1_025]);
}

fn values(conn: &mut DbConnection) -> Vec<(i32, f64)> {
    schema::metric::table
        .inner_join(schema::report_benchmark::table)
        .order(schema::report_benchmark::iteration)
        .select((schema::report_benchmark::iteration, schema::metric::value))
        .load(conn)
        .expect("Failed to load the values")
}

// Kills an iteration past the limit that is stored or fails the report, and one before it that is
// not stored.
#[tokio::test]
async fn a_report_stores_its_first_1_024_iterations() {
    let project = Project::new("iterations").await;
    let results = (0..1_026)
        .map(|value| format!(r#"{{"bench": [{{"measures": {{"m": {{"value": {value}}}}}}}]}}"#))
        .collect::<Vec<_>>();

    let report = project.report(&results, serde_json::json!({})).await;

    assert_eq!(report.warnings, Some(skipped(2)));
    let expected = (0..1_024)
        .map(|iteration| (iteration, f64::from(iteration)))
        .collect::<Vec<_>>();
    assert_eq!(values(&mut project.server.db_conn()), expected);
}

// The iterations are cut after the fold, so the largest value, of the last one, is found.
//
// Kills a cut before the fold, and a warning of iterations that folded.
#[tokio::test]
async fn every_iteration_of_a_report_folds() {
    let project = Project::new("folds").await;
    let results = (0..1_026)
        .map(|value| format!(r#"{{"bench": {{"m": {{"value": {value}}}}}}}"#))
        .collect::<Vec<_>>();

    let report = project
        .report(
            &results,
            serde_json::json!({ "bmf_version": 0, "settings": { "fold": "max" } }),
        )
        .await;

    assert_eq!(report.warnings, None);
    assert_eq!(values(&mut project.server.db_conn()), [(0, 1_025.0)]);
}
