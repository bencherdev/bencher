#![expect(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::tests_outside_test_module,
    clippy::too_many_lines,
    reason = "integration test file"
)]
//! The console's alerts: `GET /v0/console/projects/{project}/alerts` and
//! `GET /v0/console/projects/{project}/alerts/{alert}`.
//!
//! Every report here is posted through the API with a fixed time, so the
//! thresholds compute real boundaries and alerts from a known history, and each
//! alert's row is checked against the line its report page draws.

use bencher_api_tests::{TestServer, helpers::assert_database_locked};
use bencher_json::{
    AlertUuid, DateTime, JsonReport, ProjectSlug, ProjectUuid, ReportUuid, VersionUuid,
    project::{
        Visibility,
        alert::{AlertStatus, JsonAlert, JsonUpdatedAlerts},
        boundary::BoundaryLimit,
        console::{
            JsonConsoleAlertDetail, JsonConsoleAlertGroup, JsonConsoleAlerts, JsonConsoleBenchmark,
            JsonConsoleMeasure, JsonConsoleModel, JsonConsolePointReport, JsonConsolePoints,
            JsonConsoleReport, JsonConsoleReportLine, JsonConsoleVariant,
            MAX_CONSOLE_HISTORY_REPORTS,
        },
        report::Adapter,
    },
};
#[cfg(feature = "plus")]
use bencher_json::{ChangepointUuid, project::changepoint::ChangepointStatus};
#[cfg(feature = "plus")]
use bencher_schema::model::project::threshold::changepoint::ChangepointState;
use bencher_schema::schema;
use diesel::{ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _};
use http::StatusCode;

/// The server's frozen clock, a few days after the last report.
const NOW: &str = "2024-03-01T00:00:00Z";

fn at(time: &str) -> DateTime {
    serde_json::from_value(serde_json::json!(time)).expect("Failed to parse the time")
}

struct Fixture {
    slug: ProjectSlug,
    uuid: ProjectUuid,
    token: String,
    /// The headers of the console in a session the owner signed in to as the fixture was made.
    session: http::HeaderMap,
}

async fn fixture(server: &TestServer, label: &str) -> Fixture {
    let user = server
        .signup("Test User", &format!("consolealerts{label}@example.com"))
        .await;
    let org = server
        .create_org(&user, &format!("Console Alerts Org {label}"))
        .await;
    let project = server
        .create_project(&user, &org, &format!("Console Alerts Project {label}"))
        .await;
    let session = server.fresh_session(&user);
    Fixture {
        slug: project.slug,
        uuid: project.uuid,
        token: user.token,
        session,
    }
}

/// The values one report carries, one per line.
#[derive(Clone, Copy)]
struct Values {
    alpha_2_latency: f64,
    alpha_10_latency: f64,
    alpha_2_throughput: f64,
    alpha_10_throughput: f64,
    beta_latency: f64,
    gamma_latency: f64,
}

const STEADY: Values = Values {
    alpha_2_latency: 100.0,
    alpha_10_latency: 200.0,
    alpha_2_throughput: 50.0,
    alpha_10_throughput: 50.0,
    beta_latency: 10.0,
    gamma_latency: 5.0,
};

/// Against a steady history, `alpha` at size 10 and `gamma` cross their upper limits.
const SUBJECT: Values = Values {
    alpha_10_latency: 260.0,
    gamma_latency: 7.0,
    ..STEADY
};

/// Every line alerts but `alpha`'s throughput at size 10.
const BIG: Values = Values {
    alpha_2_latency: 200.0,
    alpha_10_latency: 400.0,
    alpha_2_throughput: 30.0,
    alpha_10_throughput: 50.0,
    beta_latency: 20.0,
    gamma_latency: 9.0,
};

/// Size 10 comes before size 2, so the run raises its alerts in another order than
/// a row's name sorts them.
fn results(values: Values) -> String {
    let Values {
        alpha_2_latency,
        alpha_10_latency,
        alpha_2_throughput,
        alpha_10_throughput,
        beta_latency,
        gamma_latency,
    } = values;
    serde_json::json!({
        "gamma": [{
            "parameters": { "size": 1 },
            "measures": { "latency": { "value": gamma_latency } },
        }],
        "alpha": [
            {
                "parameters": { "size": 10 },
                "measures": {
                    "throughput": { "value": alpha_10_throughput },
                    "latency": { "value": alpha_10_latency },
                },
            },
            {
                "parameters": { "size": 2 },
                "measures": {
                    "throughput": { "value": alpha_2_throughput },
                    "latency": { "value": alpha_2_latency },
                },
            },
        ],
        "beta": [{
            "parameters": { "size": 1 },
            "measures": { "latency": { "value": beta_latency } },
        }],
    })
    .to_string()
}

/// Latency guards its upper side and throughput its lower side, each a quarter
/// off the mean of the history.
fn thresholds() -> serde_json::Value {
    serde_json::json!({
        "models": [
            {
                "measure": "latency",
                "metric": "value",
                "model": { "test": "percentage", "upper_boundary": 0.25 },
            },
            {
                "measure": "throughput",
                "metric": "value",
                "model": { "test": "percentage", "lower_boundary": 0.25 },
            },
        ]
    })
}

struct Post {
    time: &'static str,
    branch: &'static str,
    start_point: serde_json::Value,
    testbed: &'static str,
    hash: &'static str,
    iterations: Vec<String>,
    thresholds: serde_json::Value,
}

impl Post {
    fn main(time: &'static str, hash: &'static str, values: Values) -> Self {
        Self {
            time,
            branch: "main",
            start_point: serde_json::Value::Null,
            testbed: "localhost",
            hash,
            iterations: vec![results(values)],
            thresholds: thresholds(),
        }
    }

    /// A report on a pull request branch, as CI tracks one: a fresh head from `main`
    /// that clones `main`'s thresholds, with no thresholds of its own.
    fn pull_request(time: &'static str, hash: &'static str, values: Values) -> Self {
        Self {
            branch: "feature",
            start_point: serde_json::json!({
                "branch": "main",
                "clone_thresholds": true,
                "reset": true,
            }),
            thresholds: serde_json::Value::Null,
            ..Self::main(time, hash, values)
        }
    }
}

/// Posts a report and records it as created when it started, so reports created
/// later are newer.
async fn post(server: &TestServer, fixture: &Fixture, post: Post) -> JsonReport {
    let Post {
        time,
        branch,
        start_point,
        testbed,
        hash,
        iterations,
        thresholds,
    } = post;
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
    let report: JsonReport = serde_json::from_str(&text).expect("Failed to parse the report");
    set_created(server, report.uuid, start_time);
    report
}

/// An alert keeps when its report was created, so the two move together.
fn set_created(server: &TestServer, report: ReportUuid, created: DateTime) {
    let mut conn = server.db_conn();
    let report_id: i32 = schema::report::table
        .filter(schema::report::uuid.eq(report))
        .select(schema::report::id)
        .first(&mut conn)
        .expect("Failed to get the report");
    diesel::update(schema::report::table.filter(schema::report::id.eq(report_id)))
        .set(schema::report::created.eq(created))
        .execute(&mut conn)
        .expect("Failed to set when the report was created");
    diesel::update(schema::alert::table.filter(schema::alert::report_id.eq(report_id)))
        .set(schema::alert::created.eq(created))
        .execute(&mut conn)
        .expect("Failed to set when the report's alerts were created");
}

/// The reports that raised alerts, by when they were created.
struct Seeded {
    fixture: Fixture,
    /// Two alerts on `main` and `localhost`.
    early: JsonReport,
    /// Two alerts on `main` and `arm`.
    arm: JsonReport,
    /// Five alerts on `main` and `localhost`.
    late: JsonReport,
}

async fn seeded(server: &TestServer, label: &str) -> Seeded {
    let fixture = fixture(server, label).await;
    for (time, hash) in [
        (
            "2024-01-20T00:00:00Z",
            "1000000000000000000000000000000000000001",
        ),
        (
            "2024-02-01T00:00:00Z",
            "1000000000000000000000000000000000000002",
        ),
        (
            "2024-02-10T00:00:00Z",
            "1000000000000000000000000000000000000003",
        ),
    ] {
        post(server, &fixture, Post::main(time, hash, STEADY)).await;
    }
    for (time, hash) in [
        (
            "2024-02-01T00:00:00Z",
            "2000000000000000000000000000000000000001",
        ),
        (
            "2024-02-10T00:00:00Z",
            "2000000000000000000000000000000000000002",
        ),
    ] {
        post(
            server,
            &fixture,
            Post {
                testbed: "arm",
                ..Post::main(time, hash, STEADY)
            },
        )
        .await;
    }
    let early = post(
        server,
        &fixture,
        Post::main(
            "2024-02-15T00:00:00Z",
            "1000000000000000000000000000000000000004",
            SUBJECT,
        ),
    )
    .await;
    let arm = post(
        server,
        &fixture,
        Post {
            testbed: "arm",
            ..Post::main(
                "2024-02-20T00:00:00Z",
                "2000000000000000000000000000000000000003",
                SUBJECT,
            )
        },
    )
    .await;
    let late = post(
        server,
        &fixture,
        Post::main(
            "2024-02-25T00:00:00Z",
            "1000000000000000000000000000000000000005",
            BIG,
        ),
    )
    .await;
    Seeded {
        fixture,
        early,
        arm,
        late,
    }
}

async fn try_console_alerts(
    server: &TestServer,
    project: &ProjectSlug,
    query: &str,
    token: Option<&str>,
) -> (StatusCode, String) {
    let mut request = server
        .client
        .get(server.api_url(&format!("/v0/console/projects/{project}/alerts{query}")));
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

async fn console_alerts(server: &TestServer, fixture: &Fixture, query: &str) -> JsonConsoleAlerts {
    let (status, text) =
        try_console_alerts(server, &fixture.slug, query, Some(&fixture.token)).await;
    assert_eq!(status, StatusCode::OK, "GET console alerts{query}: {text}");
    serde_json::from_str(&text).expect("Failed to parse the console alerts")
}

async fn console_report(
    server: &TestServer,
    fixture: &Fixture,
    report: ReportUuid,
    query: &str,
) -> JsonConsoleReport {
    let resp = server
        .client
        .get(server.api_url(&format!(
            "/v0/console/projects/{}/reports/{report}{query}",
            fixture.slug
        )))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&fixture.token),
        )
        .send()
        .await
        .expect("Request failed");
    let status = resp.status();
    let text = resp.text().await.expect("Failed to read the response");
    assert_eq!(status, StatusCode::OK, "GET console report: {text}");
    serde_json::from_str(&text).expect("Failed to parse the console report")
}

/// Every alert on the page, in list order.
fn listed(alerts: &JsonConsoleAlerts) -> Vec<AlertUuid> {
    alerts
        .groups
        .iter()
        .flat_map(|group| &group.alerts)
        .map(|alert| alert.line.alert.expect("an alert's line alerted").uuid)
        .collect()
}

/// A row as it names its line: benchmark, variant parameters, measure, metric.
fn alert_names(alerts: &JsonConsoleAlerts, group: &JsonConsoleAlertGroup) -> Vec<String> {
    group
        .alerts
        .iter()
        .map(|alert| {
            let line = &alert.line;
            format!(
                "{} {} {} {}",
                alerts.benchmarks[line.benchmark as usize].name,
                alerts.variants[line.variant as usize].parameters,
                alerts.measures[line.measure as usize].name,
                line.metric,
            )
        })
        .collect()
}

/// What a response's tables hold for a line.
struct Tables<'a> {
    points: &'a JsonConsolePoints,
    reports: &'a [JsonConsolePointReport],
    benchmarks: &'a [JsonConsoleBenchmark],
    variants: &'a [JsonConsoleVariant],
    measures: &'a [JsonConsoleMeasure],
    models: &'a [JsonConsoleModel],
}

impl<'a> Tables<'a> {
    fn of_report(report: &'a JsonConsoleReport) -> Self {
        Self {
            points: &report.points,
            reports: &report.reports,
            benchmarks: &report.benchmarks,
            variants: &report.variants,
            measures: &report.measures,
            models: &report.models,
        }
    }

    fn of_group(alerts: &'a JsonConsoleAlerts, group: &'a JsonConsoleAlertGroup) -> Self {
        Self {
            points: &group.points,
            reports: &alerts.reports,
            benchmarks: &alerts.benchmarks,
            variants: &alerts.variants,
            measures: &alerts.measures,
            models: &alerts.models,
        }
    }

    /// A line with every index read through the tables, and its history as the
    /// points it has a value at, since two responses share their x with other lines.
    fn drawn(&self, line: &JsonConsoleReportLine) -> serde_json::Value {
        let history = &line.history;
        let point_of = |position: usize| -> usize {
            history
                .index
                .as_ref()
                .map_or(position, |index| index[position] as usize)
        };
        let point = |position: usize| {
            let point = point_of(position);
            serde_json::json!({
                "x": self.points.x[point],
                "report": self.reports[self.points.report[point] as usize].uuid,
                "iteration": self.points.iteration.as_ref().map_or(0, |iteration| iteration[point].0),
                "y": history.y[position],
                "baseline": history.baseline.as_ref().map(|column| column[position]),
                "lower": history.lower.as_ref().map(|column| column[position]),
                "upper": history.upper.as_ref().map(|column| column[position]),
            })
        };
        let variant = &self.variants[line.variant as usize];
        serde_json::json!({
            "benchmark": self.benchmarks[line.benchmark as usize].uuid,
            "variant": variant.uuid,
            "variant_benchmark": self.benchmarks[variant.benchmark as usize].uuid,
            "measure": self.measures[line.measure as usize].uuid,
            "metric": line.metric,
            "value": line.value,
            "model": line.model.map(|model| self.models[model as usize]),
            "baseline": line.baseline,
            "lower_limit": line.lower_limit,
            "upper_limit": line.upper_limit,
            "alert": line.alert,
            "history": (0..history.y.len())
                .filter(|position| history.y[*position].is_some())
                .map(point)
                .collect::<Vec<_>>(),
            "alerts": history
                .alerts
                .iter()
                .map(|alert| serde_json::json!({
                    "at": point(alert.index as usize),
                    "uuid": alert.uuid,
                    "limit": alert.limit,
                    "status": alert.status,
                }))
                .collect::<Vec<_>>(),
        })
    }
}

/// Each alert's row against the line its report page draws, with the same history
/// window and size.
async fn assert_rows_are_report_lines(
    server: &TestServer,
    fixture: &Fixture,
    alerts: &JsonConsoleAlerts,
    query: &str,
) {
    assert!(!alerts.groups.is_empty(), "alerts to check");
    for group in &alerts.groups {
        let report = console_report(server, fixture, group.uuid, query).await;
        assert_eq!(
            (
                group.window.start_time,
                group.window.end_time,
                group.window.clamped
            ),
            (
                report.window.start_time,
                report.window.end_time,
                report.window.clamped
            ),
            "{query}"
        );
        for alert in &group.alerts {
            let uuid = alert.line.alert.expect("an alert's line alerted").uuid;
            let line = report
                .lines
                .iter()
                .find(|line| line.alert.is_some_and(|line_alert| line_alert.uuid == uuid))
                .expect("the report draws the alert's line");
            assert_eq!(
                Tables::of_group(alerts, group).drawn(&alert.line),
                Tables::of_report(&report).drawn(line),
                "{query}"
            );
        }
    }
}

// Kills: groups ordered oldest report first or by start time over creation, a
// report's alerts in the order they were raised instead of the order its rows draw,
// and a group whose identity, count, or creation time is not its report's.
#[tokio::test]
async fn console_alerts_group_by_report_newest_first() {
    let server = TestServer::new_at(at(NOW)).await;
    let Seeded {
        fixture,
        early,
        arm,
        late,
    } = seeded(&server, "groups").await;
    // The early report was created last, after the other two.
    set_created(&server, early.uuid, at("2024-02-28T00:00:00Z"));

    let alerts = console_alerts(&server, &fixture, "").await;

    assert_eq!(
        alerts
            .groups
            .iter()
            .map(|group| (group.uuid, group.total))
            .collect::<Vec<_>>(),
        vec![(early.uuid, 2), (late.uuid, 5), (arm.uuid, 2)]
    );
    assert_eq!(alerts.total, 9);
    assert_eq!(alerts.counts.active, 9);
    assert_eq!(
        alerts
            .groups
            .iter()
            .map(|group| i64::from(group.created))
            .collect::<Vec<_>>(),
        [
            "2024-02-28T00:00:00Z",
            "2024-02-25T00:00:00Z",
            "2024-02-20T00:00:00Z"
        ]
        .map(|time| at(time).timestamp_millis()),
        "when the API took each report"
    );
    for group in &alerts.groups {
        let report = console_report(&server, &fixture, group.uuid, "?per_page=255").await;
        let branch = &alerts.branches[group.branch as usize];
        assert_eq!(
            (branch.uuid, &branch.name, branch.head),
            (report.branch.uuid, &report.branch.name, report.branch.head)
        );
        let testbed = &alerts.testbeds[group.testbed as usize];
        assert_eq!(
            (testbed.uuid, &testbed.name),
            (report.testbed.uuid, &report.testbed.name)
        );
        assert_eq!(group.version.hash, report.version.hash);
        assert_eq!(
            (group.start_time, group.end_time),
            (report.start_time, report.end_time)
        );
        assert_eq!(
            serde_json::json!(group.adapter),
            serde_json::json!(report.adapter)
        );
        let drawn = report
            .lines
            .iter()
            .filter_map(|line| line.alert.map(|alert| alert.uuid))
            .collect::<Vec<_>>();
        let rows = group
            .alerts
            .iter()
            .filter_map(|alert| alert.line.alert.map(|alert| alert.uuid))
            .collect::<Vec<_>>();
        assert_eq!(rows, drawn, "a report's alerts in its drawing order");
    }
    assert_eq!(
        alert_names(&alerts, &alerts.groups[1]),
        vec![
            r#"alpha {"size":2} Latency value"#,
            r#"alpha {"size":2} Throughput value"#,
            r#"alpha {"size":10} Latency value"#,
            r#"beta {"size":1} Latency value"#,
            r#"gamma {"size":1} Latency value"#,
        ]
    );
    assert_eq!(
        alerts.testbeds.len(),
        2,
        "the two localhost groups share a testbed"
    );
}

// Kills: a row whose value, limits, model, or history differs from its report
// page's line, a history window that does not end at its own report or ignores
// `window`, and histories not thinned to `points`.
#[tokio::test]
async fn console_alerts_rows_are_the_report_lines() {
    let server = TestServer::new_at(at(NOW)).await;
    let seeded = seeded(&server, "rows").await;
    for query in ["", "?window=60&points=4", "?window=7"] {
        let alerts = console_alerts(&server, &seeded.fixture, query).await;
        assert_rows_are_report_lines(&server, &seeded.fixture, &alerts, query).await;
    }
    let thinned = console_alerts(&server, &seeded.fixture, "?window=60&points=4").await;
    assert!(
        thinned
            .groups
            .iter()
            .flat_map(|group| &group.alerts)
            .any(|alert| alert.line.history.index.is_some()),
        "a history longer than `points` is thinned"
    );
}

// Kills: a page that cuts a report's alerts by when they were raised instead of by
// how they are drawn, a group total counted on the page, and a page that repeats or
// skips an alert at its edges.
#[tokio::test]
async fn console_alerts_pages_cut_inside_a_group() {
    let server = TestServer::new_at(at(NOW)).await;
    let Seeded {
        fixture,
        late,
        arm,
        early,
    } = seeded(&server, "pages").await;
    let all = console_alerts(&server, &fixture, "").await;
    let late_rows = listed(&all).into_iter().take(5).collect::<Vec<_>>();
    // The run raises its alerts in whatever order it reads its results, so the late
    // report's alerts take their identifiers in the reverse of the order its rows draw.
    let mut conn = server.db_conn();
    let ids = schema::alert::table
        .filter(schema::alert::uuid.eq_any(&late_rows))
        .order(schema::alert::id.asc())
        .select(schema::alert::id)
        .load::<i32>(&mut conn)
        .expect("Failed to read the alerts");
    let after_every_alert = schema::alert::table
        .select(diesel::dsl::max(schema::alert::id))
        .first::<Option<i32>>(&mut conn)
        .expect("Failed to read the newest alert")
        .unwrap_or_default();
    for (offset, row) in (1..).zip(&late_rows) {
        diesel::update(schema::alert::table.filter(schema::alert::uuid.eq(row)))
            .set(schema::alert::id.eq(after_every_alert + offset))
            .execute(&mut conn)
            .expect("Failed to move an alert");
    }
    for (id, row) in ids.iter().zip(late_rows.iter().rev()) {
        diesel::update(schema::alert::table.filter(schema::alert::uuid.eq(row)))
            .set(schema::alert::id.eq(id))
            .execute(&mut conn)
            .expect("Failed to renumber an alert");
    }
    drop(conn);

    let mut paged = Vec::new();
    for page in 1..=4 {
        let alerts = console_alerts(&server, &fixture, &format!("?per_page=3&page={page}")).await;
        assert_eq!(alerts.total, 9);
        for group in &alerts.groups {
            let whole = all
                .groups
                .iter()
                .find(|whole| whole.uuid == group.uuid)
                .expect("the group is on the whole list");
            assert_eq!(
                group.total, whole.total,
                "a group's total covers every page"
            );
        }
        if page == 2 {
            assert_eq!(
                alerts
                    .groups
                    .iter()
                    .map(|group| (group.uuid, group.alerts.len()))
                    .collect::<Vec<_>>(),
                vec![(late.uuid, 2), (arm.uuid, 1)]
            );
        }
        paged.extend(listed(&alerts));
    }
    assert_eq!(paged, listed(&all));
    assert_eq!(
        all.groups
            .iter()
            .map(|group| group.uuid)
            .collect::<Vec<_>>(),
        vec![late.uuid, arm.uuid, early.uuid]
    );
}

// Kills: one row for a line that two thresholds both alerted on, or that alerted
// in two iterations, and a row's limits taken from the other threshold.
#[tokio::test]
async fn console_alerts_one_line_raised_twice() {
    let server = TestServer::new_at(at(NOW)).await;
    let fixture = fixture(&server, "twice").await;
    let bare = serde_json::json!({
        "measure": "latency",
        "metric": "value",
        "model": { "test": "percentage", "upper_boundary": 0.5 },
    });
    let filtered = serde_json::json!({
        "parameters": [{ "size": 10 }],
        "measure": "latency",
        "metric": "value",
        "model": { "test": "percentage", "upper_boundary": 0.25 },
    });
    let both = serde_json::json!({ "models": [bare, filtered] });
    for (time, hash) in [
        (
            "2024-02-01T00:00:00Z",
            "3000000000000000000000000000000000000001",
        ),
        (
            "2024-02-10T00:00:00Z",
            "3000000000000000000000000000000000000002",
        ),
    ] {
        post(
            &server,
            &fixture,
            Post {
                thresholds: both.clone(),
                ..Post::main(time, hash, STEADY)
            },
        )
        .await;
    }
    let two_thresholds = post(
        &server,
        &fixture,
        Post {
            thresholds: both.clone(),
            ..Post::main(
                "2024-02-20T00:00:00Z",
                "3000000000000000000000000000000000000003",
                Values {
                    alpha_10_latency: 400.0,
                    ..STEADY
                },
            )
        },
    )
    .await;
    let fixed = serde_json::json!({ "models": [{
        "measure": "latency",
        "metric": "value",
        "model": { "test": "static", "upper_boundary": 250.0 },
    }] });
    post(
        &server,
        &fixture,
        Post {
            testbed: "arm",
            thresholds: fixed.clone(),
            ..Post::main(
                "2024-02-11T00:00:00Z",
                "3000000000000000000000000000000000000005",
                STEADY,
            )
        },
    )
    .await;
    let two_iterations = post(
        &server,
        &fixture,
        Post {
            testbed: "arm",
            iterations: vec![results(SUBJECT), results(SUBJECT)],
            thresholds: fixed,
            ..Post::main(
                "2024-02-21T00:00:00Z",
                "3000000000000000000000000000000000000004",
                SUBJECT,
            )
        },
    )
    .await;

    let alerts = console_alerts(&server, &fixture, "").await;
    let group = |uuid: ReportUuid| {
        alerts
            .groups
            .iter()
            .find(|group| group.uuid == uuid)
            .expect("the report raised alerts")
    };

    let thresholds = group(two_thresholds.uuid);
    let mut limits = thresholds
        .alerts
        .iter()
        .map(|alert| {
            let upper = alert
                .line
                .history
                .upper
                .as_ref()
                .expect("a history with limits");
            (
                alert.line.upper_limit,
                upper.last().copied().flatten(),
                upper.iter().flatten().count(),
            )
        })
        .collect::<Vec<_>>();
    limits.sort_by(|a, b| a.0.unwrap_or_default().total_cmp(&b.0.unwrap_or_default()));
    assert_eq!(
        limits,
        vec![(Some(250.0), Some(250.0), 2), (Some(300.0), Some(300.0), 2),],
        "one row per threshold, each with its own limits"
    );

    let iterations = group(two_iterations.uuid);
    assert_eq!(iterations.alerts.len(), 2, "one row per iteration");
    let histories = iterations
        .alerts
        .iter()
        .map(|alert| {
            (
                alert.line.history.y.iter().flatten().count(),
                alert.line.history.alerts.len(),
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(
        histories,
        vec![(3, 2), (3, 2)],
        "both rows draw both iterations and both alerts"
    );
}

// Kills: windows read only up to the cap of the first report on a head and
// testbed, and a capped window that is not echoed.
#[tokio::test]
async fn console_alerts_windows_match_their_reports() {
    let server = TestServer::new_at(at(NOW)).await;
    let fixture = fixture(&server, "windows").await;
    post(
        &server,
        &fixture,
        Post::main(
            "2024-02-01T00:00:00Z",
            "4000000000000000000000000000000000000001",
            STEADY,
        ),
    )
    .await;
    let first = post(
        &server,
        &fixture,
        Post::main(
            "2024-02-20T00:00:00Z",
            "4000000000000000000000000000000000000002",
            SUBJECT,
        ),
    )
    .await;
    post(
        &server,
        &fixture,
        Post::main(
            "2024-02-24T00:00:00Z",
            "4000000000000000000000000000000000000003",
            BIG,
        ),
    )
    .await;

    // More reports than a history holds, on the reports' head and testbed between
    // the first alerting report and the second, and a few before the first.
    let between = at("2024-02-22T00:00:00Z").timestamp();
    let before = at("2024-02-15T00:00:00Z").timestamp();
    insert_fillers(
        &server,
        &first,
        (0..MAX_CONSOLE_HISTORY_REPORTS)
            .map(|minute| between + 60 * i64::try_from(minute).expect("a minute"))
            .chain((0..8).map(|hour| before + 3_600 * hour)),
    );

    let query = "?window=30";
    let alerts = console_alerts(&server, &fixture, query).await;
    assert_eq!(alerts.groups.len(), 2);
    assert!(
        alerts.groups[0].window.clamped && !alerts.groups[1].window.clamped,
        "the second report's window holds the fillers, the first's only those before it"
    );
    assert_rows_are_report_lines(&server, &fixture, &alerts, query).await;
}

// Kills: a window that reads one report fewer than a history holds before it
// counts the window as clamped, and one that breaks a tie at the cap toward the
// older report.
#[tokio::test]
async fn console_alerts_windows_stop_at_the_cap() {
    let server = TestServer::new_at(at(NOW)).await;
    let fixture = fixture(&server, "cap").await;
    // Three runs that end together, at the edge of the cap.
    for hash in [
        "6000000000000000000000000000000000000001",
        "6000000000000000000000000000000000000002",
        "6000000000000000000000000000000000000003",
    ] {
        post(
            &server,
            &fixture,
            Post::main("2024-02-05T00:00:00Z", hash, STEADY),
        )
        .await;
    }
    let alerting = post(
        &server,
        &fixture,
        Post::main(
            "2024-02-20T00:00:00Z",
            "6000000000000000000000000000000000000004",
            SUBJECT,
        ),
    )
    .await;
    // With the three runs and the alerting report itself, two more reports than a
    // history holds.
    let start = at("2024-02-10T00:00:00Z").timestamp();
    let count = i64::try_from(MAX_CONSOLE_HISTORY_REPORTS - 2).expect("a count");
    insert_fillers(
        &server,
        &alerting,
        (0..count).map(|half_hour| start + 1_800 * half_hour),
    );

    let query = "?window=30";
    let alerts = console_alerts(&server, &fixture, query).await;
    assert!(alerts.groups[0].window.clamped, "two reports over the cap");
    assert_rows_are_report_lines(&server, &fixture, &alerts, query).await;

    let mut conn = server.db_conn();
    diesel::delete(
        schema::report::table.filter(schema::report::start_time.between(
            DateTime::try_from(start).expect("a time"),
            DateTime::try_from(start + 1_800).expect("a time"),
        )),
    )
    .execute(&mut conn)
    .expect("Failed to delete two fillers");
    drop(conn);
    let alerts = console_alerts(&server, &fixture, query).await;
    assert!(!alerts.groups[0].window.clamped, "exactly the cap");
    assert_rows_are_report_lines(&server, &fixture, &alerts, query).await;
}

// Kills: Dismiss group by a report filter that changes more or fewer alerts than
// the group's total, and a list that ignores `reports`.
#[tokio::test]
async fn console_alerts_dismiss_a_group_split_across_pages() {
    let server = TestServer::new_at(at(NOW)).await;
    let Seeded {
        fixture, late, arm, ..
    } = seeded(&server, "dismissgroup").await;
    let page = console_alerts(&server, &fixture, "?per_page=3").await;
    let group = &page.groups[0];
    assert_eq!(
        (group.uuid, group.alerts.len(), group.total),
        (late.uuid, 3, 5),
        "the group goes on past the page"
    );

    let listed = console_alerts(
        &server,
        &fixture,
        &format!("?reports={},{}", late.uuid, arm.uuid),
    )
    .await;
    assert_eq!(
        listed
            .groups
            .iter()
            .map(|group| (group.uuid, group.alerts.len()))
            .collect::<Vec<_>>(),
        vec![(late.uuid, 5), (arm.uuid, 2)]
    );

    let resp = server
        .client
        .patch(server.api_url(&format!("/v0/console/projects/{}/alerts", fixture.slug)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&fixture.token),
        )
        .json(&serde_json::json!({
            "status": "dismissed",
            "filter": { "status": "active", "reports": [group.uuid] },
        }))
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::OK);
    let updated: JsonUpdatedAlerts = resp.json().await.expect("Failed to parse the response");
    assert_eq!(updated.changed, group.total);
    let after = console_alerts(&server, &fixture, "").await;
    assert_eq!(after.total, 4);
    assert!(after.groups.iter().all(|group| group.uuid != late.uuid));
}

/// Reports with no results on the report's head and testbed, each starting,
/// ending, and created at one of `starts`, on a version of that head alone.
fn insert_fillers(server: &TestServer, report: &JsonReport, starts: impl Iterator<Item = i64>) {
    let mut conn = server.db_conn();
    let (project_id, testbed_id): (i32, i32) = schema::testbed::table
        .filter(schema::testbed::uuid.eq(report.testbed.uuid))
        .select((schema::testbed::project_id, schema::testbed::id))
        .first(&mut conn)
        .expect("Failed to find the testbed");
    let head_id: i32 = schema::head::table
        .filter(schema::head::uuid.eq(report.branch.head.uuid))
        .select(schema::head::id)
        .first(&mut conn)
        .expect("Failed to find the head");
    let version_uuid = VersionUuid::new();
    diesel::insert_into(schema::version::table)
        .values((
            schema::version::uuid.eq(version_uuid),
            schema::version::project_id.eq(project_id),
            schema::version::number.eq(1_000),
        ))
        .execute(&mut conn)
        .expect("Failed to insert the version");
    let version_id: i32 = schema::version::table
        .filter(schema::version::uuid.eq(version_uuid))
        .select(schema::version::id)
        .first(&mut conn)
        .expect("Failed to find the version");
    diesel::insert_into(schema::head_version::table)
        .values((
            schema::head_version::head_id.eq(head_id),
            schema::head_version::version_id.eq(version_id),
        ))
        .execute(&mut conn)
        .expect("Failed to insert the head version");
    let fillers = starts
        .map(|start| {
            let start = DateTime::try_from(start).expect("a time");
            (
                schema::report::uuid.eq(ReportUuid::new()),
                schema::report::project_id.eq(project_id),
                schema::report::head_id.eq(head_id),
                schema::report::version_id.eq(version_id),
                schema::report::testbed_id.eq(testbed_id),
                schema::report::adapter.eq(Adapter::Json),
                schema::report::start_time.eq(start),
                schema::report::end_time.eq(start),
                schema::report::created.eq(start),
            )
        })
        .collect::<Vec<_>>();
    diesel::insert_into(schema::report::table)
        .values(fillers)
        .execute(&mut conn)
        .expect("Failed to insert the reports");
}

async fn project_key(server: &TestServer, fixture: &Fixture) -> String {
    let resp = server
        .client
        .post(server.api_url(&format!("/v0/projects/{}/keys", fixture.slug)))
        .headers(fixture.session.clone())
        .json(&serde_json::json!({ "name": "ci" }))
        .send()
        .await
        .expect("Request failed");
    let status = resp.status();
    let text = resp.text().await.expect("Failed to read the response");
    assert!(status.is_success(), "POST key: {status} {text}");
    serde_json::from_str::<serde_json::Value>(&text).expect("Failed to parse the key")["key"]
        .as_str()
        .expect("the key")
        .to_owned()
}

fn set_visibility(server: &TestServer, fixture: &Fixture, visibility: Visibility) {
    let mut conn = server.db_conn();
    diesel::update(schema::project::table.filter(schema::project::uuid.eq(fixture.uuid)))
        .set(schema::project::visibility.eq(visibility))
        .execute(&mut conn)
        .expect("Failed to set the visibility");
}

// Kills: alerts served without a login, a signed-in reader turned away from a
// public project, a private project's alerts served to a reader without `view`,
// and a project key read on another project.
#[tokio::test]
async fn console_alerts_need_a_signed_in_reader() {
    let server = TestServer::new_at(at(NOW)).await;
    let mine = fixture(&server, "readermine").await;
    let theirs = fixture(&server, "readertheirs").await;
    let outsider = server
        .signup("Outsider", "consolealertsreader@example.com")
        .await;
    post(
        &server,
        &mine,
        Post::main(
            "2024-02-01T00:00:00Z",
            "5000000000000000000000000000000000000001",
            STEADY,
        ),
    )
    .await;
    post(
        &server,
        &mine,
        Post::main(
            "2024-02-10T00:00:00Z",
            "5000000000000000000000000000000000000002",
            SUBJECT,
        ),
    )
    .await;

    let (status, _) = try_console_alerts(&server, &mine.slug, "", None).await;
    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "a public project still needs a login"
    );
    let (status, text) = try_console_alerts(&server, &mine.slug, "", Some(&outsider.token)).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let read: JsonConsoleAlerts = serde_json::from_str(&text).expect("Failed to parse the alerts");
    assert_eq!(read.total, 2);

    set_visibility(&server, &mine, Visibility::Private);
    let (status, _) = try_console_alerts(&server, &mine.slug, "", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = try_console_alerts(&server, &mine.slug, "", Some(&outsider.token)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, text) = try_console_alerts(&server, &mine.slug, "", Some(&mine.token)).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let mine_key = project_key(&server, &mine).await;
    let theirs_key = project_key(&server, &theirs).await;
    let (status, text) = try_console_alerts(&server, &mine.slug, "", Some(&mine_key)).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let (status, _) = try_console_alerts(&server, &mine.slug, "", Some(&theirs_key)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

async fn try_console_alert(
    server: &TestServer,
    project: &ProjectSlug,
    alert: AlertUuid,
    token: Option<&str>,
) -> (StatusCode, String) {
    let mut request = server
        .client
        .get(server.api_url(&format!("/v0/console/projects/{project}/alerts/{alert}")));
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

async fn console_alert(
    server: &TestServer,
    fixture: &Fixture,
    alert: AlertUuid,
) -> JsonConsoleAlertDetail {
    let (status, text) =
        try_console_alert(server, &fixture.slug, alert, Some(&fixture.token)).await;
    assert_eq!(status, StatusCode::OK, "GET console alert {alert}: {text}");
    serde_json::from_str(&text).expect("Failed to parse the console alert")
}

/// The alert a report raised on a line of `benchmark` with exactly `parameters`, on a
/// measure, by the threshold `filtered` or not by its parameters.
fn raised<'a>(
    report: &'a JsonReport,
    benchmark: &str,
    parameters: &str,
    measure: &str,
    filtered: bool,
) -> &'a JsonAlert {
    report
        .alerts
        .as_ref()
        .expect("the report's alerts")
        .iter()
        .find(|alert| {
            alert.benchmark.name.to_string() == benchmark
                && alert.variant.parameters.to_string() == parameters
                && alert.threshold.measure.slug.to_string() == measure
                && alert.threshold.parameters.is_some() == filtered
        })
        .expect("the report raised the alert")
}

fn millis_of(times: &[&str]) -> Vec<i64> {
    times
        .iter()
        .map(|time| at(time).timestamp_millis())
        .collect()
}

// Kills: an alert whose side, value, baseline, or limits come from another row, a
// report, line, or threshold other than the ones that raised it, and a creation or
// change time other than the alert's own.
#[tokio::test]
async fn console_alert_is_the_alert_its_report_raised() {
    let server = TestServer::new_at(at(NOW)).await;
    let Seeded { fixture, late, .. } = seeded(&server, "detail").await;
    let raised = late.alerts.as_ref().expect("the report's alerts");
    assert_eq!(raised.len(), 5);
    assert!(
        [BoundaryLimit::Lower, BoundaryLimit::Upper]
            .iter()
            .all(|side| raised.iter().any(|alert| alert.limit == *side)),
        "alerts on both sides"
    );

    for alert in raised {
        let detail = console_alert(&server, &fixture, alert.uuid).await;
        let perf = &detail.perf;
        assert_eq!(perf.lines.len(), 1, "the one line the alert raised on");
        let line = &perf.lines[0];
        let model = &perf.models[line.model.expect("the threshold's model") as usize];
        assert_eq!(
            serde_json::json!({
                "uuid": detail.uuid,
                "status": detail.status,
                "limit": detail.limit,
                "created": i64::from(detail.created),
                "modified": i64::from(detail.modified),
                "value": detail.value,
                "baseline": detail.baseline,
                "lower_limit": detail.lower_limit,
                "upper_limit": detail.upper_limit,
                "report": detail.report.uuid,
                "report_start": i64::from(detail.report.start_time),
                "hash": detail.report.hash,
                "branch": perf.branches[line.branch as usize].uuid,
                "testbed": perf.testbeds[line.testbed as usize].uuid,
                "benchmark": perf.benchmarks[line.benchmark as usize].uuid,
                "variant": perf.variants[line.variant as usize].uuid,
                "measure": perf.measures[line.measure.expect("a stored line") as usize].uuid,
                "metric": line.metric,
                "threshold": model.threshold,
                "model": model.uuid,
            }),
            serde_json::json!({
                "uuid": alert.uuid,
                "status": AlertStatus::Active,
                "limit": alert.limit,
                "created": at("2024-02-25T00:00:00Z").timestamp_millis(),
                "modified": alert.modified.timestamp_millis(),
                "value": alert.value.0,
                "baseline": alert.boundary.baseline.map(|baseline| baseline.0),
                "lower_limit": alert.boundary.lower_limit.map(|limit| limit.0),
                "upper_limit": alert.boundary.upper_limit.map(|limit| limit.0),
                "report": late.uuid,
                "report_start": late.start_time.timestamp_millis(),
                "hash": "1000000000000000000000000000000000000005",
                "branch": late.branch.uuid,
                "testbed": late.testbed.uuid,
                "benchmark": alert.benchmark.uuid,
                "variant": alert.variant.uuid,
                "measure": alert.threshold.measure.uuid,
                "metric": "value",
                "threshold": alert.threshold.uuid,
                "model": alert.threshold.model.as_ref().expect("a model").uuid,
            }),
        );
    }
}

// Kills: a history that does not end at the alert's report, that starts other than
// four weeks before the report, that reads another testbed, and that misses or
// misplaces the alerting point or its limits.
#[tokio::test]
async fn console_alert_draws_four_weeks_ending_at_its_report() {
    let server = TestServer::new_at(at(NOW)).await;
    let Seeded {
        fixture,
        early,
        late,
        ..
    } = seeded(&server, "history").await;
    let early_alert = raised(&early, "alpha", r#"{"size":10}"#, "latency", false);
    let late_alert = raised(&late, "alpha", r#"{"size":10}"#, "latency", false);
    let window = |detail: &JsonConsoleAlertDetail| {
        let window = detail.perf.window;
        (
            i64::from(window.start_time),
            i64::from(window.end_time),
            window.clamped,
        )
    };
    let x = |detail: &JsonConsoleAlertDetail| {
        detail
            .perf
            .points
            .x
            .iter()
            .copied()
            .map(i64::from)
            .collect::<Vec<_>>()
    };

    let detail = console_alert(&server, &fixture, early_alert.uuid).await;
    assert_eq!(
        window(&detail),
        (
            at("2024-01-18T00:00:00Z").timestamp_millis(),
            early.end_time.timestamp_millis(),
            false
        )
    );
    assert_eq!(
        x(&detail),
        millis_of(&[
            "2024-01-20T00:00:00Z",
            "2024-02-01T00:00:00Z",
            "2024-02-10T00:00:00Z",
            "2024-02-15T00:00:00Z",
        ]),
        "the head's runs on the testbed up to the alert's report"
    );

    let detail = console_alert(&server, &fixture, late_alert.uuid).await;
    assert_eq!(
        window(&detail),
        (
            at("2024-01-28T00:00:00Z").timestamp_millis(),
            late.end_time.timestamp_millis(),
            false
        )
    );
    assert_eq!(
        x(&detail),
        millis_of(&[
            "2024-02-01T00:00:00Z",
            "2024-02-10T00:00:00Z",
            "2024-02-15T00:00:00Z",
            "2024-02-25T00:00:00Z",
        ])
    );
    let perf = &detail.perf;
    let branch = &perf.branches[perf.lines[0].branch as usize];
    assert_eq!(branch.head, late.branch.head.uuid);
    let series = &perf.lines[0].series;
    assert_eq!(
        series
            .alerts
            .iter()
            .map(|point| (point.index, point.uuid, point.status))
            .collect::<Vec<_>>(),
        vec![
            (2, early_alert.uuid, AlertStatus::Active),
            (3, late_alert.uuid, AlertStatus::Active),
        ]
    );
    let at_alert = |column: Option<&Vec<Option<f64>>>| column.and_then(|column| column[3]);
    assert_eq!(
        (
            series.y[3],
            at_alert(series.baseline.as_ref()),
            at_alert(series.upper.as_ref())
        ),
        (Some(detail.value), detail.baseline, detail.upper_limit)
    );
}

// Kills: a history read on the branch's current head rather than the head the alert's
// report ran on, once the branch has a new head with runs inside the window.
#[tokio::test]
async fn console_alert_reads_its_reports_head() {
    let server = TestServer::new_at(at(NOW)).await;
    let Seeded { fixture, late, .. } = seeded(&server, "head").await;
    let alert = raised(&late, "alpha", r#"{"size":10}"#, "latency", false);
    let resp = server
        .client
        .patch(server.api_url(&format!("/v0/projects/{}/branches/main", fixture.slug)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&fixture.token),
        )
        .json(&serde_json::json!({ "start_point": { "reset": true } }))
        .send()
        .await
        .expect("Request failed");
    assert!(resp.status().is_success(), "reset main: {}", resp.status());
    let on_new_head = post(
        &server,
        &fixture,
        Post::main(
            "2024-02-20T00:00:00Z",
            "1000000000000000000000000000000000000006",
            STEADY,
        ),
    )
    .await;
    assert_ne!(on_new_head.branch.head.uuid, late.branch.head.uuid);

    let detail = console_alert(&server, &fixture, alert.uuid).await;

    let perf = &detail.perf;
    assert_eq!(
        perf.branches[perf.lines[0].branch as usize].head,
        late.branch.head.uuid
    );
    assert_eq!(
        perf.points
            .x
            .iter()
            .copied()
            .map(i64::from)
            .collect::<Vec<_>>(),
        millis_of(&[
            "2024-02-01T00:00:00Z",
            "2024-02-10T00:00:00Z",
            "2024-02-15T00:00:00Z",
            "2024-02-25T00:00:00Z",
        ]),
        "the new head's run is not the report's history"
    );
    assert_eq!(
        perf.lines[0]
            .series
            .alerts
            .iter()
            .map(|point| (point.index, point.uuid))
            .collect::<Vec<_>>()
            .last(),
        Some(&(3, alert.uuid))
    );
    // The reset silences the old head's alerts.
    assert_eq!(detail.status, AlertStatus::Silenced);
}

// Kills: a history that draws a run ending with the alert's report but taken after
// it, which the report's own history leaves out, or that leaves out one taken before
// it or the report itself.
#[tokio::test]
async fn console_alert_ends_with_its_report() {
    let server = TestServer::new_at(at(NOW)).await;
    let fixture = fixture(&server, "ends").await;
    let mut steady = Vec::new();
    for (time, hash) in [
        (
            "2024-02-01T00:00:00Z",
            "9000000000000000000000000000000000000001",
        ),
        (
            "2024-02-05T00:00:00Z",
            "9000000000000000000000000000000000000002",
        ),
        (
            "2024-02-10T00:00:00Z",
            "9000000000000000000000000000000000000003",
        ),
    ] {
        steady.push(post(&server, &fixture, Post::main(time, hash, STEADY)).await);
    }
    let alerting = post(
        &server,
        &fixture,
        Post::main(
            "2024-02-10T00:00:00Z",
            "9000000000000000000000000000000000000004",
            SUBJECT,
        ),
    )
    .await;
    let taken_after = post(
        &server,
        &fixture,
        Post::main(
            "2024-02-10T00:00:00Z",
            "9000000000000000000000000000000000000005",
            STEADY,
        ),
    )
    .await;
    assert_eq!(taken_after.end_time, alerting.end_time);
    let alert = raised(&alerting, "alpha", r#"{"size":10}"#, "latency", false);

    let detail = console_alert(&server, &fixture, alert.uuid).await;

    let perf = &detail.perf;
    assert_eq!(
        perf.points
            .report
            .iter()
            .map(|report| perf.reports[*report as usize].uuid)
            .collect::<Vec<_>>(),
        steady
            .iter()
            .chain([&alerting])
            .map(|report| report.uuid)
            .collect::<Vec<_>>()
    );
    assert_eq!(
        perf.lines[0]
            .series
            .alerts
            .iter()
            .map(|point| (point.index, point.uuid))
            .collect::<Vec<_>>(),
        vec![(3, alert.uuid)]
    );
}

// Kills: a line that follows the threshold a plot would (the oldest that alerted)
// rather than the one that raised this alert, and a line drawn with the benchmark's
// other variants or the measure's other metric names.
#[tokio::test]
async fn console_alert_follows_the_threshold_that_raised_it() {
    let server = TestServer::new_at(at(NOW)).await;
    let fixture = fixture(&server, "follows").await;
    // The bare threshold is the older and the looser; both alert on the last run.
    let both = serde_json::json!({ "models": [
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
    let run = |latency: f64| {
        serde_json::json!({
            "alpha": [
                {
                    "parameters": { "size": 10 },
                    "measures": { "latency": { "value": latency, "p99": latency } },
                },
                {
                    "parameters": { "size": 10, "mode": "fast" },
                    "measures": { "latency": { "value": 200.0 } },
                },
            ],
        })
        .to_string()
    };
    let mut last = None;
    for (time, hash, latency) in [
        (
            "2024-02-01T00:00:00Z",
            "7000000000000000000000000000000000000001",
            200.0,
        ),
        (
            "2024-02-10T00:00:00Z",
            "7000000000000000000000000000000000000002",
            200.0,
        ),
        (
            "2024-02-20T00:00:00Z",
            "7000000000000000000000000000000000000003",
            400.0,
        ),
    ] {
        last = Some(
            post(
                &server,
                &fixture,
                Post {
                    iterations: vec![run(latency)],
                    thresholds: both.clone(),
                    ..Post::main(time, hash, STEADY)
                },
            )
            .await,
        );
    }
    let last = last.expect("a report");
    let filtered = raised(&last, "alpha", r#"{"size":10}"#, "latency", true);
    let bare = raised(&last, "alpha", r#"{"size":10}"#, "latency", false);

    for (alert, upper_limit, upper_boundary) in [(filtered, 250.0, 0.25), (bare, 300.0, 0.5)] {
        let detail = console_alert(&server, &fixture, alert.uuid).await;
        let perf = &detail.perf;
        assert_eq!(
            perf.lines.len(),
            1,
            "only the alert's variant and metric name"
        );
        let line = &perf.lines[0];
        let model = &perf.models[line.model.expect("the threshold's model") as usize];
        assert_eq!(
            (model.threshold, model.upper_boundary.map(f64::from)),
            (alert.threshold.uuid, Some(upper_boundary))
        );
        assert_eq!(
            (
                detail.upper_limit,
                line.series
                    .upper
                    .as_ref()
                    .and_then(|upper| upper.last().copied().flatten())
            ),
            (Some(upper_limit), Some(upper_limit))
        );
        assert_eq!(
            line.series
                .alerts
                .iter()
                .map(|point| point.uuid)
                .collect::<Vec<_>>(),
            vec![alert.uuid],
            "the other threshold's alert on the point is not this line's"
        );
    }
}

/// `main`'s runs of `alpha` at size 10, the last of which alerted, then a run on a pull
/// request branch that started from `main` and cloned its thresholds, and alerted too.
struct Inherited {
    fixture: Fixture,
    main: JsonReport,
    pull_request: JsonReport,
}

async fn pull_request(
    server: &TestServer,
    label: &str,
    thresholds: &serde_json::Value,
    main: [f64; 4],
    pull_request: f64,
) -> Inherited {
    let fixture = fixture(server, label).await;
    let mut last = None;
    for ((time, hash), alpha_10_latency) in [
        (
            "2024-02-01T00:00:00Z",
            "4000000000000000000000000000000000000001",
        ),
        (
            "2024-02-05T00:00:00Z",
            "4000000000000000000000000000000000000002",
        ),
        (
            "2024-02-10T00:00:00Z",
            "4000000000000000000000000000000000000003",
        ),
        (
            "2024-02-15T00:00:00Z",
            "4000000000000000000000000000000000000004",
        ),
    ]
    .into_iter()
    .zip(main)
    {
        let values = Values {
            alpha_10_latency,
            ..STEADY
        };
        last = Some(
            post(
                server,
                &fixture,
                Post {
                    thresholds: thresholds.clone(),
                    ..Post::main(time, hash, values)
                },
            )
            .await,
        );
    }
    let pull_request = post(
        server,
        &fixture,
        Post::pull_request(
            "2024-02-20T00:00:00Z",
            "4000000000000000000000000000000000000005",
            Values {
                alpha_10_latency: pull_request,
                ..STEADY
            },
        ),
    )
    .await;
    Inherited {
        fixture,
        main: last.expect("a report on main"),
        pull_request,
    }
}

/// `main` alerts on its last run: its history's mean is 200, so its upper limit is 250. The
/// pull request inherits all four runs, whose mean is 250, so its upper limit is 312.5.
async fn alerting_pull_request(server: &TestServer, label: &str) -> Inherited {
    pull_request(
        server,
        label,
        &thresholds(),
        [200.0, 200.0, 200.0, 400.0],
        400.0,
    )
    .await
}

const PULL_REQUEST_UPPER: [Option<f64>; 5] =
    [None, Some(250.0), Some(250.0), Some(250.0), Some(312.5)];

// Kills: a pull request alert drawn with limits only on the pull request's own run, because
// the runs it inherited from its start point carry the boundaries of the start point's
// threshold rather than its clone; and the start point's own alert drawn on the line.
#[tokio::test]
async fn console_alert_pull_request_draws_its_start_points_limits() {
    let server = TestServer::new_at(at(NOW)).await;
    let Inherited {
        fixture,
        main,
        pull_request,
    } = alerting_pull_request(&server, "prdetail").await;
    let main_alert = raised(&main, "alpha", r#"{"size":10}"#, "latency", false);
    let alert = raised(&pull_request, "alpha", r#"{"size":10}"#, "latency", false);
    assert_ne!(
        main_alert.threshold.uuid, alert.threshold.uuid,
        "the pull request alerts on its clone of main's threshold"
    );

    let detail = console_alert(&server, &fixture, alert.uuid).await;

    let perf = &detail.perf;
    let line = &perf.lines[0];
    assert_eq!(
        perf.branches[line.branch as usize].uuid,
        pull_request.branch.uuid
    );
    assert_eq!(
        perf.points
            .x
            .iter()
            .copied()
            .map(i64::from)
            .collect::<Vec<_>>(),
        millis_of(&[
            "2024-02-01T00:00:00Z",
            "2024-02-05T00:00:00Z",
            "2024-02-10T00:00:00Z",
            "2024-02-15T00:00:00Z",
            "2024-02-20T00:00:00Z",
        ])
    );
    assert_eq!(line.series.upper, Some(PULL_REQUEST_UPPER.to_vec()));
    assert_eq!(
        line.series.baseline,
        Some(vec![
            None,
            Some(200.0),
            Some(200.0),
            Some(200.0),
            Some(250.0)
        ])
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
    let model = &perf.models[line.model.expect("the threshold's model") as usize];
    assert_eq!(model.threshold, alert.threshold.uuid);
}

// Kills: a pull request alert's row in the list drawn with limits only on the pull request's
// own run, the start point's alert drawn on it, and a row that differs from its report page.
#[tokio::test]
async fn console_alerts_pull_request_rows_draw_their_start_points_limits() {
    let server = TestServer::new_at(at(NOW)).await;
    let Inherited {
        fixture,
        main,
        pull_request,
    } = alerting_pull_request(&server, "prlist").await;
    let alert = raised(&pull_request, "alpha", r#"{"size":10}"#, "latency", false);

    let alerts = console_alerts(&server, &fixture, "").await;

    assert_eq!(
        alerts
            .groups
            .iter()
            .map(|group| group.uuid)
            .collect::<Vec<_>>(),
        vec![pull_request.uuid, main.uuid]
    );
    let row = &alerts.groups[0].alerts[0].line;
    assert_eq!(row.alert.map(|alert| alert.uuid), Some(alert.uuid));
    assert_eq!(row.history.upper, Some(PULL_REQUEST_UPPER.to_vec()));
    assert_eq!(
        row.history
            .alerts
            .iter()
            .map(|point| (point.index, point.uuid))
            .collect::<Vec<_>>(),
        vec![(4, alert.uuid)],
        "main's alert on the fourth run is not the pull request's"
    );
    assert_rows_are_report_lines(&server, &fixture, &alerts, "").await;
}

// Kills: an inherited point that draws the limits of a threshold with other dimensions than
// the one the line follows, such as the bare threshold's beside the filtered one's clone, or
// a match on the measure alone.
#[tokio::test]
async fn console_alert_pull_request_takes_the_matching_threshold() {
    let server = TestServer::new_at(at(NOW)).await;
    // The bare threshold is the older and the looser; both alert on the pull request.
    let both = serde_json::json!({ "models": [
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
    let Inherited {
        fixture,
        pull_request,
        ..
    } = pull_request(&server, "prmatch", &both, [200.0; 4], 400.0).await;
    let filtered = raised(&pull_request, "alpha", r#"{"size":10}"#, "latency", true);
    let bare = raised(&pull_request, "alpha", r#"{"size":10}"#, "latency", false);
    let upper = |limit: f64| {
        Some(vec![
            None,
            Some(limit),
            Some(limit),
            Some(limit),
            Some(limit),
        ])
    };

    for (alert, limit) in [(filtered, 250.0), (bare, 300.0)] {
        let detail = console_alert(&server, &fixture, alert.uuid).await;
        let line = &detail.perf.lines[0];
        assert_eq!(line.series.upper, upper(limit));
        assert_eq!(
            line.series
                .alerts
                .iter()
                .map(|point| (point.index, point.uuid))
                .collect::<Vec<_>>(),
            vec![(4, alert.uuid)]
        );
    }

    let alerts = console_alerts(&server, &fixture, "").await;
    let group = alerts
        .groups
        .iter()
        .find(|group| group.uuid == pull_request.uuid)
        .expect("the pull request raised alerts");
    let mut rows = group
        .alerts
        .iter()
        .map(|row| {
            (
                row.line.alert.map(|alert| alert.uuid),
                row.line.history.upper.clone(),
            )
        })
        .collect::<Vec<_>>();
    rows.sort_by_key(|(uuid, _)| *uuid != Some(filtered.uuid));
    assert_eq!(
        rows,
        vec![
            (Some(filtered.uuid), upper(250.0)),
            (Some(bare.uuid), upper(300.0)),
        ],
        "one row per threshold, each with its own counterpart's limits"
    );
}

// Kills: a dismissed alert answered as active, a change time read from when it was
// raised, and a history whose alerting point keeps its old status.
#[tokio::test]
async fn console_alert_dismissed_answers_with_its_status() {
    let server = TestServer::new_at(at(NOW)).await;
    let Seeded { fixture, late, .. } = seeded(&server, "dismissed").await;
    let alert = raised(&late, "alpha", r#"{"size":10}"#, "latency", false);
    let resp = server
        .client
        .patch(server.api_url(&format!("/v0/console/projects/{}/alerts", fixture.slug)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&fixture.token),
        )
        .json(&serde_json::json!({ "status": "dismissed", "alerts": [alert.uuid] }))
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::OK);
    let updated: JsonUpdatedAlerts = resp.json().await.expect("Failed to parse the response");
    assert_eq!(updated.changed, 1);

    let detail = console_alert(&server, &fixture, alert.uuid).await;

    assert_eq!(
        (
            detail.status,
            i64::from(detail.created),
            i64::from(detail.modified)
        ),
        (
            AlertStatus::Dismissed,
            at("2024-02-25T00:00:00Z").timestamp_millis(),
            at(NOW).timestamp_millis()
        )
    );
    let point = detail.perf.lines[0]
        .series
        .alerts
        .iter()
        .find(|point| point.uuid == alert.uuid)
        .expect("the alerting point");
    assert_eq!(point.status, AlertStatus::Dismissed);
}

// Kills: an alert found through another project or served without a login, a private
// project's alert served to a reader without `view`, and a project key read on another
// project.
#[tokio::test]
async fn console_alert_needs_a_reader_of_its_project() {
    let server = TestServer::new_at(at(NOW)).await;
    let mine = fixture(&server, "alertmine").await;
    let theirs = fixture(&server, "alerttheirs").await;
    let outsider = server
        .signup("Outsider", "consolealertoutsider@example.com")
        .await;
    let mut alerts = Vec::new();
    for fixture in [&mine, &theirs] {
        post(
            &server,
            fixture,
            Post::main(
                "2024-02-01T00:00:00Z",
                "8000000000000000000000000000000000000001",
                STEADY,
            ),
        )
        .await;
        let report = post(
            &server,
            fixture,
            Post::main(
                "2024-02-10T00:00:00Z",
                "8000000000000000000000000000000000000002",
                SUBJECT,
            ),
        )
        .await;
        alerts.push(raised(&report, "alpha", r#"{"size":10}"#, "latency", false).uuid);
    }
    let (mine_alert, theirs_alert) = (alerts[0], alerts[1]);

    for alert in [theirs_alert, AlertUuid::new()] {
        let (status, _) = try_console_alert(&server, &mine.slug, alert, Some(&mine.token)).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{alert}");
    }
    let (status, text) =
        try_console_alert(&server, &theirs.slug, theirs_alert, Some(&theirs.token)).await;
    assert_eq!(status, StatusCode::OK, "{text}");

    let (status, _) = try_console_alert(&server, &mine.slug, mine_alert, None).await;
    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "a public project still needs a login"
    );
    let (status, text) =
        try_console_alert(&server, &mine.slug, mine_alert, Some(&outsider.token)).await;
    assert_eq!(status, StatusCode::OK, "{text}");

    set_visibility(&server, &mine, Visibility::Private);
    for token in [None, Some(outsider.token.as_str())] {
        let (status, _) = try_console_alert(&server, &mine.slug, mine_alert, token).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }
    let (status, text) =
        try_console_alert(&server, &mine.slug, mine_alert, Some(&mine.token)).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let mine_key = project_key(&server, &mine).await;
    let theirs_key = project_key(&server, &theirs).await;
    let (status, text) = try_console_alert(&server, &mine.slug, mine_alert, Some(&mine_key)).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let (status, _) = try_console_alert(&server, &mine.slug, mine_alert, Some(&theirs_key)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

/// Insert a changepoint on `alert`'s line at the version of `report`.
#[cfg(feature = "plus")]
fn insert_changepoint(
    server: &TestServer,
    report: &JsonReport,
    alert: &JsonAlert,
    state: ChangepointState,
) -> ChangepointUuid {
    let version_id = schema::report::table
        .filter(schema::report::uuid.eq(report.uuid))
        .select(schema::report::version_id)
        .first::<i32>(&mut server.db_conn())
        .expect("Failed to read the report's version");
    insert_changepoint_at(server, report, alert, version_id, state)
}

/// The version with the commit `hash`.
#[cfg(feature = "plus")]
fn version_of(server: &TestServer, hash: &str) -> i32 {
    schema::version::table
        .filter(schema::version::hash.eq(hash))
        .select(schema::version::id)
        .first::<i32>(&mut server.db_conn())
        .expect("Failed to read the version")
}

/// Insert a changepoint on `alert`'s line, on `report`'s head and testbed, at `version_id`.
#[cfg(feature = "plus")]
fn insert_changepoint_at(
    server: &TestServer,
    report: &JsonReport,
    alert: &JsonAlert,
    version_id: i32,
    state: ChangepointState,
) -> ChangepointUuid {
    let mut conn = server.db_conn();
    let (project_id, head_id, testbed_id) = schema::report::table
        .filter(schema::report::uuid.eq(report.uuid))
        .select((
            schema::report::project_id,
            schema::report::head_id,
            schema::report::testbed_id,
        ))
        .first::<(i32, i32, i32)>(&mut conn)
        .expect("Failed to read the report");
    let (variant_id, benchmark_id) = schema::variant::table
        .filter(schema::variant::uuid.eq(alert.variant.uuid))
        .select((schema::variant::id, schema::variant::benchmark_id))
        .first::<(i32, i32)>(&mut conn)
        .expect("Failed to read the variant");
    let measure_id = schema::measure::table
        .filter(schema::measure::uuid.eq(alert.threshold.measure.uuid))
        .select(schema::measure::id)
        .first::<i32>(&mut conn)
        .expect("Failed to read the measure");
    let (threshold_id, model_id) = schema::threshold::table
        .filter(schema::threshold::uuid.eq(alert.threshold.uuid))
        .select((schema::threshold::id, schema::threshold::model_id))
        .first::<(i32, Option<i32>)>(&mut conn)
        .expect("Failed to read the threshold");
    let changepoint = ChangepointUuid::new();
    diesel::insert_into(schema::changepoint::table)
        .values((
            schema::changepoint::uuid.eq(changepoint),
            schema::changepoint::project_id.eq(project_id),
            schema::changepoint::head_id.eq(head_id),
            schema::changepoint::testbed_id.eq(testbed_id),
            schema::changepoint::spec_id.eq(None::<i32>),
            schema::changepoint::benchmark_id.eq(benchmark_id),
            schema::changepoint::variant_id.eq(variant_id),
            schema::changepoint::measure_id.eq(measure_id),
            schema::changepoint::metric.eq("value"),
            schema::changepoint::version_id.eq(version_id),
            schema::changepoint::threshold_id.eq(threshold_id),
            // The read draws no model, so the threshold's own stands in for a changepoint model.
            schema::changepoint::model_id.eq(model_id.expect("a model")),
            schema::changepoint::mean_before.eq(10.0),
            schema::changepoint::mean_after.eq(12.0),
            schema::changepoint::stddev_before.eq(1.0),
            schema::changepoint::stddev_after.eq(1.0),
            schema::changepoint::pvalue.eq(0.000_1),
            schema::changepoint::tstatistic.eq(Some(-5.0)),
            schema::changepoint::degrees_of_freedom.eq(10),
            schema::changepoint::status.eq(state),
            schema::changepoint::created.eq(at(NOW)),
            schema::changepoint::modified.eq(at(NOW)),
        ))
        .execute(&mut conn)
        .expect("Failed to insert a changepoint");
    changepoint
}

/// The late report's alert on latency with no parameters.
#[cfg(feature = "plus")]
fn latency_alert(late: &JsonReport) -> &JsonAlert {
    late.alerts
        .as_ref()
        .expect("the report's alerts")
        .iter()
        .find(|alert| {
            alert.threshold.measure.slug.to_string() == "latency"
                && alert.threshold.parameters.is_none()
        })
        .expect("an alert on latency")
}

// Kills: an alert's line that leaves off the changepoints on it, as another plot's line marks them.
#[cfg(feature = "plus")]
#[tokio::test]
async fn console_alert_marks_the_changepoints_on_its_line() {
    let server = TestServer::new_at(at(NOW)).await;
    let Seeded {
        fixture,
        early,
        late,
        ..
    } = seeded(&server, "changepoint").await;
    let alert = latency_alert(&late);
    let changepoint = insert_changepoint(&server, &early, alert, ChangepointState::Active);

    let detail = console_alert(&server, &fixture, alert.uuid).await;
    assert_eq!(
        detail.perf.lines[0]
            .changepoints
            .iter()
            .map(|marked| marked.uuid)
            .collect::<Vec<_>>(),
        vec![changepoint]
    );
}

// Kills: a row of the alerts list, as a run's alerts draw it, whose history leaves off its line's
// active or dismissed changepoints, marks a silenced one, or puts them out of version order.
#[cfg(feature = "plus")]
#[tokio::test]
async fn console_alerts_rows_mark_the_changepoints_on_their_lines() {
    let server = TestServer::new_at(at(NOW)).await;
    let Seeded {
        fixture,
        early,
        late,
        ..
    } = seeded(&server, "rowchangepoints").await;
    let alert = latency_alert(&late);
    let dismissed = insert_changepoint(&server, &late, alert, ChangepointState::Dismissed);
    let active = insert_changepoint(&server, &early, alert, ChangepointState::Active);
    insert_changepoint(&server, &early, alert, ChangepointState::Silenced);

    let alerts = console_alerts(&server, &fixture, "").await;
    let row = alerts
        .groups
        .iter()
        .flat_map(|group| &group.alerts)
        .find(|row| row.line.alert.map(|raised| raised.uuid) == Some(alert.uuid))
        .expect("the alert's row");
    assert_eq!(
        row.line
            .changepoints
            .iter()
            .map(|marked| (marked.uuid, marked.status))
            .collect::<Vec<_>>(),
        vec![
            (active, ChangepointStatus::Active),
            (dismissed, ChangepointStatus::Dismissed)
        ]
    );
}

// Kills: a threshold's alert rows, as its page draws them, whose history leaves off its line's
// changepoints, or thins away the point a changepoint's glyph sits on.
#[cfg(feature = "plus")]
#[tokio::test]
async fn console_threshold_alert_rows_mark_their_changepoints_and_keep_their_points() {
    let server = TestServer::new_at(at(NOW)).await;
    let Seeded { fixture, late, .. } = seeded(&server, "thresholdchangepoints").await;
    let alert = latency_alert(&late);
    // Thinned to 4, the late report's line keeps neither the second steady point nor its version.
    let steady = version_of(&server, "1000000000000000000000000000000000000002");
    let active = insert_changepoint_at(&server, &late, alert, steady, ChangepointState::Active);
    let dismissed = insert_changepoint(&server, &late, alert, ChangepointState::Dismissed);

    let alerts = console_alerts(
        &server,
        &fixture,
        &format!(
            "?thresholds={}&status=all&window=60&points=4",
            alert.threshold.uuid
        ),
    )
    .await;
    let (group, row) = alerts
        .groups
        .iter()
        .find_map(|group| {
            group
                .alerts
                .iter()
                .find(|row| row.line.alert.map(|raised| raised.uuid) == Some(alert.uuid))
                .map(|row| (group, row))
        })
        .expect("the alert's row");
    assert_eq!(
        row.line
            .changepoints
            .iter()
            .map(|marked| (marked.uuid, marked.status))
            .collect::<Vec<_>>(),
        vec![
            (active, ChangepointStatus::Active),
            (dismissed, ChangepointStatus::Dismissed)
        ]
    );
    assert!(row.line.history.index.is_some(), "the history is thinned");
    let history = &row.line.history;
    let drawn_versions = (0..history.y.len())
        .filter(|position| history.y[*position].is_some())
        .map(|position| {
            let point = history
                .index
                .as_ref()
                .map_or(position, |index| index[position] as usize);
            group.points.report[point]
        })
        .map(|report| alerts.reports[report as usize].version)
        .collect::<Vec<_>>();
    for marked in &row.line.changepoints {
        assert!(
            drawn_versions.contains(&marked.version),
            "the point at version {} holds a changepoint's glyph: {drawn_versions:?}",
            marked.version
        );
    }
}

/// The changepoints marked on the row of `alert` in the alerts list.
#[cfg(feature = "plus")]
fn row_changepoints(alerts: &JsonConsoleAlerts, alert: &JsonAlert) -> Vec<ChangepointUuid> {
    alerts
        .groups
        .iter()
        .flat_map(|group| &group.alerts)
        .find(|row| row.line.alert.map(|raised| raised.uuid) == Some(alert.uuid))
        .expect("the alert's row")
        .line
        .changepoints
        .iter()
        .map(|marked| marked.uuid)
        .collect()
}

// Kills: a row on one testbed that marks a changepoint found on another testbed, at a version both
// testbeds ran.
#[cfg(feature = "plus")]
#[tokio::test]
async fn console_alerts_rows_keep_their_testbeds_changepoints() {
    // The version `arm` ran first, which `localhost` runs too.
    const SHARED: &str = "2000000000000000000000000000000000000001";
    let server = TestServer::new_at(at(NOW)).await;
    let Seeded {
        fixture,
        early,
        arm,
        ..
    } = seeded(&server, "testbedchangepoints").await;
    post(
        &server,
        &fixture,
        Post::main("2024-02-01T12:00:00Z", SHARED, STEADY),
    )
    .await;
    let shared = version_of(&server, SHARED);
    let on_arm = latency_alert(&arm);
    let on_localhost = early
        .alerts
        .as_ref()
        .expect("the report's alerts")
        .iter()
        .find(|alert| {
            alert.variant.uuid == on_arm.variant.uuid
                && alert.threshold.measure.uuid == on_arm.threshold.measure.uuid
        })
        .expect("an alert on the same line on localhost");
    let arm_changepoint =
        insert_changepoint_at(&server, &arm, on_arm, shared, ChangepointState::Active);
    let localhost_changepoint =
        insert_changepoint_at(&server, &early, on_arm, shared, ChangepointState::Active);

    let alerts = console_alerts(&server, &fixture, "").await;
    assert_eq!(row_changepoints(&alerts, on_arm), vec![arm_changepoint]);
    assert_eq!(
        row_changepoints(&alerts, on_localhost),
        vec![localhost_changepoint]
    );
}

// Kills a dismiss that another connection's lock held out past the busy timeout answered as a
// non-retryable conflict, or as a panic in a debug build, and a retry once the lock is gone that
// still fails.
#[tokio::test]
async fn console_alerts_dismiss_behind_a_held_lock_is_retryable() {
    let server = TestServer::new_with_busy_timeout(std::time::Duration::from_millis(100)).await;
    let user = server
        .signup("Locked", "consolealertslocked@example.com")
        .await;
    let org = server.create_org(&user, "Locked Alerts").await;
    let project = server.create_project(&user, &org, "Locked Alerts").await;
    let dismiss = || {
        server
            .client
            .patch(server.api_url(&format!("/v0/console/projects/{}/alerts", project.slug)))
            .header(
                bencher_json::AUTHORIZATION,
                bencher_json::bearer_header(&user.token),
            )
            .json(&serde_json::json!({ "status": "dismissed", "alerts": [AlertUuid::new()] }))
            .send()
    };

    let lock = server.hold_the_write_lock();
    assert_database_locked(dismiss().await.expect("Request failed")).await;
    drop(lock);
    let resp = dismiss().await.expect("Request failed");
    assert_eq!(resp.status(), StatusCode::OK);
}
