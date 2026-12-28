#![expect(
    clippy::expect_used,
    clippy::tests_outside_test_module,
    reason = "integration test file"
)]
//! Integration tests for project measure endpoints.

use std::collections::BTreeMap;

use bencher_api_tests::{TestServer, TestUser, helpers::get_project_id};
use bencher_json::{
    JsonMeasure, JsonMeasures, JsonReport, MeasureBetter, Scale,
    project::measure::built_in::{self, http::Responses},
};
use bencher_schema::{MIGRATIONS, context::DbConnection, schema};
use diesel::{QueryDsl as _, RunQueryDsl as _, connection::SimpleConnection as _};
use diesel_migrations::MigrationHarness as _;
use http::{Method, StatusCode};
use serde_json::{Value, json};

// GET, POST, and DELETE /v0/projects/{project}/measures - list, create with a slug and without
// one, and delete, on one project
#[tokio::test]
async fn measures_crud() {
    let server = TestServer::new().await;
    let user = server.signup("Test User", "measurecrud@example.com").await;
    let org = server.create_org(&user, "Measure Org").await;
    let project = server.create_project(&user, &org, "Measure Project").await;
    let path = format!("/v0/projects/{}/measures", project.slug);
    let send = |method: Method, path: String, body: Option<Value>| {
        let mut request = server.client.request(method, server.api_url(&path)).header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        );
        if let Some(body) = body {
            request = request.json(&body);
        }
        request.send()
    };

    let resp = send(Method::GET, path.clone(), None)
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::OK);
    let _measures: JsonMeasures = resp.json().await.expect("Failed to parse response");

    let body = json!({
        "name": "Latency",
        "slug": "latency",
        "units": "ns"
    });
    let resp = send(Method::POST, path.clone(), Some(body))
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::CREATED);
    let measure: JsonMeasure = resp.json().await.expect("Failed to parse response");
    assert_eq!(measure.name.as_ref(), "Latency");

    // Slug is optional - will be auto-generated from name
    let body = json!({
        "name": "Throughput",
        "units": "ops/sec"
    });
    let resp = send(Method::POST, path.clone(), Some(body))
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::CREATED);

    let resp = send(Method::DELETE, format!("{path}/latency"), None)
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);
    let resp = send(Method::GET, format!("{path}/latency"), None)
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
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

// POST, GET, and PATCH /v0/projects/{project}/measures - a new measure takes the default scale for
// its units unless it is sent one, and an update sets it, clears it, puts the default back, or
// leaves it as it was, which new units do not
// Kills: a scale the API drops or keeps out of order, an empty one read as none sent, a `null`
// read as no change, steps kept for units they do not convert, and steps lost to units that are
// sent again as they were.
#[tokio::test]
async fn measures_take_keep_and_reset_their_scale() {
    const BYTES: &str = "bytes (B)";
    const SECONDS: &str = "seconds (s)";
    let server = TestServer::new().await;
    let api = Api::new(&server, "measurescale").await;
    let default = |units: &str| Scale::for_units(&units.parse().expect("Units"));
    let none = "[]".parse::<Scale>().expect("No steps");
    let kibi = json!([
        { "factor": 1_048_576.0, "units": "mebibytes (MiB)" },
        { "factor": 1024.0, "units": "kibibytes (KiB)" },
    ]);
    let kibi_scale = serde_json::from_value::<Scale>(kibi.clone()).expect("Steps");

    for (name, units, sent, scale) in [
        ("own", "things", None, none.clone()),
        ("seconds", SECONDS, None, default(SECONDS)),
        ("null", SECONDS, Some(Value::Null), default(SECONDS)),
        ("empty", SECONDS, Some(json!([])), none.clone()),
        ("size", BYTES, Some(kibi.clone()), kibi_scale.clone()),
    ] {
        let mut body = json!({ "name": name, "units": units });
        if let Some(sent) = sent {
            body["scale"] = sent;
        }
        let (status, created) = api.post("measures", body).await;
        assert_eq!(status, StatusCode::CREATED, "{name}");
        assert_eq!(created["scale"], json!(scale), "{name}");
        assert_eq!(api.measure(name).await.scale, Some(scale), "{name}");
    }

    for (body, scale) in [
        (json!({ "better": "lower" }), &kibi_scale),
        (json!({ "units": BYTES, "better": null }), &kibi_scale),
        (json!({ "scale": null }), &default(BYTES)),
        (json!({ "scale": [], "better": "lower" }), &none),
        (json!({ "scale": kibi, "better": null }), &kibi_scale),
        (json!({ "units": SECONDS }), &default(SECONDS)),
        (json!({ "units": "things" }), &none),
        (json!({ "units": BYTES, "scale": kibi }), &kibi_scale),
        (
            json!({ "units": SECONDS, "scale": null, "better": null }),
            &default(SECONDS),
        ),
        (json!({ "units": BYTES, "scale": [] }), &none),
        (json!({ "units": BYTES }), &none),
    ] {
        let (status, patched) = api.patch("measures/size", body.clone()).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(patched["scale"], json!(scale), "{body}");
        assert_eq!(
            api.measure("size").await.scale.as_ref(),
            Some(scale),
            "{body}"
        );
    }
}

// POST and PATCH /v0/projects/{project}/measures - a step that prints as the measure's own units
// do is refused, by the units the write leaves the measure in, and changes nothing
// Kills: a scale checked only against its own steps, or against the units an update replaces, and
// a refused update that writes its other fields.
#[tokio::test]
async fn measures_refuse_a_scale_that_prints_as_their_own_units() {
    let server = TestServer::new().await;
    let api = Api::new(&server, "measurescaleown").await;
    let kilo = json!([{ "factor": 1000.0, "units": "kilobytes (KB)" }]);

    let (status, refused) = api
        .post(
            "measures",
            json!({ "name": "Size", "units": "KB", "scale": kilo }),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(refused["error_code"], "invalid_body");

    let (status, _) = api
        .post(
            "measures",
            json!({ "name": "Size", "units": "bytes (B)", "scale": kilo }),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);
    for body in [
        json!({ "name": "Other", "scale": [{ "factor": 0.125, "units": "bits (B)" }] }),
        json!({ "units": "KB", "better": "lower", "scale": kilo }),
    ] {
        let (status, refused) = api.patch("measures/size", body.clone()).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(refused["error_code"], "invalid_body", "{body}");
        let measure = json!(api.measure("size").await);
        assert_eq!(
            [
                &measure["name"],
                &measure["units"],
                &measure["better"],
                &measure["scale"]
            ],
            [&json!("Size"), &json!("bytes (B)"), &Value::Null, &kilo],
            "{body}"
        );
    }
    let (status, _) = api
        .patch("measures/size", json!({ "units": "KB", "scale": [] }))
        .await;
    assert_eq!(status, StatusCode::OK);
}

// POST /v0/projects/{project}/reports - a report gives a measure it creates the default scale for
// its units, and never changes the scale of one that exists, which the report and the console's
// response then carry
// Kills: a measure created with no scale, a report that writes the default over the user's steps,
// and a response that leaves the scale out.
#[tokio::test]
async fn reports_never_change_the_scale_of_a_measure() {
    let server = TestServer::new().await;
    let api = Api::new(&server, "measurescalereport").await;
    let slugs = ["latency", "my-measure", "throughput"];
    api.report(&slugs, 1, 10.0).await;
    for slug in slugs {
        let measure = api.measure(slug).await;
        assert_eq!(
            measure.scale,
            Some(Scale::for_units(&measure.units)),
            "{slug}"
        );
    }

    let own = json!([{ "factor": 12.0, "units": "dozens" }]);
    for (slug, scale) in [
        ("latency", json!([])),
        ("my-measure", own.clone()),
        ("throughput", own.clone()),
    ] {
        let body = json!({ "scale": scale });
        let (status, _) = api.patch(&format!("measures/{slug}"), body).await;
        assert_eq!(status, StatusCode::OK, "{slug}");
    }
    let report = api.report(&slugs, 2, 10.0).await;
    let expected = BTreeMap::from([
        ("latency", json!([])),
        ("my-measure", own.clone()),
        ("throughput", own),
    ]);
    let reported = json!(report);
    let reported = reported["results"][0][0]["measures"]
        .as_array()
        .expect("Measures")
        .iter()
        .map(|report_measure| &report_measure["measure"]);
    let console = api
        .get(&server.api_url(&format!(
            "/v0/console/projects/{}/reports/{}",
            api.slug, report.uuid
        )))
        .await;
    let console = console["measures"].as_array().expect("Measures").iter();
    for measures in [reported.collect::<Vec<_>>(), console.collect()] {
        let scales = measures
            .into_iter()
            .map(|measure| {
                (
                    measure["slug"].as_str().expect("Slug"),
                    measure["scale"].clone(),
                )
            })
            .collect::<BTreeMap<_, _>>();
        assert_eq!(scales, expected);
    }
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
    revert_to(&mut conn, MEASURE_BETTER_MIGRATION);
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

    revert_to(&mut conn, MEASURE_BETTER_MIGRATION);
    assert!(
        conn.batch_execute("SELECT better FROM measure").is_err(),
        "the down migration drops the column"
    );
    apply_migrations(&mut conn);
    assert_eq!(directions(&mut conn), expected);
}

// A migration cannot distinguish a lower direction set by the user from one it backfilled.
#[tokio::test]
async fn migration_preserves_custom_haskell_criterion_directions() {
    let server = TestServer::new().await;
    let api = Api::new(&server, "criterionbetter").await;
    for (slug, units, better) in [
        ("gc-wall-time", "milliseconds (ms)", None),
        (
            "gc-cpu-time",
            "nanoseconds (ns)",
            Some(MeasureBetter::Higher),
        ),
        (
            "mutator-wall-time",
            "nanoseconds (ns)",
            Some(MeasureBetter::Lower),
        ),
    ] {
        let (status, _) = api
            .post(
                "measures",
                json!({ "name": slug, "slug": slug, "units": units, "better": better }),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED);
    }

    let mut conn = server.db_conn();
    let before = directions(&mut conn);
    revert_to(&mut conn, CRITERION_RTS_TIMES_MIGRATION);
    assert_eq!(directions(&mut conn), before);
    apply_migrations(&mut conn);
    assert_eq!(directions(&mut conn), before);
}

// The scale migration - each measure takes the default for the exact text of its units, or none,
// keeps every other field, and loses only its scale when the migration is reverted
// Kills: a default that drifts from the one a new measure takes, one guessed for units near those
// that have it, a row or a field that the new table loses, and a down migration that leaves the
// column behind.
#[tokio::test]
async fn migration_gives_every_measure_the_default_scale_of_its_units() {
    let server = TestServer::new().await;
    let api = Api::new(&server, "migrationscale").await;
    let project_id = get_project_id(&server, &api.slug);
    let mut conn = server.db_conn();
    let units = built_in::ALL
        .iter()
        .map(|built_in| built_in.units)
        .chain([
            "ops/sec",
            "bits/second",
            "Seconds (s)",
            "seconds (s) ",
            "nanoseconds (ns) or so",
            "it's (B)",
        ])
        .collect::<std::collections::BTreeSet<_>>();
    revert_to(&mut conn, MEASURE_SCALE_MIGRATION);
    let inserts = units
        .iter()
        .enumerate()
        .map(|(n, units)| {
            format!(
                "INSERT INTO measure(uuid, project_id, name, slug, units, better, created, modified, archived) VALUES ('{uuid}', {project_id}, 'Measure {n}', 'measure-{n}', '{units}', {better}, {n}, {n} + 1, {archived});",
                uuid = bencher_json::MeasureUuid::new(),
                units = units.replace('\'', "''"),
                better = ["NULL", "0", "1"][n % 3],
                archived = ["NULL", "7"][n % 2],
            )
        })
        .collect::<Vec<_>>()
        .concat();
    conn.batch_execute(&inserts)
        .expect("Failed to insert the measures");
    let before = measure_rows(&mut conn);
    assert!(before.len() >= units.len());

    for _ in 0..2 {
        apply_migrations(&mut conn);
        assert_eq!(measure_rows(&mut conn), before);
        let scales = schema::measure::table
            .select((schema::measure::units, schema::measure::scale))
            .load::<(String, Scale)>(&mut conn)
            .expect("Failed to load the scales");
        assert_eq!(scales.len(), before.len());
        for (units, scale) in scales {
            let default = units.parse().map_or_else(
                |_| "[]".parse().expect("No steps"),
                |units| Scale::for_units(&units),
            );
            assert_eq!(scale, default, "{units}");
        }
        revert_to(&mut conn, MEASURE_SCALE_MIGRATION);
        assert_eq!(measure_rows(&mut conn), before);
        assert!(
            conn.batch_execute("SELECT scale FROM measure").is_err(),
            "the down migration drops the column"
        );
    }
}

#[derive(Debug, PartialEq, diesel::QueryableByName)]
#[diesel(table_name = schema::measure)]
struct MeasureRow {
    id: i32,
    uuid: String,
    project_id: i32,
    name: String,
    slug: String,
    units: String,
    better: Option<i32>,
    created: i64,
    modified: i64,
    archived: Option<i64>,
}

/// Every measure but for its scale.
fn measure_rows(conn: &mut DbConnection) -> Vec<MeasureRow> {
    diesel::sql_query("SELECT * FROM measure ORDER BY id")
        .load(conn)
        .expect("Failed to load the measures")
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

const MEASURE_BETTER_MIGRATION: &str = "20261217100000";
const MEASURE_SCALE_MIGRATION: &str = "20261222100000";
const CRITERION_RTS_TIMES_MIGRATION: &str = "20261228153600";

/// Revert every migration down to and including `migration`.
fn revert_to(conn: &mut DbConnection, migration: &str) {
    conn.batch_execute("PRAGMA foreign_keys = OFF")
        .expect("Failed to disable foreign keys");
    loop {
        let version = conn
            .revert_last_migration(MIGRATIONS)
            .expect("Failed to revert a migration");
        if version.to_string() == migration {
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
        serde_json::from_value(self.get(&self.url(&format!("measures/{slug}"))).await)
            .expect("Failed to parse the measure")
    }

    async fn get(&self, url: &str) -> Value {
        let resp = self
            .server
            .client
            .get(url)
            .header(
                bencher_json::AUTHORIZATION,
                bencher_json::bearer_header(&self.user.token),
            )
            .send()
            .await
            .expect("Request failed");
        assert_eq!(resp.status(), StatusCode::OK, "GET {url}");
        resp.json().await.expect("Failed to parse the response")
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
