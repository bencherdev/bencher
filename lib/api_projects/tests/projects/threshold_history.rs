#![expect(
    clippy::expect_used,
    clippy::tests_outside_test_module,
    reason = "integration test file"
)]
//! What the checks of 1 report compare with: each at most the newest 8,192 results of its line, and
//! all of them together at most 4,194,304 values, whatever these are.

use bencher_api_tests::TestServer;
#[cfg(feature = "plus")]
use bencher_json::DateTime;
use bencher_json::{
    JsonReport, ProjectSlug,
    project::report::{JsonReportWarning, ReportWarningAction, ReportWarningResource},
};
use bencher_schema::schema;
use diesel::{
    ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _,
    sql_types::{Double, Integer, Text},
};
use http::StatusCode;

struct Project {
    server: TestServer,
    token: String,
    slug: ProjectSlug,
}

impl Project {
    async fn new(label: &str) -> Self {
        Self::on(TestServer::new().await, label).await
    }

    async fn on(server: TestServer, label: &str) -> Self {
        let user = server
            .signup("Test User", &format!("history{label}@example.com"))
            .await;
        let org = server
            .create_org(&user, &format!("History Org {label}"))
            .await;
        let project = server
            .create_project(&user, &org, &format!("History {label}"))
            .await;
        Self {
            server,
            token: user.token,
            slug: project.slug,
        }
    }

    /// Post a report of `day` with these results, checked by these models.
    async fn report(&self, day: u8, results: &[String], models: &serde_json::Value) -> JsonReport {
        let resp = self
            .server
            .client
            .post(
                self.server
                    .api_url(&format!("/v0/projects/{}/reports", self.slug)),
            )
            .header(
                bencher_json::AUTHORIZATION,
                bencher_json::bearer_header(&self.token),
            )
            .json(&serde_json::json!({
                "branch": "main",
                "testbed": "localhost",
                "start_time": format!("2024-01-{day:02}T00:00:00Z"),
                "end_time": format!("2024-01-{day:02}T00:01:00Z"),
                "bmf_version": 1,
                "results": results,
                "thresholds": { "models": models },
            }))
            .send()
            .await
            .expect("Request failed");
        let status = resp.status();
        let body = resp.text().await.expect("Failed to read the response");
        assert_eq!(status, StatusCode::CREATED, "{body}");
        serde_json::from_str(&body).expect("Failed to parse the report")
    }

    /// Give the line of `benchmark` in the project's only report `count` more results of `value`,
    /// each in an iteration of its own, after its first one.
    fn add_results(&self, benchmark: &str, count: i32, value: f64) {
        let mut conn = self.server.db_conn();
        diesel::sql_query(
            "WITH RECURSIVE result (iteration) AS ( \
                SELECT 1 UNION ALL SELECT iteration + 1 FROM result WHERE iteration < ? \
            ) \
            INSERT INTO report_benchmark (uuid, report_id, iteration, benchmark_id, variant_id) \
            SELECT 'result-' || result.iteration || '-' || first.id, first.report_id, \
                result.iteration, first.benchmark_id, first.variant_id \
            FROM report_benchmark AS first CROSS JOIN result \
            WHERE first.iteration = 0 \
                AND first.benchmark_id = (SELECT id FROM benchmark WHERE name = ?)",
        )
        .bind::<Integer, _>(count)
        .bind::<Text, _>(benchmark)
        .execute(&mut conn)
        .expect("Failed to add the results");
        diesel::sql_query(
            "INSERT INTO metric (uuid, report_benchmark_id, measure_id, name, value) \
            SELECT 'metric-' || result.id, result.id, metric.measure_id, metric.name, ? \
            FROM report_benchmark AS result \
            INNER JOIN report_benchmark AS first ON first.report_id = result.report_id \
                AND first.variant_id = result.variant_id AND first.iteration = 0 \
            INNER JOIN metric ON metric.report_benchmark_id = first.id \
            WHERE result.iteration > 0",
        )
        .bind::<Double, _>(value)
        .execute(&mut conn)
        .expect("Failed to add the metrics");
    }

    /// The iteration, the baseline, and the upper limit of each check, in the order of the checks.
    fn checks(&self) -> Vec<(i32, Option<f64>, Option<f64>)> {
        schema::boundary::table
            .inner_join(schema::metric::table.inner_join(schema::report_benchmark::table))
            .order(schema::boundary::id)
            .select((
                schema::report_benchmark::iteration,
                schema::boundary::baseline,
                schema::boundary::upper_limit,
            ))
            .load(&mut self.server.db_conn())
            .expect("Failed to load the checks")
    }

    fn alerts(&self) -> i64 {
        schema::alert::table
            .count()
            .get_result(&mut self.server.db_conn())
            .expect("Failed to count the alerts")
    }
}

/// The results of 1 iteration, with 1 value of each benchmark on 1 thread.
fn iteration(benchmarks: &[(&str, f64)]) -> String {
    let results = benchmarks
        .iter()
        .map(|(benchmark, value)| {
            let measures = serde_json::json!({ "latency": { "value": value } });
            let parameters = serde_json::json!({ "threads": 1 });
            let entries = serde_json::json!([{ "parameters": parameters, "measures": measures }]);
            ((*benchmark).to_owned(), entries)
        })
        .collect();
    serde_json::Value::Object(results).to_string()
}

/// A model that alerts on anything more than twice the mean of its line.
fn twice_the_mean() -> serde_json::Value {
    serde_json::json!([{
        "measure": "latency",
        "metric": "value",
        "model": { "test": "percentage", "upper_boundary": 1.0 },
    }])
}

// The oldest of the 8,193 results would raise the mean far above the others.
//
// Kills a check with no limit when its model has no maximum.
#[tokio::test]
async fn a_check_compares_with_the_newest_8_192_results() {
    let project = Project::new("newest").await;
    project
        .report(1, &[iteration(&[("a", 1e9)])], &serde_json::json!([]))
        .await;
    project.add_results("a", 8_192, 1.0);

    let report = project
        .report(2, &[iteration(&[("a", 1.0)])], &twice_the_mean())
        .await;

    assert_eq!(report.warnings, None);
    assert_eq!(project.checks(), [(0, Some(1.0), Some(2.0))]);
}

// The first iteration of the report changes the result of another report as it is stored.
//
// Kills a history that is read again for each iteration, and one that misses the report's own
// earlier iterations.
#[tokio::test]
async fn every_iteration_of_a_report_is_checked_with_one_state_of_the_history() {
    let project = Project::new("state").await;
    project
        .report(1, &[iteration(&[("a", 1.0)])], &serde_json::json!([]))
        .await;
    diesel::sql_query(
        "CREATE TRIGGER other_report AFTER INSERT ON metric WHEN NEW.value = 2.0 \
        BEGIN UPDATE metric SET value = 100.0 WHERE value = 1.0; END",
    )
    .execute(&mut project.server.db_conn())
    .expect("Failed to create the trigger");

    let iterations = [2.0, 3.0, 4.0].map(|value| iteration(&[("a", value)]));
    project.report(2, &iterations, &twice_the_mean()).await;

    assert_eq!(
        project.checks(),
        [
            (0, Some(1.0), Some(2.0)),
            (1, Some(1.5), Some(3.0)),
            (2, Some(2.0), Some(4.0)),
        ]
    );
}

// 8 thresholds check a line of 8,192 results, so 64 iterations compare exactly 4,194,304 values. The
// 8 checks of the next iteration do not fit, though line `b` has only 1 result to compare with, which
// is far from its new one, and neither does any after them.
//
// Kills a limit of 1 value more or less, one that counts only the values it reads, one that starts
// again with each iteration, a skipped check with a boundary or an alert, one that takes its metric
// with it, and a skip in silence.
#[tokio::test]
async fn the_checks_of_a_report_compare_at_most_4_194_304_values() {
    let project = Project::new("values").await;
    let lines = [("a", 1.0), ("b", 1.0)];
    project
        .report(1, &[iteration(&lines)], &serde_json::json!([]))
        .await;
    project.add_results("a", 8_191, 1.0);
    let models: serde_json::Value = (2..10)
        .map(|threads| {
            serde_json::json!({
                "measure": "latency",
                "metric": "value",
                "parameters": [{ "threads": 1 }, { "threads": threads }],
                "model": { "test": "percentage", "upper_boundary": 1.0 },
            })
        })
        .collect();

    let mut iterations = vec![iteration(&[("a", 1.0)]); 64];
    iterations.push(iteration(&[("b", 1e9)]));
    iterations.push(iteration(&[("a", 1.0)]));
    let report = project.report(2, &iterations, &models).await;

    assert_eq!(
        report.warnings,
        Some(vec![JsonReportWarning {
            resource: ReportWarningResource::Threshold,
            action: ReportWarningAction::Skip,
            count: 16,
        }])
    );
    let made: Vec<_> = (0..64)
        .flat_map(|iteration| [(iteration, Some(1.0), Some(2.0)); 8])
        .collect();
    assert_eq!(project.checks(), made);
    assert_eq!(project.alerts(), 0);
    let metrics = schema::metric::table
        .inner_join(schema::report_benchmark::table.inner_join(schema::report::table))
        .filter(schema::report::uuid.eq(report.uuid))
        .count()
        .get_result::<i64>(&mut project.server.db_conn());
    assert_eq!(metrics, Ok(66));
}

// Kills a refusal of a minimum that no check reaches, a check that runs without it, and a new model
// each time that the same one is sent.
#[tokio::test]
async fn a_minimum_that_no_check_reaches_switches_a_threshold_off() {
    let project = Project::new("off").await;
    let off = serde_json::json!([{
        "measure": "latency",
        "metric": "value",
        "model": { "test": "percentage", "min_sample_size": 100_000, "upper_boundary": 1.0 },
    }]);
    for (day, value) in (1..).zip([1.0, 1.0, 1e9]) {
        let report = project
            .report(day, &[iteration(&[("a", value)])], &off)
            .await;
        assert_eq!(report.warnings, None);
    }

    assert_eq!(project.checks(), [(0, None, None); 3]);
    assert_eq!(project.alerts(), 0);
    let models = schema::model::table
        .select(schema::model::min_sample_size)
        .load::<Option<i64>>(&mut project.server.db_conn());
    assert_eq!(models, Ok(vec![Some(100_000)]));
}

// The step from one zero to the next is no number, and the step from a zero to anything else has no
// end, so the steps between these results have no quartiles.
//
// Kills steps that are sorted by an order in which one that is no number equals every other, which
// can panic and leave the request without an answer.
#[tokio::test]
async fn a_line_with_zeros_next_to_each_other_is_checked_by_its_steps() {
    let project = Project::new("zeros").await;
    let values = (0..32u8).map(|index| {
        if index % 3 == 2 {
            f64::from(index)
        } else {
            0.0
        }
    });
    let results: Vec<_> = values.map(|value| iteration(&[("a", value)])).collect();
    project.report(1, &results, &serde_json::json!([])).await;

    let steps = serde_json::json!([{
        "measure": "latency",
        "metric": "value",
        "model": { "test": "delta_iqr", "upper_boundary": 1.5 },
    }]);
    let report = project.report(2, &[iteration(&[("a", 0.0)])], &steps).await;

    assert_eq!(report.warnings, None);
    assert_eq!(project.checks(), [(0, None, None)]);
}

// The window of a day is checked at 00:00 on day 3, so it starts with the report of day 2. That
// report has 2 iterations, and the second one is compared with the first too, which starts then as
// well.
//
// Kills a window by any other clock than the server's, and one without the second where it starts, for
// the results of other reports or for the report's own.
#[cfg(feature = "plus")]
#[tokio::test]
async fn a_window_has_the_second_where_it_starts() {
    let day_3 = DateTime::try_from(1_704_240_000).expect("2024-01-03T00:00:00Z");
    let project = Project::on(TestServer::new_at(day_3).await, "window").await;
    let none = serde_json::json!([]);
    project
        .report(1, &[iteration(&[("a", 100.0)])], &none)
        .await;
    project.report(2, &[iteration(&[("a", 1.0)])], &none).await;

    let day = serde_json::json!([{
        "measure": "latency",
        "metric": "value",
        "model": { "test": "percentage", "window": 86_400, "upper_boundary": 1.0 },
    }]);
    let iterations = [3.0, 2.0].map(|value| iteration(&[("a", value)]));
    project.report(2, &iterations, &day).await;

    assert_eq!(
        project.checks(),
        [(0, Some(1.0), Some(2.0)), (1, Some(2.0), Some(4.0))]
    );
}
