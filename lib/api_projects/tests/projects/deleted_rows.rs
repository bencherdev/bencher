#![expect(
    clippy::expect_used,
    clippy::tests_outside_test_module,
    reason = "integration test file"
)]
//! A request that reads a row and then waits for the writer finds the row gone when another request
//! deletes it first. The request answers 404, and it changes no other row.

use bencher_api_tests::{TestServer, TestUser, helpers::get_project_id};
use bencher_json::JsonNewMeasure;
use bencher_schema::schema;
use diesel::{QueryDsl as _, RunQueryDsl as _, connection::SimpleConnection as _, dsl::max};
use http::{Method, StatusCode};
use serde_json::{Value, json};

const CRITERION_CYCLES_PER_BYTE: &str =
    include_str!("../../../bencher_adapter/tool_output/rust/criterion/cycles_per_byte.txt");

struct Fixture {
    server: TestServer,
    user: TestUser,
    slug: String,
}

impl Fixture {
    async fn new(label: &str) -> Self {
        let server = TestServer::new().await;
        // The first user is a server admin, who alone deletes a project for good.
        let user = server
            .signup("Admin", &format!("{label}@example.com"))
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

    /// A request to `path` under the project from a new browser session.
    fn request(&self, method: Method, path: &str, body: Option<&Value>) -> reqwest::RequestBuilder {
        let url = self
            .server
            .api_url(&format!("/v0/projects/{}{path}", self.slug));
        let request = self
            .server
            .client
            .request(method, url)
            .headers(self.server.fresh_session(&self.user));
        if let Some(body) = body {
            request.json(body)
        } else {
            request
        }
    }

    /// Create a resource and return its path under the project.
    async fn create(&self, path: &str, body: &Value) -> String {
        let resp = self
            .request(Method::POST, path, Some(body))
            .send()
            .await
            .expect("Request failed");
        let status = resp.status();
        let json: Value = resp.json().await.expect("Failed to parse the resource");
        assert_eq!(status, StatusCode::CREATED, "POST {path}: {json}");
        let uuid = json
            .get("uuid")
            .and_then(Value::as_str)
            .expect("the resource's UUID");
        format!("{path}/{uuid}")
    }

    /// The only alert of the project.
    async fn alert(&self) -> String {
        let resp = self
            .request(Method::GET, "/alerts", None)
            .send()
            .await
            .expect("Request failed");
        let json: Value = resp.json().await.expect("Failed to parse the alerts");
        let uuid = json
            .pointer("/0/uuid")
            .and_then(Value::as_str)
            .expect("the alert's UUID");
        format!("/alerts/{uuid}")
    }

    /// The highest ID of a branch head's version, which a delete of its row gives to the next one.
    fn newest_head_version(&self) -> Option<i32> {
        schema::head_version::table
            .select(max(schema::head_version::id))
            .first(&mut self.server.db_conn())
            .expect("Failed to read the newest head version")
    }

    /// Send a report [`with`] `fields`.
    async fn report(&self, fields: &Value) -> (StatusCode, String) {
        let resp = self
            .request(Method::POST, "/reports", Some(&with(fields)))
            .send()
            .await
            .expect("Request failed");
        let status = resp.status();
        let body = resp.text().await.expect("Failed to read the response");
        (status, body)
    }

    /// Delete `rows` right before each `write`, as a delete that takes the writer first does.
    fn delete_before(&self, write: &str, rows: &str) {
        self.server
            .db_conn()
            .batch_execute(&format!(
                "CREATE TRIGGER deletes BEFORE {write} BEGIN DELETE FROM {rows}; END"
            ))
            .expect("Failed to create the trigger");
    }

    fn delete_no_more(&self) {
        self.server
            .db_conn()
            .batch_execute("DROP TRIGGER deletes")
            .expect("Failed to drop the trigger");
    }

    /// Delete each path, then send the later requests, each of which read its row before the first
    /// delete wrote.
    async fn after_the_deletes(
        &self,
        gone: &[&str],
        later: &[(Method, &str, Option<Value>)],
    ) -> Vec<(String, StatusCode, String)> {
        let deletes = gone
            .iter()
            .map(|path| self.request(Method::DELETE, path, None))
            .collect();
        let requests = later
            .iter()
            .map(|(method, path, body)| self.request(method.clone(), path, body.as_ref()))
            .collect();
        let responses = self
            .server
            .send_behind_the_writer(vec![deletes, requests])
            .await;
        let (first, second) = responses.split_at(gone.len());
        for (path, (status, body)) in gone.iter().zip(first) {
            assert_eq!(*status, StatusCode::NO_CONTENT, "DELETE {path}: {body}");
        }
        later
            .iter()
            .zip(second)
            .map(|((method, path, _), (status, body))| {
                (format!("{method} {path}"), *status, body.clone())
            })
            .collect()
    }
}

/// A report to branch `main` and testbed `localhost`, with `fields` in place of its own.
fn with(fields: &Value) -> Value {
    let mut report = json!({
        "branch": "main",
        "testbed": "localhost",
        "start_time": "2024-01-01T00:00:00Z",
        "end_time": "2024-01-01T00:01:00Z",
        "results": [json!({ "bench": { "latency": { "value": 1 } } }).to_string()],
    });
    if let (Some(report), Some(fields)) = (report.as_object_mut(), fields.as_object()) {
        report.extend(fields.clone());
    }
    report
}

/// The error code in an error's body.
fn code_of(body: &str) -> Option<String> {
    let body: Value = serde_json::from_str(body).ok()?;
    body.get("error_code")
        .and_then(Value::as_str)
        .map(str::to_owned)
}

fn assert_not_found(responses: &[(String, StatusCode, String)]) {
    let others: Vec<_> = responses
        .iter()
        .filter(|(_, status, _)| *status != StatusCode::NOT_FOUND)
        .collect();
    assert!(others.is_empty(), "{others:#?}");
}

fn assert_not_found_as(code: &str, responses: &[(String, StatusCode, String)]) {
    assert_not_found(responses);
    for (request, _, body) in responses {
        assert_eq!(code_of(body).as_deref(), Some(code), "{request}: {body}");
    }
}

// Kills a write by a held ID that touches no row and answers a success, or a read after it that
// answers a server error.
#[tokio::test]
async fn a_write_to_a_row_deleted_since_its_read_is_not_found() {
    let fixture = Fixture::new("deletedrows").await;
    let named = |name: &str| json!({ "name": name });
    let benchmark = fixture.create("/benchmarks", &named("benchmark")).await;
    let measure_body = json!({ "name": "measure", "units": "ns" });
    let measure = fixture.create("/measures", &measure_body).await;
    let testbed = fixture.create("/testbeds", &named("testbed")).await;
    let branch = fixture.create("/branches", &named("branch")).await;
    let kept = fixture.create("/benchmarks", &named("kept")).await;
    let variant = fixture
        .create(
            &format!("{kept}/variants"),
            &json!({ "parameters": { "size": 1 } }),
        )
        .await;
    for (path, body) in [
        ("/branches", named("checked-branch")),
        ("/testbeds", named("checked-testbed")),
        ("/measures", json!({ "name": "latency", "units": "ns" })),
    ] {
        fixture.create(path, &body).await;
    }
    let threshold = fixture
        .create(
            "/thresholds",
            &json!({
                "branch": "checked-branch",
                "testbed": "checked-testbed",
                "measure": "latency",
                "test": "t_test",
                "upper_boundary": 0.98,
            }),
        )
        .await;
    let emptied = fixture
        .create(
            "/thresholds",
            &json!({
                "branch": "checked-branch",
                "testbed": "checked-testbed",
                "parameters": [{ "size": 1 }],
                "measure": "latency",
                "test": "t_test",
                "upper_boundary": 0.98,
            }),
        )
        .await;
    let uuid_of = |path: &str| path.rsplit('/').next().map(str::to_owned);
    let plotted = uuid_of(&fixture.create("/branches", &named("plotted")).await);
    let plot = fixture
        .create(
            "/plots",
            &json!({
                "lower_value": false,
                "upper_value": false,
                "lower_boundary": false,
                "upper_boundary": false,
                "x_axis": "date_time",
                "window": 2_592_000,
                "branches": [plotted],
                "testbeds": [uuid_of(&fixture.create("/testbeds", &named("plotted")).await)],
                "benchmarks": [uuid_of(&kept)],
                "measures": [uuid_of(
                    &fixture
                        .create("/measures", &json!({ "name": "plotted", "units": "ns" }))
                        .await,
                )],
            }),
        )
        .await;

    let renamed = |name: &str| Some(named(name));
    let responses = fixture
        .after_the_deletes(
            &[
                &benchmark, &measure, &testbed, &branch, &variant, &threshold, &emptied, &plot,
            ],
            &[
                (Method::PATCH, &benchmark, renamed("benchmark-2")),
                (Method::DELETE, &benchmark, None),
                (Method::PATCH, &measure, renamed("measure-2")),
                (Method::DELETE, &measure, None),
                (Method::PATCH, &testbed, renamed("testbed-2")),
                (Method::DELETE, &testbed, None),
                (Method::PATCH, &branch, renamed("branch-2")),
                (Method::DELETE, &branch, None),
                (Method::PATCH, &variant, Some(json!({ "archived": true }))),
                (Method::DELETE, &variant, None),
                (
                    Method::PUT,
                    &threshold,
                    Some(json!({ "test": "percentage", "upper_boundary": 0.1 })),
                ),
                (Method::PUT, &emptied, Some(json!({ "test": null }))),
                (Method::DELETE, &threshold, None),
                (Method::PATCH, &plot, Some(json!({ "branches": [plotted] }))),
                (Method::PATCH, &plot, Some(json!({ "measures": [] }))),
                (Method::DELETE, &plot, None),
            ],
        )
        .await;

    assert_not_found(&responses);
}

// Kills a new head that is written for a branch that is gone and answers a server error.
#[tokio::test]
async fn a_new_head_of_a_branch_deleted_since_its_read_is_not_found() {
    let fixture = Fixture::new("deletedhead").await;
    let branch = fixture
        .create("/branches", &json!({ "name": "gone" }))
        .await;
    let start_point = json!({ "reset": true });

    let responses = fixture
        .after_the_deletes(
            &[&branch],
            &[
                (
                    Method::PATCH,
                    &branch,
                    Some(json!({ "start_point": start_point })),
                ),
                (
                    Method::POST,
                    "/reports",
                    Some(with(
                        &json!({ "branch": "gone", "start_point": start_point }),
                    )),
                ),
            ],
        )
        .await;

    assert_not_found_as("branch_not_found", &responses);
}

// Kills a new head that names a start point that is gone and answers a server error, and one that
// takes the later row with the start point's ID for its start point.
#[tokio::test]
async fn a_new_head_from_a_start_point_deleted_since_its_read_is_not_found() {
    let fixture = Fixture::new("deletedstart").await;
    let branch = fixture
        .create("/branches", &json!({ "name": "branch" }))
        .await;
    fixture.create("/reports", &with(&json!({}))).await;
    let from =
        |name: &str, source: &str| json!({ "name": name, "start_point": { "branch": source } });

    for later in [None, Some(from("later", "main"))] {
        let source = fixture.create("/branches", &from("source", "main")).await;
        let held = fixture.newest_head_version();

        let delete = vec![fixture.request(Method::DELETE, &source, None)];
        let takes_the_id = later
            .iter()
            .map(|later| fixture.request(Method::POST, "/branches", Some(later)))
            .collect();
        let new_heads = vec![
            fixture.request(
                Method::PATCH,
                &branch,
                Some(&json!({ "start_point": { "branch": "source" } })),
            ),
            fixture.request(Method::POST, "/branches", Some(&from("new", "source"))),
        ];
        let mut responses = fixture
            .server
            .send_behind_the_writer(vec![delete, takes_the_id, new_heads])
            .await;

        let new_heads = responses.split_off(responses.len() - 2);
        assert!(
            responses.iter().all(|(status, _)| status.is_success()),
            "{responses:?}"
        );
        assert_eq!(fixture.newest_head_version() == held, later.is_some());
        let refusals: Vec<_> = new_heads
            .iter()
            .map(|(status, body)| (*status, code_of(body)))
            .collect();
        assert_eq!(
            refusals,
            [
                (
                    StatusCode::NOT_FOUND,
                    Some("head_version_not_found".to_owned())
                ),
                (StatusCode::CONFLICT, Some("branch_conflict".to_owned())),
            ],
            "{new_heads:?}"
        );
    }
}

// Kills a new threshold, or a new model of one, that names a row that is gone and answers a server
// error, whether a request, a report, or a start point writes it.
#[tokio::test]
async fn a_threshold_that_names_a_row_deleted_since_its_read_is_not_found() {
    let fixture = Fixture::new("deletedthreshold").await;
    let measures = json!({ "name": "gone", "units": "ns" });
    let measure = fixture.create("/measures", &measures).await;
    let model = json!({ "test": "t_test", "upper_boundary": 0.98 });
    let new_threshold = json!({
        "branch": "main",
        "testbed": "localhost",
        "measure": "gone",
        "test": "percentage",
        "upper_boundary": 0.1,
    });
    // Its version is a start point, and its threshold is one to clone.
    let report = with(&json!({ "thresholds": { "models": { "latency": model } } }));
    fixture.create("/reports", &report).await;

    let created = fixture
        .after_the_deletes(
            &[&measure],
            &[(Method::POST, "/thresholds", Some(new_threshold.clone()))],
        )
        .await;
    assert_not_found_as("resource_deleted", &created);

    fixture.create("/measures", &measures).await;
    let threshold = fixture.create("/thresholds", &new_threshold).await;
    let changed = with(&json!({ "thresholds": { "models": { "gone": model } } }));
    let reported = fixture
        .after_the_deletes(&[&threshold], &[(Method::POST, "/reports", Some(changed))])
        .await;
    assert_not_found_as("resource_deleted", &reported);

    fixture.delete_before("INSERT ON threshold", "branch WHERE id = NEW.branch_id");
    let clone = json!({
        "name": "clone",
        "start_point": { "branch": "main", "clone_thresholds": true },
    });
    let cloned = fixture
        .after_the_deletes(&[], &[(Method::POST, "/branches", Some(clone))])
        .await;
    assert_not_found_as("resource_deleted", &cloned);
}

// Kills a report's second delete, or a change of its alert, that touches no row and answers a
// success or a server error.
#[tokio::test]
async fn a_write_to_a_report_or_its_alert_deleted_since_its_read_is_not_found() {
    let fixture = Fixture::new("deletedreport").await;
    let mut report = String::new();
    for (day, value) in (1..).zip([10, 11, 10, 11, 10, 1000]) {
        report = fixture
            .create(
                "/reports",
                &json!({
                    "branch": "main",
                    "testbed": "localhost",
                    "thresholds": { "models": { "latency": {
                        "test": "percentage", "max_sample_size": 64, "upper_boundary": 0.5,
                    } } },
                    "start_time": format!("2024-01-{day:02}T00:00:00Z"),
                    "end_time": format!("2024-01-{day:02}T00:01:00Z"),
                    "results": [json!({ "bench": { "latency": { "value": value } } }).to_string()],
                }),
            )
            .await;
    }
    let alert = fixture.alert().await;

    let responses = fixture
        .after_the_deletes(
            &[&report],
            &[
                (Method::DELETE, &report, None),
                (
                    Method::PATCH,
                    &alert,
                    Some(json!({ "status": "dismissed" })),
                ),
            ],
        )
        .await;

    assert_not_found(&responses);
}

// Kills a second delete of a project for good, a change of the project, or a change of its key that
// touches no row and answers a success or a server error, and a revoke of its key that answers that
// the key was already revoked.
#[tokio::test]
async fn a_write_to_a_project_deleted_since_its_read_is_not_found() {
    let fixture = Fixture::new("deletedproject").await;
    let key = fixture.create("/keys", &json!({ "name": "ci" })).await;

    let responses = fixture
        .after_the_deletes(
            &["?hard=true"],
            &[
                (Method::DELETE, "?hard=true", None),
                (Method::DELETE, "", None),
                (Method::PATCH, "", Some(json!({ "name": "Renamed" }))),
                (Method::PATCH, &key, Some(json!({ "name": "renamed" }))),
                (Method::DELETE, &key, None),
            ],
        )
        .await;

    assert_not_found(&responses);
}

// Kills a report that unarchives a row, or gives a measure its unit, by the ID of a row deleted since
// its read, touches no row, and goes on with the deleted row.
#[tokio::test]
async fn a_report_to_a_row_deleted_since_its_read_is_not_found() {
    let fixture = Fixture::new("deletedarchived").await;
    let bench = fixture
        .create("/benchmarks", &json!({ "name": "bench" }))
        .await;
    let sized = json!({ "parameters": { "size": 1 } });
    let results = |benchmark: &str, measure: &str| {
        json!({ benchmark: { measure: { "value": 1 } } }).to_string()
    };
    let sized_results = json!({ "bench": [{
        "parameters": { "size": 1 },
        "measures": { "latency": { "value": 1 } },
    }] });

    for (table, path, body, archived, report) in [
        (
            "branch",
            "/branches",
            json!({ "name": "gone" }),
            true,
            json!({ "branch": "gone" }),
        ),
        (
            "testbed",
            "/testbeds",
            json!({ "name": "gone" }),
            true,
            json!({ "testbed": "gone" }),
        ),
        (
            "benchmark",
            "/benchmarks",
            json!({ "name": "gone" }),
            true,
            json!({ "results": [results("gone", "latency")] }),
        ),
        (
            "measure",
            "/measures",
            json!({ "name": "gone", "units": "ns" }),
            true,
            json!({ "results": [results("bench", "gone")] }),
        ),
        (
            "variant",
            &*format!("{bench}/variants"),
            sized,
            true,
            json!({ "bmf_version": 1, "results": [sized_results.to_string()] }),
        ),
        // A measure in the generic unit, which the results give their own.
        (
            "measure",
            "/measures",
            json!({ "name": "cpb", "units": JsonNewMeasure::generic_unit() }),
            false,
            json!({
                "bmf_version": 1,
                "settings": { "adapter": "rust_criterion" },
                "results": [CRITERION_CYCLES_PER_BYTE],
            }),
        ),
    ] {
        let row = fixture.create(path, &body).await;
        if archived {
            let archive = json!({ "archived": true });
            let resp = fixture
                .request(Method::PATCH, &row, Some(&archive))
                .send()
                .await
                .expect("Request failed");
            assert_eq!(resp.status(), StatusCode::OK, "PATCH {row}");
        }
        fixture.delete_before(
            &format!("UPDATE ON {table}"),
            &format!("{table} WHERE id = OLD.id"),
        );

        let (status, body) = fixture.report(&report).await;

        assert_eq!(status, StatusCode::NOT_FOUND, "{table}: {body}");
        assert_eq!(code_of(&body), Some(format!("{table}_not_found")), "{body}");
        fixture.delete_no_more();
    }
}

// Kills a result write whose foreign key finds no report, or no benchmark, and answers a server
// error.
#[tokio::test]
async fn results_whose_report_or_benchmark_is_deleted_before_their_write_are_not_found() {
    for deleted in ["report", "benchmark"] {
        let fixture = Fixture::new(&format!("deletedbefore{deleted}")).await;
        let project_id = get_project_id(&fixture.server, &fixture.slug);
        // A report's new measure is its last row before its results.
        fixture.delete_before(
            "INSERT ON measure WHEN NEW.name = 'own'",
            &format!("{deleted} WHERE project_id = {project_id}"),
        );

        let own = json!({ "bench": { "own": { "value": 1 } } }).to_string();
        let (status, body) = fixture.report(&json!({ "results": [own] })).await;

        assert_eq!(status, StatusCode::NOT_FOUND, "{deleted}: {body}");
        assert_eq!(
            code_of(&body).as_deref(),
            Some("resource_deleted"),
            "{deleted}: {body}"
        );
        let results: i64 = schema::report_benchmark::table
            .count()
            .get_result(&mut fixture.server.db_conn())
            .expect("Failed to count the results");
        assert_eq!(results, 0, "{deleted}");
    }
}

// Kills a record of a report's parse that touches no report and answers a success.
#[tokio::test]
async fn a_report_deleted_before_its_parse_is_recorded_is_not_found() {
    let fixture = Fixture::new("deletedbeforeparse").await;
    fixture.delete_before(
        "UPDATE OF parse_outcome ON report",
        "report WHERE id = OLD.id",
    );

    let (status, body) = fixture.report(&json!({})).await;

    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(
        code_of(&body).as_deref(),
        Some("resource_deleted"),
        "{body}"
    );
}
