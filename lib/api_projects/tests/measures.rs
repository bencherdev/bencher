#![expect(
    clippy::expect_used,
    clippy::tests_outside_test_module,
    clippy::uninlined_format_args,
    reason = "integration test file"
)]
//! Integration tests for project measure endpoints.

use std::collections::BTreeMap;

use bencher_api_tests::{TestServer, TestUser, helpers::get_project_id};
use bencher_json::{
    JsonMeasure, JsonMeasures, JsonReport, MeasureBetter,
    project::measure::built_in::{self, http::Responses},
};
use bencher_schema::{MIGRATIONS, context::DbConnection, schema};
use diesel::{QueryDsl as _, RunQueryDsl as _, connection::SimpleConnection as _};
use diesel_migrations::MigrationHarness as _;
use http::StatusCode;
use serde_json::{Value, json};

// GET /v0/projects/{project}/measures - list measures
#[tokio::test]
async fn measures_list() {
    let server = TestServer::new().await;
    let user = server.signup("Test User", "measurelist@example.com").await;
    let org = server.create_org(&user, "Measure Org").await;
    let project = server.create_project(&user, &org, "Measure Project").await;

    let project_slug: &str = project.slug.as_ref();
    let resp = server
        .client
        .get(server.api_url(&format!("/v0/projects/{}/measures", project_slug)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .send()
        .await
        .expect("Request failed");

    assert_eq!(resp.status(), StatusCode::OK);
    let _measures: JsonMeasures = resp.json().await.expect("Failed to parse response");
}

// POST /v0/projects/{project}/measures - create measure
#[tokio::test]
async fn measures_create() {
    let server = TestServer::new().await;
    let user = server
        .signup("Test User", "measurecreate@example.com")
        .await;
    let org = server.create_org(&user, "Measure Create Org").await;
    let project = server
        .create_project(&user, &org, "Measure Create Project")
        .await;

    let body = serde_json::json!({
        "name": "Latency",
        "slug": "latency",
        "units": "ns"
    });

    let project_slug: &str = project.slug.as_ref();
    let resp = server
        .client
        .post(server.api_url(&format!("/v0/projects/{}/measures", project_slug)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&body)
        .send()
        .await
        .expect("Request failed");

    assert_eq!(resp.status(), StatusCode::CREATED);
    let measure: JsonMeasure = resp.json().await.expect("Failed to parse response");
    assert_eq!(measure.name.as_ref(), "Latency");
}

// POST /v0/projects/{project}/measures - create with auto-generated slug
#[tokio::test]
async fn measures_create_auto_slug() {
    let server = TestServer::new().await;
    let user = server
        .signup("Test User", "measureautoslug@example.com")
        .await;
    let org = server.create_org(&user, "Measure AutoSlug Org").await;
    let project = server
        .create_project(&user, &org, "Measure AutoSlug Project")
        .await;

    // Slug is optional - will be auto-generated from name
    let body = serde_json::json!({
        "name": "Throughput",
        "units": "ops/sec"
    });

    let project_slug: &str = project.slug.as_ref();
    let resp = server
        .client
        .post(server.api_url(&format!("/v0/projects/{}/measures", project_slug)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&body)
        .send()
        .await
        .expect("Request failed");

    assert_eq!(resp.status(), StatusCode::CREATED);
}

// DELETE /v0/projects/{project}/measures/{measure} - delete measure
#[tokio::test]
async fn measures_delete() {
    let server = TestServer::new().await;
    let user = server
        .signup("Test User", "measuredelete@example.com")
        .await;
    let org = server.create_org(&user, "Measure Delete Org").await;
    let project = server
        .create_project(&user, &org, "Measure Delete Project")
        .await;

    let body = serde_json::json!({
        "name": "Delete Measure",
        "slug": "delete-measure",
        "units": "ms"
    });

    let project_slug: &str = project.slug.as_ref();
    let create_resp = server
        .client
        .post(server.api_url(&format!("/v0/projects/{}/measures", project_slug)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&body)
        .send()
        .await
        .expect("Request failed");
    assert_eq!(create_resp.status(), StatusCode::CREATED);

    let resp = server
        .client
        .delete(server.api_url(&format!(
            "/v0/projects/{}/measures/delete-measure",
            project_slug
        )))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .send()
        .await
        .expect("Request failed");

    assert_eq!(resp.status(), StatusCode::NO_CONTENT);
}

// POST, GET, and PATCH /v0/projects/{project}/measures - a measure keeps the direction it was
// created with or set to, an update without the key keeps it, and `null` clears it
// Kills: a direction the API drops on create or update, an update that clears it when the key is
// missing, and a `null` that leaves it set.
#[tokio::test]
async fn measures_keep_set_and_clear_their_direction() {
    let server = TestServer::new().await;
    let api = Api::new(&server, "measurebetter").await;

    let (status, created) = api
        .post(
            "measures",
            json!({ "name": "Speed", "slug": "speed", "units": "ops/s", "better": "higher" }),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(created["better"], "higher");
    assert_eq!(
        api.measure("speed").await.better,
        Some(MeasureBetter::Higher)
    );

    for (body, better) in [
        (json!({ "better": "lower" }), Some(MeasureBetter::Lower)),
        (json!({ "name": "Speed Two" }), Some(MeasureBetter::Lower)),
        (json!({ "better": null }), None),
        (json!({ "units": "op/s" }), None),
        (
            json!({ "better": "higher", "name": "Speed" }),
            Some(MeasureBetter::Higher),
        ),
    ] {
        let (status, patched) = api.patch("measures/speed", body.clone()).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(patched["better"], json!(better), "{body}");
        assert_eq!(api.measure("speed").await.better, better, "{body}");
    }

    let (status, plain) = api
        .post("measures", json!({ "name": "Plain", "units": "things" }))
        .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(plain["better"], Value::Null);

    let (status, _) = api
        .post(
            "measures",
            json!({ "name": "Odd", "units": "things", "better": "sideways" }),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

// POST /v0/projects/{project}/reports - a report that creates a built-in measure gives it the
// adapter's direction, and never changes the direction of a measure that already exists
// Kills: a built-in measure created without its direction, a measure that is not built in given
// one, and a report that writes the adapter's direction over one the user set or cleared.
#[tokio::test]
async fn reports_give_a_direction_only_to_the_measures_they_create() {
    let server = TestServer::new().await;
    let api = Api::new(&server, "measureadapter").await;

    api.report(&["latency", "throughput", "my-measure"], 1, 10.0)
        .await;
    assert_eq!(
        api.measure("latency").await.better,
        Some(MeasureBetter::Lower)
    );
    assert_eq!(
        api.measure("throughput").await.better,
        Some(MeasureBetter::Higher)
    );
    assert_eq!(api.measure("my-measure").await.better, None);

    for (slug, body) in [
        ("latency", json!({ "better": "higher" })),
        ("throughput", json!({ "better": null })),
    ] {
        let (status, _) = api.patch(&format!("measures/{slug}"), body).await;
        assert_eq!(status, StatusCode::OK);
    }
    api.report(&["latency", "throughput"], 2, 10.0).await;
    assert_eq!(
        api.measure("latency").await.better,
        Some(MeasureBetter::Higher)
    );
    assert_eq!(api.measure("throughput").await.better, None);

    let own = Api::new(&server, "measureown").await;
    let (status, _) = own
        .post(
            "measures",
            json!({ "name": "Latency", "slug": "latency", "units": "nanoseconds (ns)" }),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);
    own.report(&["latency"], 1, 10.0).await;
    assert_eq!(own.measure("latency").await.better, None);
}

// POST /v0/projects/{project}/reports - the same reports raise the same alerts and boundaries
// whatever direction the measure says, or none
// Kills: a direction that moves a boundary, raises or drops an alert, or changes its limit.
#[tokio::test]
async fn a_direction_changes_no_alert_and_no_boundary() {
    let server = TestServer::new().await;
    let mut outcomes = Vec::new();
    for better in [None, Some("lower"), Some("higher")] {
        let label = format!("measurealert{}", better.unwrap_or("none"));
        let api = Api::new(&server, &label).await;
        let mut measure = json!({ "name": "Latency", "slug": "latency", "units": "ns" });
        if let Some(better) = better {
            measure["better"] = better.into();
        }
        let (status, _) = api.post("measures", measure).await;
        assert_eq!(status, StatusCode::CREATED);
        // The first report creates the branch and the testbed that the threshold names.
        let mut outcome = vec![Outcome::of(&api.report(&["latency"], 1, 10.0).await)];
        let (status, _) = api
            .post(
                "thresholds",
                json!({
                    "branch": "main",
                    "testbed": "localhost",
                    "measure": "latency",
                    "test": "t_test",
                    "min_sample_size": 2,
                    "max_sample_size": 64,
                    "lower_boundary": 0.98,
                    "upper_boundary": 0.98,
                }),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{label}");

        for (day, value) in [10.1, 9.9, 10.0, 10.2, 0.01, 1000.0, 9.8]
            .into_iter()
            .enumerate()
        {
            let report = api.report(&["latency"], day + 2, value).await;
            outcome.push(Outcome::of(&report));
        }
        outcomes.push((label, outcome));
    }

    let ((_, plain), directed) = outcomes.split_first().expect("Three projects");
    let limits = plain
        .iter()
        .flat_map(|outcome| outcome.alerts.iter().map(|(_, limit, _)| limit.clone()))
        .collect::<Vec<_>>();
    assert_eq!(
        limits,
        [json!("lower"), json!("upper")],
        "each outlier raises an alert: {plain:?}"
    );
    for (label, outcome) in directed {
        assert_eq!(outcome, plain, "{label}");
    }
}

// The measure migration and every migration after it - each measure that matches a built-in
// measure by both its slug and its units takes that measure's direction, every other measure stays
// unknown, and the migrations revert and apply again with the same result. A built-in measure added
// later passes only when a later migration backfills it.
// Kills: a built-in measure no migration gives its direction, a guess made from the slug alone or
// the units alone, and a down migration that leaves the column behind.
#[tokio::test]
async fn migration_backfills_the_direction_of_built_in_measures() {
    let server = TestServer::new().await;
    let built_ins = Api::new(&server, "migrationbuiltin").await;
    let others = Api::new(&server, "migrationothers").await;
    let built_ins_id = get_project_id(&server, &built_ins.slug);
    let others_id = get_project_id(&server, &others.slug);

    let mut expected = BTreeMap::new();
    let mut every = built_in::ALL
        .iter()
        .map(|built_in| (built_in.slug.to_owned(), built_in.units, built_in.better))
        .collect::<Vec<_>>();
    every.extend(
        Responses::CODES
            .iter()
            .map(|code| (Responses::slug(*code), Responses::UNITS_STR, None)),
    );
    for (slug, units, better) in every {
        if let Some(seen) = expected.insert((built_ins_id, slug.clone(), units), better) {
            assert_eq!(seen, better, "{slug} in {units} has two directions");
        }
    }
    let latency = built_in::ALL
        .iter()
        .find(|built_in| built_in.slug == "latency")
        .expect("Latency is built in");
    for (slug, units) in [
        ("latency", "milliseconds (ms)"),
        ("throughput", latency.units),
        ("my-measure", latency.units),
    ] {
        expected.insert((others_id, slug.to_owned(), units), None);
    }

    let mut conn = server.db_conn();
    revert_measure_better(&mut conn);
    let inserts = expected
        .keys()
        .map(|(project_id, slug, units)| {
            format!(
                "INSERT INTO measure(uuid, project_id, name, slug, units, created, modified) VALUES ('{uuid}', {project_id}, '{slug}', '{slug}', '{units}', 0, 0);",
                uuid = bencher_json::MeasureUuid::new(),
                units = units.replace('\'', "''"),
            )
        })
        .collect::<Vec<_>>()
        .concat();
    conn.batch_execute(&inserts)
        .expect("Failed to insert the measures");
    apply_migrations(&mut conn);

    let expected = expected
        .into_iter()
        .map(|((project_id, slug, _), better)| ((project_id, slug), better))
        .collect::<BTreeMap<_, _>>();
    assert_eq!(directions(&mut conn), expected);

    revert_measure_better(&mut conn);
    assert!(
        conn.batch_execute("SELECT better FROM measure").is_err(),
        "the down migration drops the column"
    );
    apply_migrations(&mut conn);
    assert_eq!(directions(&mut conn), expected);
}

/// The direction of every measure, by its project and its slug.
fn directions(conn: &mut DbConnection) -> BTreeMap<(i32, String), Option<MeasureBetter>> {
    schema::measure::table
        .select((
            schema::measure::project_id,
            schema::measure::slug,
            schema::measure::better,
        ))
        .load::<(i32, String, Option<MeasureBetter>)>(conn)
        .expect("Failed to load the measures")
        .into_iter()
        .map(|(project_id, slug, better)| ((project_id, slug), better))
        .collect()
}

/// Revert every migration down to and including the measure direction migration.
fn revert_measure_better(conn: &mut DbConnection) {
    const MEASURE_BETTER_MIGRATION: &str = "20261217100000";

    conn.batch_execute("PRAGMA foreign_keys = OFF")
        .expect("Failed to disable foreign keys");
    loop {
        let version = conn
            .revert_last_migration(MIGRATIONS)
            .expect("Failed to revert a migration");
        if version.to_string() == MEASURE_BETTER_MIGRATION {
            break;
        }
    }
    conn.batch_execute("PRAGMA foreign_keys = ON")
        .expect("Failed to enable foreign keys");
}

fn apply_migrations(conn: &mut DbConnection) {
    conn.batch_execute("PRAGMA foreign_keys = OFF")
        .expect("Failed to disable foreign keys");
    conn.run_pending_migrations(MIGRATIONS)
        .expect("Failed to apply the migrations");
    conn.batch_execute("PRAGMA foreign_keys = ON")
        .expect("Failed to enable foreign keys");
}

/// What a report's thresholds made of it: each metric's value and boundaries, and each alert's
/// value, limit, and boundary.
#[derive(Debug, PartialEq)]
struct Outcome {
    boundaries: Vec<(f64, Vec<Value>)>,
    alerts: Vec<(f64, Value, Value)>,
}

impl Outcome {
    fn of(report: &JsonReport) -> Self {
        let boundaries = report
            .results
            .iter()
            .flatten()
            .flatten()
            .flat_map(|result| &result.measures)
            .flat_map(|report_measure| &report_measure.metrics)
            .map(|metric| {
                (
                    metric.value.0,
                    metric
                        .boundaries
                        .iter()
                        .map(|check| json!(check.boundary))
                        .collect(),
                )
            })
            .collect();
        let alerts = report
            .alerts
            .iter()
            .flatten()
            .map(|alert| (alert.value.0, json!(alert.limit), json!(alert.boundary)))
            .collect();
        Self { boundaries, alerts }
    }
}

/// One user's BMF version 0 project, and the requests the tests make in it.
struct Api<'s> {
    server: &'s TestServer,
    user: TestUser,
    slug: String,
}

impl<'s> Api<'s> {
    async fn new(server: &'s TestServer, label: &str) -> Self {
        let user = server
            .signup("Test User", &format!("{label}@example.com"))
            .await;
        let org = server.create_org(&user, &format!("Org {label}")).await;
        let project = server
            .create_v0_project(&user, &org, &format!("Project {label}"))
            .await;
        Self {
            server,
            user,
            slug: project.slug.to_string(),
        }
    }

    async fn post(&self, path: &str, body: Value) -> (StatusCode, Value) {
        let resp = self
            .server
            .client
            .post(self.url(path))
            .header(
                bencher_json::AUTHORIZATION,
                bencher_json::bearer_header(&self.user.token),
            )
            .json(&body)
            .send()
            .await
            .expect("Request failed");
        let status = resp.status();
        (status, resp.json().await.unwrap_or(Value::Null))
    }

    async fn patch(&self, path: &str, body: Value) -> (StatusCode, Value) {
        let resp = self
            .server
            .client
            .patch(self.url(path))
            .header(
                bencher_json::AUTHORIZATION,
                bencher_json::bearer_header(&self.user.token),
            )
            .json(&body)
            .send()
            .await
            .expect("Request failed");
        let status = resp.status();
        (status, resp.json().await.unwrap_or(Value::Null))
    }

    async fn measure(&self, slug: &str) -> JsonMeasure {
        let resp = self
            .server
            .client
            .get(self.url(&format!("measures/{slug}")))
            .header(
                bencher_json::AUTHORIZATION,
                bencher_json::bearer_header(&self.user.token),
            )
            .send()
            .await
            .expect("Request failed");
        assert_eq!(resp.status(), StatusCode::OK, "GET measure {slug}");
        resp.json().await.expect("Failed to parse the measure")
    }

    /// A report on day `day` of one benchmark with `value` for each of `measures`.
    async fn report(&self, measures: &[&str], day: usize, value: f64) -> JsonReport {
        let results = measures
            .iter()
            .map(|measure| ((*measure).to_owned(), json!({ "value": value })))
            .collect::<serde_json::Map<_, _>>();
        let results = json!({ "own-benchmark": results });
        let (status, report) = self
            .post(
                "reports",
                json!({
                    "branch": "main",
                    "testbed": "localhost",
                    "start_time": format!("2024-01-{day:02}T00:00:00Z"),
                    "end_time": format!("2024-01-{day:02}T00:01:00Z"),
                    "results": [results.to_string()],
                }),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "POST report {day}: {report}");
        serde_json::from_value(report).expect("Failed to parse the report")
    }

    fn url(&self, path: &str) -> String {
        self.server
            .api_url(&format!("/v0/projects/{}/{path}", self.slug))
    }
}
