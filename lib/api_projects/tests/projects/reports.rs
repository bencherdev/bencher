#![expect(
    clippy::expect_used,
    clippy::missing_assert_message,
    clippy::tests_outside_test_module,
    clippy::uninlined_format_args,
    reason = "integration test file"
)]
//! Integration tests for project report endpoints.

#[cfg(feature = "plus")]
use bencher_api_tests::helpers::{expired_license_project, plan_project, post_metrics};
use bencher_api_tests::{
    TestServer, TestUser,
    helpers::{
        base_timestamp, create_empty_variant, create_test_report, get_empty_variant, get_project_id,
    },
};
#[cfg(feature = "plus")]
use bencher_json::BranchName;
use bencher_json::{
    BenchmarkName, BenchmarkUuid, BmfVersion, BoundaryUuid, HeadUuid, JsonProjectKeyCreated,
    JsonReport, JsonReports, MAX_PARAMETER_KEYS, MeasureUuid, MetricName, MetricUuid, ModelUuid,
    ParameterSet, ProjectKeyUuid, ReportBenchmarkUuid, ReportUuid, Slug, ThresholdUuid, UserUuid,
    VersionUuid,
    project::report::{
        Adapter, JsonReportIterationCounts, JsonReportWarning, ParseOutcome, ReportWarningAction,
        ReportWarningResource,
    },
};
use bencher_schema::{
    context::DbConnection,
    model::project::report::{
        QueryReport, ReportId, ReportMode, delete_report_benchmarks, upsert_metric_count,
    },
    schema,
};
use diesel::{
    ExpressionMethods as _, OptionalExtension as _, QueryDsl as _, RunQueryDsl as _,
    connection::SimpleConnection as _,
};
use futures::FutureExt as _;
use http::StatusCode;

/// Insert the benchmark, measure, threshold, and model rows needed for
/// report results. Returns (`benchmark_id`, `measure_id`, `threshold_id`, `model_id`).
#[expect(clippy::expect_used, reason = "test helper")]
fn seed_result_infra(
    conn: &mut DbConnection,
    project_id: i32,
    branch_id: i32,
    testbed_id: i32,
) -> (i32, i32, i32, i32) {
    let now = base_timestamp();

    let benchmark_uuid = BenchmarkUuid::new();
    diesel::insert_into(schema::benchmark::table)
        .values((
            schema::benchmark::uuid.eq(&benchmark_uuid),
            schema::benchmark::project_id.eq(project_id),
            schema::benchmark::name.eq("test-benchmark"),
            schema::benchmark::slug.eq(&format!("test-benchmark-{benchmark_uuid}")),
            schema::benchmark::created.eq(&now),
            schema::benchmark::modified.eq(&now),
        ))
        .execute(&mut *conn)
        .expect("Failed to insert benchmark");
    let benchmark_id: i32 = schema::benchmark::table
        .filter(schema::benchmark::uuid.eq(&benchmark_uuid))
        .select(schema::benchmark::id)
        .first(&mut *conn)
        .expect("Failed to get benchmark ID");
    create_empty_variant(conn, benchmark_id);

    let measure_uuid = MeasureUuid::new();
    diesel::insert_into(schema::measure::table)
        .values((
            schema::measure::uuid.eq(&measure_uuid),
            schema::measure::project_id.eq(project_id),
            schema::measure::name.eq("test-measure"),
            schema::measure::slug.eq(&format!("test-measure-{measure_uuid}")),
            schema::measure::units.eq("ns"),
            schema::measure::scale.eq("[]"),
            schema::measure::created.eq(&now),
            schema::measure::modified.eq(&now),
        ))
        .execute(&mut *conn)
        .expect("Failed to insert measure");
    let measure_id: i32 = schema::measure::table
        .filter(schema::measure::uuid.eq(&measure_uuid))
        .select(schema::measure::id)
        .first(&mut *conn)
        .expect("Failed to get measure ID");

    let threshold_uuid = ThresholdUuid::new();
    diesel::insert_into(schema::threshold::table)
        .values((
            schema::threshold::uuid.eq(&threshold_uuid),
            schema::threshold::project_id.eq(project_id),
            schema::threshold::branch_id.eq(branch_id),
            schema::threshold::testbed_id.eq(testbed_id),
            schema::threshold::measure_id.eq(measure_id),
            schema::threshold::created.eq(&now),
            schema::threshold::modified.eq(&now),
        ))
        .execute(&mut *conn)
        .expect("Failed to insert threshold");
    let threshold_id: i32 = schema::threshold::table
        .filter(schema::threshold::uuid.eq(&threshold_uuid))
        .select(schema::threshold::id)
        .first(&mut *conn)
        .expect("Failed to get threshold ID");

    let model_uuid = ModelUuid::new();
    diesel::insert_into(schema::model::table)
        .values((
            schema::model::uuid.eq(&model_uuid),
            schema::model::threshold_id.eq(threshold_id),
            schema::model::test.eq(0),
            schema::model::created.eq(&now),
        ))
        .execute(&mut *conn)
        .expect("Failed to insert model");
    let model_id: i32 = schema::model::table
        .filter(schema::model::uuid.eq(&model_uuid))
        .select(schema::model::id)
        .first(conn)
        .expect("Failed to get model ID");

    (benchmark_id, measure_id, threshold_id, model_id)
}

/// Seed `count` report results (`report_benchmark` -> metric -> boundary rows)
/// for a report created via `create_test_report`. Uses one benchmark with
/// `count` iterations. Returns the report UUID for the delete URL.
#[expect(clippy::expect_used, reason = "test helper")]
fn seed_report_results(server: &TestServer, project_id: i32, report_id: i32, count: i32) -> String {
    // Batch size per INSERT statement, kept well under SQLite's bind limit.
    const INSERT_BATCH: usize = 1024;

    let mut conn = server.db_conn();

    let (report_uuid, testbed_id, head_id): (String, i32, i32) = schema::report::table
        .filter(schema::report::id.eq(report_id))
        .select((
            schema::report::uuid,
            schema::report::testbed_id,
            schema::report::head_id,
        ))
        .first(&mut conn)
        .expect("Failed to get report");
    let branch_id: i32 = schema::head::table
        .filter(schema::head::id.eq(head_id))
        .select(schema::head::branch_id)
        .first(&mut conn)
        .expect("Failed to get branch ID");

    let (benchmark_id, measure_id, threshold_id, model_id) =
        seed_result_infra(&mut conn, project_id, branch_id, testbed_id);
    let variant_id = get_empty_variant(&mut conn, benchmark_id);

    let report_benchmarks = (0..count)
        .map(|iteration| {
            (
                schema::report_benchmark::uuid.eq(ReportBenchmarkUuid::new()),
                schema::report_benchmark::report_id.eq(report_id),
                schema::report_benchmark::iteration.eq(iteration),
                schema::report_benchmark::benchmark_id.eq(benchmark_id),
                schema::report_benchmark::variant_id.eq(variant_id),
            )
        })
        .collect::<Vec<_>>();
    for batch in report_benchmarks.chunks(INSERT_BATCH) {
        diesel::insert_into(schema::report_benchmark::table)
            .values(batch.to_vec())
            .execute(&mut conn)
            .expect("Failed to insert report benchmarks");
    }
    let report_benchmark_ids: Vec<i32> = schema::report_benchmark::table
        .filter(schema::report_benchmark::report_id.eq(report_id))
        .select(schema::report_benchmark::id)
        .load(&mut conn)
        .expect("Failed to get report benchmark IDs");

    let metrics = report_benchmark_ids
        .iter()
        .map(|report_benchmark_id| {
            (
                schema::metric::uuid.eq(MetricUuid::new()),
                schema::metric::report_benchmark_id.eq(*report_benchmark_id),
                schema::metric::measure_id.eq(measure_id),
                schema::metric::name.eq(MetricName::value()),
                schema::metric::value.eq(42.0),
            )
        })
        .collect::<Vec<_>>();
    for batch in metrics.chunks(INSERT_BATCH) {
        diesel::insert_into(schema::metric::table)
            .values(batch.to_vec())
            .execute(&mut conn)
            .expect("Failed to insert metrics");
    }
    let metric_ids: Vec<i32> = schema::metric::table
        .filter(schema::metric::report_benchmark_id.eq_any(&report_benchmark_ids))
        .select(schema::metric::id)
        .load(&mut conn)
        .expect("Failed to get metric IDs");

    let boundaries = metric_ids
        .iter()
        .map(|metric_id| {
            (
                schema::boundary::uuid.eq(BoundaryUuid::new()),
                schema::boundary::metric_id.eq(*metric_id),
                schema::boundary::threshold_id.eq(threshold_id),
                schema::boundary::model_id.eq(model_id),
                schema::boundary::baseline.eq(42.0),
                schema::boundary::upper_limit.eq(100.0),
            )
        })
        .collect::<Vec<_>>();
    for batch in boundaries.chunks(INSERT_BATCH) {
        diesel::insert_into(schema::boundary::table)
            .values(batch.to_vec())
            .execute(&mut conn)
            .expect("Failed to insert boundaries");
    }

    let report_id = ReportId::try_from_raw(report_id).expect("valid report ID");
    upsert_metric_count(&mut conn, report_id, count).expect("Failed to upsert metric count");

    report_uuid
}

/// Count the report, `report_benchmark`, metric, and boundary rows for a report.
#[expect(clippy::expect_used, reason = "test helper")]
fn report_row_counts(server: &TestServer, report_id: i32) -> (i64, i64, i64, i64) {
    let mut conn = server.db_conn();
    let reports: i64 = schema::report::table
        .filter(schema::report::id.eq(report_id))
        .count()
        .first(&mut conn)
        .expect("Failed to count reports");
    let report_benchmark_ids: Vec<i32> = schema::report_benchmark::table
        .filter(schema::report_benchmark::report_id.eq(report_id))
        .select(schema::report_benchmark::id)
        .load(&mut conn)
        .expect("Failed to get report benchmark IDs");
    let metric_ids: Vec<i32> = schema::metric::table
        .filter(schema::metric::report_benchmark_id.eq_any(&report_benchmark_ids))
        .select(schema::metric::id)
        .load(&mut conn)
        .expect("Failed to get metric IDs");
    let boundaries: i64 = schema::boundary::table
        .filter(schema::boundary::metric_id.eq_any(&metric_ids))
        .count()
        .first(&mut conn)
        .expect("Failed to count boundaries");
    #[expect(clippy::cast_possible_wrap, reason = "test row counts")]
    (
        reports,
        report_benchmark_ids.len() as i64,
        metric_ids.len() as i64,
        boundaries,
    )
}

/// Delete a report and assert that all of its result rows are gone.
#[expect(clippy::expect_used, reason = "test helper")]
async fn delete_report_and_assert_empty(count: i32) {
    let server = TestServer::new().await;
    let user = server
        .signup("Test User", "reportdelresults@example.com")
        .await;
    let org = server.create_org(&user, "Report Del Results Org").await;
    let project = server
        .create_project(&user, &org, "Report Del Results Project")
        .await;

    let project_slug: &str = project.slug.as_ref();
    let project_id = get_project_id(&server, project_slug);
    let report_id = create_test_report(&server, project_id);
    let report_uuid = seed_report_results(&server, project_id, report_id, count);

    let counts = report_row_counts(&server, report_id);
    assert_eq!(
        counts,
        (1, i64::from(count), i64::from(count), i64::from(count)),
        "seeded report rows"
    );

    let resp = server
        .client
        .delete(server.api_url(&format!(
            "/v0/projects/{}/reports/{}",
            project_slug, report_uuid
        )))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::NO_CONTENT, "delete report");

    let counts = report_row_counts(&server, report_id);
    assert_eq!(counts, (0, 0, 0, 0), "report rows after delete");
}

// DELETE /v0/projects/{project}/reports/{report} - report with results
// (fewer rows than one delete chunk)
#[tokio::test]
async fn reports_delete_with_results() {
    delete_report_and_assert_empty(5).await;
}

// DELETE /v0/projects/{project}/reports/{report} - report with exactly
// 2 * DELETE_CHUNK_SIZE results, exercising multiple delete chunks and the
// exact-multiple boundary condition
#[tokio::test]
async fn reports_delete_chunked() {
    let count = i32::try_from(2 * api_projects::DELETE_CHUNK_SIZE).expect("count fits in i32");
    delete_report_and_assert_empty(count).await;
}

// A result of another report can take the row ID of a deleted result while a delete that read
// that ID waits for the writer. The delete keeps it.
#[tokio::test]
async fn reports_delete_keeps_the_results_of_another_report() {
    let server = TestServer::new().await;
    let user = server
        .signup("Test User", "reportdelanother@example.com")
        .await;
    let org = server.create_org(&user, "Report Del Another Org").await;
    let project = server
        .create_project(&user, &org, "Report Del Another Project")
        .await;
    let other_project = server
        .create_project(&user, &org, "Report Del Another Other Project")
        .await;

    let project_id = get_project_id(&server, project.slug.as_ref());
    let report_id = create_test_report(&server, project_id);
    seed_report_results(&server, project_id, report_id, 1);
    let row_id = report_benchmark_id(&server, report_id);

    let context = server.context();
    let writer = context.database.connection.lock().await;
    let mut delete = std::pin::pin!(delete_report_benchmarks(
        context,
        ReportId::try_from_raw(report_id).expect("valid report ID"),
    ));
    assert!(
        delete.as_mut().now_or_never().is_none(),
        "the delete waits for the writer"
    );

    diesel::delete(schema::report_benchmark::table.filter(schema::report_benchmark::id.eq(row_id)))
        .execute(&mut server.db_conn())
        .expect("Failed to delete the result");
    let other_project_id = get_project_id(&server, other_project.slug.as_ref());
    let other_report_id = create_test_report(&server, other_project_id);
    seed_report_results(&server, other_project_id, other_report_id, 1);
    assert_eq!(
        report_benchmark_id(&server, other_report_id),
        row_id,
        "the other report's result takes the row ID"
    );

    drop(writer);
    delete.await.expect("Failed to delete the report's results");
    assert_eq!(report_row_counts(&server, other_report_id), (1, 1, 1, 1));
}

// A report read before its delete, as a list reads a page of reports before their results, holds
// no result of a report that comes after it.
// Kills a report that takes the ID of a deleted one.
#[tokio::test]
async fn a_report_read_before_its_delete_holds_no_result_of_a_later_report() {
    let server = TestServer::new().await;
    let user = server.signup("Test User", "reportheld@example.com").await;
    let org = server.create_org(&user, "Report Held Org").await;
    let project = server
        .create_project(&user, &org, "Report Held Project")
        .await;
    let other_project = server
        .create_project(&user, &org, "Report Held Other Project")
        .await;
    let report_id = create_test_report(&server, get_project_id(&server, project.slug.as_ref()));
    let mut conn = server.db_conn();
    let held: QueryReport = schema::report::table
        .filter(schema::report::id.eq(report_id))
        .first(&mut conn)
        .expect("Failed to read the report");

    diesel::delete(schema::report::table.filter(schema::report::id.eq(report_id)))
        .execute(&mut conn)
        .expect("Failed to delete the report");
    let other_project_id = get_project_id(&server, other_project.slug.as_ref());
    let other_report_id = create_test_report(&server, other_project_id);
    seed_report_results(&server, other_project_id, other_report_id, 1);

    let github = server
        .context()
        .github_linking(&mut conn)
        .expect("Failed to read the link to GitHub");
    let log = slog::Logger::root(slog::Discard, slog::o!());
    let json = held
        .into_json(&log, &mut conn, ReportMode::Full, github)
        .expect("Failed to convert the report");
    assert_eq!(
        json.results.iter().flatten().count(),
        0,
        "{:?}",
        json.results
    );
    assert_eq!(json.alerts.iter().flatten().count(), 0, "{:?}", json.alerts);
}

/// The row ID of the one result of a report.
#[expect(clippy::expect_used, reason = "test helper")]
fn report_benchmark_id(server: &TestServer, report_id: i32) -> i32 {
    schema::report_benchmark::table
        .filter(schema::report_benchmark::report_id.eq(report_id))
        .select(schema::report_benchmark::id)
        .get_result(&mut server.db_conn())
        .expect("Failed to get the report benchmark ID")
}

/// A report whose version (number 1) is shared by two heads, which also share
/// versions 2 and 3. A third head holds an unrelated version numbered 2.
struct SharedVersions {
    server: TestServer,
    token: String,
    project_slug: String,
    report_uuid: String,
    version_id: i32,
    later_ids: [i32; 2],
    unrelated_id: i32,
    head_ids: [i32; 2],
}

#[expect(clippy::expect_used, reason = "test helper")]
async fn seed_shared_versions() -> SharedVersions {
    let server = TestServer::new().await;
    let user = server
        .signup("Test User", "reportdelversions@example.com")
        .await;
    let org = server.create_org(&user, "Report Del Versions Org").await;
    let project = server
        .create_project(&user, &org, "Report Del Versions Project")
        .await;
    let project_slug: &str = project.slug.as_ref();
    let project_id = get_project_id(&server, project_slug);
    let report_id = create_test_report(&server, project_id);

    let mut conn = server.db_conn();
    let (report_uuid, head_id, version_id): (String, i32, i32) = schema::report::table
        .filter(schema::report::id.eq(report_id))
        .select((
            schema::report::uuid,
            schema::report::head_id,
            schema::report::version_id,
        ))
        .first(&mut conn)
        .expect("Failed to get report");
    let branch_id: i32 = schema::head::table
        .filter(schema::head::id.eq(head_id))
        .select(schema::head::branch_id)
        .first(&mut conn)
        .expect("Failed to get branch ID");

    let later_ids = [
        insert_version(&mut conn, project_id, 2),
        insert_version(&mut conn, project_id, 3),
    ];
    let unrelated_id = insert_version(&mut conn, project_id, 2);
    let other_head_id = insert_head(&mut conn, branch_id);
    let unrelated_head_id = insert_head(&mut conn, branch_id);
    for head in [head_id, other_head_id] {
        for version in [version_id, later_ids[0], later_ids[1]] {
            insert_head_version(&mut conn, head, version);
        }
    }
    insert_head_version(&mut conn, unrelated_head_id, unrelated_id);

    SharedVersions {
        server,
        token: user.token,
        project_slug: project_slug.to_owned(),
        report_uuid,
        version_id,
        later_ids,
        unrelated_id,
        head_ids: [head_id, other_head_id],
    }
}

#[expect(clippy::expect_used, reason = "test helper")]
fn insert_version(conn: &mut DbConnection, project_id: i32, number: i32) -> i32 {
    let version_uuid = VersionUuid::new();
    diesel::insert_into(schema::version::table)
        .values((
            schema::version::uuid.eq(&version_uuid),
            schema::version::project_id.eq(project_id),
            schema::version::number.eq(number),
        ))
        .execute(&mut *conn)
        .expect("Failed to insert version");
    schema::version::table
        .filter(schema::version::uuid.eq(&version_uuid))
        .select(schema::version::id)
        .first(conn)
        .expect("Failed to get version ID")
}

#[expect(clippy::expect_used, reason = "test helper")]
fn insert_head(conn: &mut DbConnection, branch_id: i32) -> i32 {
    let head_uuid = HeadUuid::new();
    diesel::insert_into(schema::head::table)
        .values((
            schema::head::uuid.eq(&head_uuid),
            schema::head::branch_id.eq(branch_id),
            schema::head::created.eq(&base_timestamp()),
        ))
        .execute(&mut *conn)
        .expect("Failed to insert head");
    schema::head::table
        .filter(schema::head::uuid.eq(&head_uuid))
        .select(schema::head::id)
        .first(conn)
        .expect("Failed to get head ID")
}

#[expect(clippy::expect_used, reason = "test helper")]
fn insert_head_version(conn: &mut DbConnection, head_id: i32, version_id: i32) {
    diesel::insert_into(schema::head_version::table)
        .values((
            schema::head_version::head_id.eq(head_id),
            schema::head_version::version_id.eq(version_id),
        ))
        .execute(conn)
        .expect("Failed to insert head version");
}

#[expect(clippy::expect_used, reason = "test helper")]
fn version_number(conn: &mut DbConnection, version_id: i32) -> Option<i32> {
    schema::version::table
        .filter(schema::version::id.eq(version_id))
        .select(schema::version::number)
        .first(conn)
        .optional()
        .expect("Failed to get version number")
}

#[expect(clippy::expect_used, reason = "test helper")]
async fn delete_shared_version_report(seed: &SharedVersions) -> StatusCode {
    seed.server
        .client
        .delete(seed.server.api_url(&format!(
            "/v0/projects/{}/reports/{}",
            seed.project_slug, seed.report_uuid
        )))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&seed.token),
        )
        .send()
        .await
        .expect("Request failed")
        .status()
}

// DELETE /v0/projects/{project}/reports/{report} - removing the last report on a
// version shared by two heads decrements each later version exactly once
#[tokio::test]
async fn reports_delete_renumbers_shared_versions_once() {
    let seed = seed_shared_versions().await;

    assert_eq!(
        delete_shared_version_report(&seed).await,
        StatusCode::NO_CONTENT
    );

    let mut conn = seed.server.db_conn();
    assert_eq!(version_number(&mut conn, seed.version_id), None);
    assert_eq!(version_number(&mut conn, seed.later_ids[0]), Some(1));
    assert_eq!(version_number(&mut conn, seed.later_ids[1]), Some(2));
    assert_eq!(version_number(&mut conn, seed.unrelated_id), Some(2));
    for head_id in seed.head_ids {
        let numbers: Vec<i32> = schema::head_version::table
            .inner_join(schema::version::table)
            .filter(schema::head_version::head_id.eq(head_id))
            .order(schema::version::id)
            .select(schema::version::number)
            .load(&mut conn)
            .expect("Failed to load head versions");
        assert_eq!(numbers, [1, 2], "head {head_id} version numbers");
    }
}

// DELETE /v0/projects/{project}/reports/{report} - a failed version delete
// rolls back the renumber and fails the request
#[tokio::test]
async fn reports_delete_version_failure_rolls_back_renumber() {
    let seed = seed_shared_versions().await;

    let mut conn = seed.server.db_conn();
    diesel::sql_query(format!(
        "CREATE TRIGGER block_version_delete BEFORE DELETE ON version \
         WHEN OLD.id = {} BEGIN SELECT RAISE(ABORT, 'blocked'); END",
        seed.version_id
    ))
    .execute(&mut conn)
    .expect("Failed to create trigger");

    assert_eq!(
        delete_shared_version_report(&seed).await,
        StatusCode::CONFLICT
    );

    assert_eq!(version_number(&mut conn, seed.version_id), Some(1));
    assert_eq!(version_number(&mut conn, seed.later_ids[0]), Some(2));
    assert_eq!(version_number(&mut conn, seed.later_ids[1]), Some(3));
    assert_eq!(version_number(&mut conn, seed.unrelated_id), Some(2));
}

/// Create a report with two iterations, each with two benchmarks and one measure.
async fn post_report(server: &TestServer, token: &str, project_slug: &str) -> JsonReport {
    let resp = server
        .client
        .post(server.api_url(&format!("/v0/projects/{}/reports", project_slug)))
        .header(bencher_json::AUTHORIZATION, bencher_json::bearer_header(token))
        .json(&serde_json::json!({
            "branch": "main",
            "testbed": "localhost",
            "start_time": "2024-01-01T00:00:00Z",
            "end_time": "2024-01-01T00:01:00Z",
            "results": [
                "{\"bench_one\": {\"latency\": {\"value\": 100.0}}, \"bench_two\": {\"latency\": {\"value\": 200.0}}}",
                "{\"bench_one\": {\"latency\": {\"value\": 101.0}}, \"bench_two\": {\"latency\": {\"value\": 201.0}}}"
            ]
        }))
        .send()
        .await
        .expect("Request failed");

    assert_eq!(resp.status(), StatusCode::CREATED);
    resp.json().await.expect("Failed to parse response")
}

fn assert_counts(counts: &serde_json::Value) {
    assert_eq!(
        counts,
        &serde_json::json!({
            "results": [
                { "benchmarks": 2, "measures": 1, "lines": 2 },
                { "benchmarks": 2, "measures": 1, "lines": 2 }
            ],
            "alerts": { "total": 0, "active": 0 }
        })
    );
}

// GET /v0/projects/{project}/reports - list reports (empty)
#[tokio::test]
async fn reports_list_empty() {
    let server = TestServer::new().await;
    let user = server.signup("Test User", "reportlist@example.com").await;
    let org = server.create_org(&user, "Report Org").await;
    let project = server.create_project(&user, &org, "Report Project").await;

    let project_slug: &str = project.slug.as_ref();
    let resp = server
        .client
        .get(server.api_url(&format!("/v0/projects/{}/reports", project_slug)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .send()
        .await
        .expect("Request failed");

    assert_eq!(resp.status(), StatusCode::OK);
    let reports: JsonReports = resp.json().await.expect("Failed to parse response");
    // New project should have no reports
    assert!(reports.0.is_empty());
}

// GET /v0/projects/{project}/reports - with pagination
#[tokio::test]
async fn reports_list_with_pagination() {
    let server = TestServer::new().await;
    let user = server.signup("Test User", "reportpage@example.com").await;
    let org = server.create_org(&user, "Report Page Org").await;
    let project = server
        .create_project(&user, &org, "Report Page Project")
        .await;

    let project_slug: &str = project.slug.as_ref();
    let resp = server
        .client
        .get(server.api_url(&format!(
            "/v0/projects/{}/reports?per_page=10&page=1",
            project_slug
        )))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .send()
        .await
        .expect("Request failed");

    assert_eq!(resp.status(), StatusCode::OK);
}

// GET /v0/projects/{project}/reports/{report} - not found
#[tokio::test]
async fn reports_get_not_found() {
    let server = TestServer::new().await;
    let user = server
        .signup("Test User", "reportnotfound@example.com")
        .await;
    let org = server.create_org(&user, "Report NotFound Org").await;
    let project = server
        .create_project(&user, &org, "Report NotFound Project")
        .await;

    let project_slug: &str = project.slug.as_ref();
    let resp = server
        .client
        .get(server.api_url(&format!(
            "/v0/projects/{}/reports/00000000-0000-0000-0000-000000000000",
            project_slug
        )))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .send()
        .await
        .expect("Request failed");

    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
}

// GET /v0/projects/{project}/reports - results and alerts are collapsed by default
#[tokio::test]
async fn reports_list_collapses_by_default() {
    let server = TestServer::new().await;
    let user = server
        .signup("Test User", "reportcollapse@example.com")
        .await;
    let org = server.create_org(&user, "Report Collapse Org").await;
    let project = server
        .create_v0_project(&user, &org, "Report Collapse Project")
        .await;

    let project_slug: &str = project.slug.as_ref();
    post_report(&server, &user.token, project_slug).await;

    let resp = server
        .client
        .get(server.api_url(&format!("/v0/projects/{}/reports", project_slug)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .send()
        .await
        .expect("Request failed");

    assert_eq!(resp.status(), StatusCode::OK);
    let reports: serde_json::Value = resp.json().await.expect("Failed to parse response");
    let report = reports
        .as_array()
        .expect("Response is not an array")
        .first()
        .expect("Response is empty");
    // The results and alerts keys are omitted entirely, not just empty
    assert!(report.get("results").is_none());
    assert!(report.get("alerts").is_none());
    assert_counts(report.get("counts").expect("Report missing counts"));

    // The collapsed response still parses as the typed JsonReports
    let reports: JsonReports =
        serde_json::from_value(reports).expect("Failed to parse typed response");
    let report = reports.0.first().expect("Reports are empty");
    assert!(report.results.is_none());
    assert!(report.alerts.is_none());
}

// GET /v0/projects/{project}/reports?expand=true - full results and alerts
#[tokio::test]
async fn reports_list_expand_true_includes_full_report() {
    let server = TestServer::new().await;
    let user = server.signup("Test User", "reportexpand@example.com").await;
    let org = server.create_org(&user, "Report Expand Org").await;
    let project = server
        .create_v0_project(&user, &org, "Report Expand Project")
        .await;

    let project_slug: &str = project.slug.as_ref();
    post_report(&server, &user.token, project_slug).await;

    let resp = server
        .client
        .get(server.api_url(&format!(
            "/v0/projects/{}/reports?expand=true",
            project_slug
        )))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .send()
        .await
        .expect("Request failed");

    assert_eq!(resp.status(), StatusCode::OK);
    let reports: JsonReports = resp.json().await.expect("Failed to parse response");
    let report = reports.0.first().expect("Reports are empty");
    let results = report.results.as_ref().expect("Report missing results");
    let alerts = report.alerts.as_ref().expect("Report missing alerts");
    // The counts are consistent with the full results and alerts
    assert_eq!(results.len(), report.counts.results.len());
    for (iteration, counts) in results.iter().zip(&report.counts.results) {
        assert_eq!(iteration.len(), counts.benchmarks as usize);
    }
    assert_eq!(alerts.len(), report.counts.alerts.total as usize);
}

/// Give a report so many more results, each of 1 metric in an iteration of its own.
fn grow_report(server: &TestServer, report: ReportUuid, count: u32) {
    server
        .db_conn()
        .batch_execute(&format!(
            "WITH RECURSIVE count(n) AS \
             (SELECT 1 UNION ALL SELECT n + 1 FROM count WHERE n < {count}) \
             INSERT INTO report_benchmark (uuid, report_id, iteration, benchmark_id, variant_id) \
             SELECT printf('00000000-0000-0000-0001-%012d', n), report_id, iteration + n, \
             benchmark_id, variant_id \
             FROM count, report_benchmark JOIN report ON report.id = report_id \
             WHERE report.uuid = '{report}'; \
             INSERT INTO metric (uuid, report_benchmark_id, measure_id, name, value) \
             SELECT printf('00000000-0000-0000-0002-%012d', added.id), added.id, \
             metric.measure_id, metric.name, metric.value \
             FROM report JOIN report_benchmark AS added ON added.report_id = report.id \
             CROSS JOIN report_benchmark AS first ON first.report_id = report.id \
             AND first.iteration = 0 \
             JOIN metric ON metric.report_benchmark_id = first.id \
             WHERE report.uuid = '{report}' AND added.iteration > 0"
        ))
        .expect("Failed to grow the report");
}

// GET /v0/projects/{project}/reports?expand=true - kills a page that expands every report however
// many metrics they hold, one that expands a later report past the one that did not fit, and one
// that leaves such a report out
#[tokio::test]
async fn reports_list_expands_up_to_a_limit() {
    let server = TestServer::new().await;
    let (token, slug) = ingest_project(&server, "expandlimit").await;
    let mut posted = Vec::new();
    for minute in 0..3 {
        let report = adapted_report("json", BMF_V0, minute);
        posted.push(post_report_body(&server, &token, &slug, &report).await.uuid);
    }
    let [oldest, middle, newest] = posted.as_slice() else {
        panic!("3 reports");
    };
    let expanded = async || {
        let resp = server
            .client
            .get(server.api_url(&format!("/v0/projects/{slug}/reports?expand=true")))
            .header(
                bencher_json::AUTHORIZATION,
                bencher_json::bearer_header(&token),
            )
            .send()
            .await
            .expect("Request failed");
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(resp.headers()["X-Total-Count"], "3");
        let reports: JsonReports = resp.json().await.expect("Failed to parse response");
        reports
            .0
            .iter()
            .map(|report| {
                assert_eq!(report.results.is_some(), report.alerts.is_some());
                let iterations = report.counts.results.len();
                (report.uuid, report.results.is_some(), iterations)
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(
        expanded().await,
        [(*newest, true, 1), (*middle, true, 1), (*oldest, true, 1)]
    );
    // With the newest report's metric, 1 more than a page expands.
    grow_report(&server, *middle, (1 << 16) - 1);
    assert_eq!(
        expanded().await,
        [
            (*newest, true, 1),
            (*middle, false, 1 << 16),
            (*oldest, false, 1)
        ]
    );
}

// GET /v0/projects/{project}/reports/{report} - always returns the full report
#[tokio::test]
async fn reports_get_one_always_full() {
    let server = TestServer::new().await;
    let user = server.signup("Test User", "reportgetone@example.com").await;
    let org = server.create_org(&user, "Report GetOne Org").await;
    let project = server
        .create_v0_project(&user, &org, "Report GetOne Project")
        .await;

    let project_slug: &str = project.slug.as_ref();
    let report = post_report(&server, &user.token, project_slug).await;

    let resp = server
        .client
        .get(server.api_url(&format!(
            "/v0/projects/{}/reports/{}",
            project_slug, report.uuid
        )))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .send()
        .await
        .expect("Request failed");

    assert_eq!(resp.status(), StatusCode::OK);
    let report: JsonReport = resp.json().await.expect("Failed to parse response");
    assert!(report.results.is_some());
    assert!(report.alerts.is_some());
}

// POST /v0/projects/{project}/reports - response includes full results, alerts, and counts
#[tokio::test]
async fn reports_post_full_with_counts() {
    let server = TestServer::new().await;
    let user = server.signup("Test User", "reportpost@example.com").await;
    let org = server.create_org(&user, "Report Post Org").await;
    let project = server
        .create_v0_project(&user, &org, "Report Post Project")
        .await;

    let project_slug: &str = project.slug.as_ref();
    let report = post_report(&server, &user.token, project_slug).await;

    assert!(report.results.is_some());
    assert!(report.alerts.is_some());
    let counts = serde_json::to_value(&report.counts).expect("Failed to serialize counts");
    assert_counts(&counts);
}

// DELETE /v0/projects/{project}/reports/{report} - not found
#[tokio::test]
async fn reports_delete_not_found() {
    let server = TestServer::new().await;
    let user = server
        .signup("Test User", "reportdelnotfound@example.com")
        .await;
    let org = server.create_org(&user, "Report Del NotFound Org").await;
    let project = server
        .create_project(&user, &org, "Report Del NotFound Project")
        .await;

    let project_slug: &str = project.slug.as_ref();
    let resp = server
        .client
        .delete(server.api_url(&format!(
            "/v0/projects/{}/reports/00000000-0000-0000-0000-000000000000",
            project_slug
        )))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .send()
        .await
        .expect("Request failed");

    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
}

// POST /v0/projects/{project}/reports - ingest creates each benchmark with its
// empty variant and rides every result on it
#[tokio::test]
async fn reports_ingest_empty_variants() {
    let server = TestServer::new().await;
    let user = server
        .signup("Test User", "reportvariant@example.com")
        .await;
    let org = server.create_org(&user, "Report Variant Org").await;
    let project = server
        .create_v0_project(&user, &org, "Report Variant Project")
        .await;

    let project_slug: &str = project.slug.as_ref();
    let report = post_report(&server, &user.token, project_slug).await;
    assert_eq!(
        report.results.as_ref().map(Vec::len),
        Some(2),
        "two iterations were ingested"
    );

    let mut conn = server.db_conn();
    let benchmark_ids: Vec<i32> = schema::benchmark::table
        .select(schema::benchmark::id)
        .load(&mut conn)
        .expect("Failed to load benchmarks");
    assert_eq!(benchmark_ids.len(), 2, "two benchmarks were ingested");

    for benchmark_id in benchmark_ids {
        let parameters: Vec<ParameterSet> = schema::variant::table
            .filter(schema::variant::benchmark_id.eq(benchmark_id))
            .select(schema::variant::parameters)
            .load(&mut conn)
            .expect("Failed to load parameters");
        assert_eq!(
            parameters,
            vec![ParameterSet::default()],
            "benchmark {benchmark_id} must have exactly one empty variant"
        );
    }

    let report_benchmarks: Vec<(i32, i32)> = schema::report_benchmark::table
        .select((
            schema::report_benchmark::benchmark_id,
            schema::report_benchmark::variant_id,
        ))
        .load(&mut conn)
        .expect("Failed to load report benchmarks");
    assert_eq!(
        report_benchmarks.len(),
        4,
        "two iterations of two benchmarks"
    );
    for (benchmark_id, variant_id) in report_benchmarks {
        assert_eq!(
            variant_id,
            get_empty_variant(&mut conn, benchmark_id),
            "every report benchmark rides its own benchmark's empty variant"
        );
    }
}

// POST /v0/projects/{project}/reports - benchmarks whose long names share their first
// 64 slug characters each get their own slug, which ends in a hash of the name
#[tokio::test]
async fn reports_long_benchmark_names_get_unique_slugs() {
    let server = TestServer::new().await;
    let user = server
        .signup("Test User", "reportlongnames@example.com")
        .await;
    let org = server.create_org(&user, "Report Long Names Org").await;
    let project = server
        .create_project(&user, &org, "Report Long Names Project")
        .await;
    let other_project = server
        .create_project(&user, &org, "Report Long Names Other")
        .await;

    let names: Vec<String> = (1..=100)
        .map(|i| {
            format!(
                "my_crate::module_000::submodule::another_level::nested_group::bench_fn_name_{i:04}"
            )
        })
        .collect();
    let truncated = names
        .first()
        .and_then(Slug::new)
        .expect("Invalid benchmark name");
    let prefix: String = truncated.as_ref().chars().take(55).chain(['-']).collect();
    for name in &names {
        assert!(name.len() > Slug::MAX_LEN, "{name}");
        assert_eq!(Slug::new(name).as_ref(), Some(&truncated), "{name}");
    }

    let slugs = post_named_benchmarks(&server, &user.token, project.slug.as_ref(), &names).await;
    assert_eq!(slugs.len(), names.len());
    let unique: std::collections::HashSet<&String> = slugs.values().collect();
    assert_eq!(
        unique.len(),
        names.len(),
        "every benchmark has its own slug"
    );
    for (name, slug) in &slugs {
        assert!(slug.parse::<Slug>().is_ok(), "{name}: {slug}");
        assert_eq!(slug.len(), Slug::MAX_LEN, "{name}: {slug}");
        assert!(slug.starts_with(&prefix), "{name}: {slug}");
    }

    let other_slugs = post_named_benchmarks(
        &server,
        &user.token,
        other_project.slug.as_ref(),
        names.get(..3).expect("Too few names"),
    )
    .await;
    assert_eq!(other_slugs.len(), 3);
    for (name, slug) in &other_slugs {
        assert_eq!(slugs.get(name), Some(slug), "{name}");
    }
}

/// Post one version 0 iteration of `names`, each with one latency, and return the slug of each
/// new benchmark by name.
async fn post_named_benchmarks(
    server: &TestServer,
    token: &str,
    project_slug: &str,
    names: &[String],
) -> std::collections::HashMap<String, String> {
    let results: serde_json::Map<String, serde_json::Value> = names
        .iter()
        .map(|name| {
            (
                name.clone(),
                serde_json::json!({ "latency": { "value": 1.0 } }),
            )
        })
        .collect();
    let resp = server
        .client
        .post(server.api_url(&format!("/v0/projects/{}/reports", project_slug)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(token),
        )
        .json(&serde_json::json!({
            "branch": "main",
            "testbed": "localhost",
            "start_time": "2024-01-01T00:00:00Z",
            "end_time": "2024-01-01T00:01:00Z",
            "results": [serde_json::Value::Object(results).to_string()],
            "bmf_version": 0
        }))
        .send()
        .await
        .expect("Request failed");
    let status = resp.status();
    assert_eq!(
        status,
        StatusCode::CREATED,
        "{}",
        resp.text().await.unwrap_or_default()
    );

    let project_id = get_project_id(server, project_slug);
    schema::benchmark::table
        .filter(schema::benchmark::project_id.eq(project_id))
        .select((schema::benchmark::name, schema::benchmark::slug))
        .load::<(String, String)>(&mut server.db_conn())
        .expect("Failed to load benchmarks")
        .into_iter()
        .collect()
}

// POST /v0/projects/{project}/reports - a paid organization past its daily metrics
// limit is refused, and is not told to buy the plan it already has
#[cfg(feature = "plus")]
#[tokio::test]
async fn reports_post_refuses_a_paid_org_past_its_daily_metrics_limit() {
    let server = TestServer::new_with_creation_and_plus_limits(u32::MAX, u32::MAX, 4).await;
    let branch: BranchName = "main".parse().expect("Invalid branch name");
    let (user, project) = plan_project(&server, "paid", true).await;

    let (status, body) = post_metrics(&server, &user, &project, &branch, 4).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");

    let (status, body) = post_metrics(&server, &user, &project, &branch, 1).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{body}");
    assert!(body.contains("for Metric creation"), "{body}");
    assert!(!body.contains("pricing"), "{body}");
}

// POST /v0/projects/{project}/reports - a paid organization is held to its own daily
// metrics limit, not the claimed one that refuses an organization with no plan
#[cfg(feature = "plus")]
#[tokio::test]
async fn reports_post_admits_a_paid_org_past_the_claimed_limit() {
    let server = TestServer::new_with_creation_and_plus_limits(4, 4, 8).await;
    let branch: BranchName = "main".parse().expect("Invalid branch name");

    let (user, project) = plan_project(&server, "free", false).await;
    let (status, body) = post_metrics(&server, &user, &project, &branch, 4).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let (status, body) = post_metrics(&server, &user, &project, &branch, 1).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{body}");
    assert!(body.contains("pricing"), "{body}");

    let (user, project) = plan_project(&server, "paid", true).await;
    let (status, body) = post_metrics(&server, &user, &project, &branch, 4).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let (status, body) = post_metrics(&server, &user, &project, &branch, 1).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
}

// POST /v0/projects/{project}/reports - an organization whose license has expired is not
// paid, so it is held to the claimed limit and not the daily metrics limit of a paid
// organization
#[cfg(feature = "plus")]
#[tokio::test]
async fn reports_post_holds_an_expired_license_to_the_claimed_limit() {
    let server = TestServer::new_with_creation_and_plus_limits(4, 4, 0).await;
    let branch: BranchName = "main".parse().expect("Invalid branch name");
    let (user, project) = expired_license_project(&server, "expired-license").await;

    let (status, body) = post_metrics(&server, &user, &project, &branch, 4).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let (status, body) = post_metrics(&server, &user, &project, &branch, 1).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{body}");
    assert!(body.contains("pricing"), "{body}");
}

/// Post a report of one BMF v1 benchmark with these measures and return its body.
async fn post_v1_report(
    server: &TestServer,
    token: &str,
    project_slug: &str,
    measures: serde_json::Value,
) -> String {
    let (status, body) = try_post_v1_report(server, token, project_slug, measures).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    body
}

async fn try_post_v1_report(
    server: &TestServer,
    token: &str,
    project_slug: &str,
    measures: serde_json::Value,
) -> (StatusCode, String) {
    let results = serde_json::json!({ "bench": [{ "measures": measures }] });
    try_post_ingest(
        server,
        token,
        project_slug,
        &ingest_report(&[results.to_string()], 1),
    )
    .await
}

/// A report that names 34 metrics on one measure, two past the per measure cap of 32.
async fn post_report_past_the_metric_cap(
    server: &TestServer,
    token: &str,
    project_slug: &str,
) -> JsonReport {
    let names = (1..=34)
        .map(|n| (format!("p{n}"), serde_json::json!(n)))
        .collect::<serde_json::Map<_, _>>();
    let body = post_v1_report(
        server,
        token,
        project_slug,
        serde_json::json!({ "latency": names }),
    )
    .await;
    serde_json::from_str(&body).expect("Failed to parse the report")
}

fn report_warning_rows(server: &TestServer, report_id: ReportId) -> i64 {
    schema::report_warning::table
        .filter(schema::report_warning::report_id.eq(report_id))
        .count()
        .get_result(&mut server.db_conn())
        .expect("Failed to count report warnings")
}

// POST /v0/projects/{project}/reports - the metric names dropped past the per measure cap are a
// warning on the report
#[tokio::test]
async fn reports_post_warns_of_metric_names_past_the_cap() {
    let server = TestServer::new().await;
    let user = server
        .signup("Test User", "reportmetricwarn@example.com")
        .await;
    let org = server.create_org(&user, "Report Metric Warn Org").await;
    let project = server
        .create_project(&user, &org, "Report Metric Warn Project")
        .await;

    let report = post_report_past_the_metric_cap(&server, &user.token, project.slug.as_ref()).await;
    assert_eq!(
        report.warnings,
        Some(vec![skipped(ReportWarningResource::Metric, 2)])
    );
}

// POST /v0/projects/{project}/reports - a report over its organization's license is accepted
// with both its skip warnings and its license warning, and only the skip warnings are kept
#[cfg(feature = "plus")]
#[tokio::test]
async fn reports_post_over_the_license_keeps_its_warnings() {
    use bencher_api_tests::license::{DAY, after, sign_license};
    use bencher_json::{
        Entitlements,
        organization::plan::{JsonLicenseOver, JsonReportLicense},
        project::Visibility,
    };

    let server = TestServer::new().await;
    let user = server
        .signup("Test User", "reportlicensewarn@example.com")
        .await;
    let org = server.create_org(&user, "Report License Warn Org").await;
    let now = server.now();
    server
        .license_org_with(
            &user,
            &org,
            &sign_license(org.uuid, 1, now, after(now, 365 * DAY)),
        )
        .await;
    let project = server
        .create_project(&user, &org, "Report License Warn Project")
        .await;
    diesel::update(schema::project::table.filter(schema::project::uuid.eq(project.uuid)))
        .set(schema::project::visibility.eq(Visibility::Private))
        .execute(&mut server.db_conn())
        .expect("Failed to make the project private");
    let project_slug: &str = project.slug.as_ref();

    // Two measures are two Benchmark Series, past the license of one, and two names pass the
    // cap of 32.
    let mut latency = (1..=33)
        .map(|n| (format!("p{n}"), serde_json::json!(n)))
        .collect::<serde_json::Map<_, _>>();
    latency.insert("value".to_owned(), serde_json::json!(1.0));
    let measures = serde_json::json!({ "latency": latency, "throughput": { "value": 1.0 } });
    let (status, body) = try_post_v1_report(&server, &user.token, project_slug, measures).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let created: JsonReport = serde_json::from_str(&body).expect("Failed to parse the report");
    assert_eq!(
        created.warnings,
        Some(vec![skipped(ReportWarningResource::Metric, 2)])
    );
    assert_eq!(
        created.license,
        Some(JsonReportLicense {
            over: Some(JsonLicenseOver {
                active_series: 2,
                series: Entitlements::MIN,
            }),
            grace: None,
        })
    );

    let report_uuid: ReportUuid = schema::report::table
        .select(schema::report::uuid)
        .first(&mut server.db_conn())
        .expect("Failed to load the report");
    let resp = server
        .client
        .get(server.api_url(&format!(
            "/v0/projects/{project_slug}/reports/{report_uuid}"
        )))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::OK);
    let report: JsonReport = resp.json().await.expect("Failed to parse response");
    assert_eq!(
        report.warnings,
        Some(vec![skipped(ReportWarningResource::Metric, 2)])
    );
    assert_eq!(report.license, None);
}

// POST /v0/projects/{project}/reports - a report that skipped nothing has no `warnings` key, so
// its bytes are what they were before warnings existed
#[tokio::test]
async fn reports_post_without_warnings_omits_the_key() {
    let server = TestServer::new().await;
    let user = server.signup("Test User", "reportnowarn@example.com").await;
    let org = server.create_org(&user, "Report No Warn Org").await;
    let project = server
        .create_project(&user, &org, "Report No Warn Project")
        .await;

    let body = post_v1_report(
        &server,
        &user.token,
        project.slug.as_ref(),
        serde_json::json!({ "latency": { "value": 1.0 } }),
    )
    .await;
    let report: serde_json::Value = serde_json::from_str(&body).expect("Failed to parse");
    assert!(report.get("warnings").is_none(), "{body}");
}

// GET /v0/projects/{project}/reports - the warnings are only read for one report, so a page of
// reports does not carry them, expanded or not
#[tokio::test]
async fn reports_list_omits_warnings() {
    let server = TestServer::new().await;
    let user = server
        .signup("Test User", "reportexpandwarn@example.com")
        .await;
    let org = server.create_org(&user, "Report Expand Warn Org").await;
    let project = server
        .create_project(&user, &org, "Report Expand Warn Project")
        .await;
    let project_slug: &str = project.slug.as_ref();
    let report = post_report_past_the_metric_cap(&server, &user.token, project_slug).await;
    assert_eq!(
        report.warnings,
        Some(vec![skipped(ReportWarningResource::Metric, 2)]),
        "the report has warnings"
    );

    for (query, expand) in [("", false), ("?expand=true", true)] {
        let resp = server
            .client
            .get(server.api_url(&format!("/v0/projects/{project_slug}/reports{query}")))
            .header(
                bencher_json::AUTHORIZATION,
                bencher_json::bearer_header(&user.token),
            )
            .send()
            .await
            .expect("Request failed");
        assert_eq!(resp.status(), StatusCode::OK);
        let reports: JsonReports = resp.json().await.expect("Failed to parse response");
        let listed = reports.0.first().expect("Reports are empty");
        assert_eq!(listed.results.is_some(), expand, "expand: {expand}");
        assert!(listed.warnings.is_none(), "expand: {expand}");
    }
}

/// List a project's reports, returning their UUIDs in the order listed and the total count.
async fn list_reports(
    server: &TestServer,
    token: &str,
    project_slug: &str,
    query: &str,
) -> (Vec<ReportUuid>, u64) {
    let resp = server
        .client
        .get(server.api_url(&format!("/v0/projects/{project_slug}/reports{query}")))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(token),
        )
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::OK, "{query}");
    let total = resp
        .headers()
        .get("x-total-count")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse().ok())
        .expect("No total count");
    let reports: JsonReports = resp.json().await.expect("Failed to parse response");
    (
        reports.0.into_iter().map(|report| report.uuid).collect(),
        total,
    )
}

async fn post_report_body(
    server: &TestServer,
    token: &str,
    project_slug: &str,
    body: &serde_json::Value,
) -> JsonReport {
    let (status, text) = try_post_ingest(server, token, project_slug, body).await;
    assert_eq!(status, StatusCode::CREATED, "{text}");
    serde_json::from_str(&text).expect("Failed to parse the report")
}

const BMF_V0: &str = r#"{"bench_one": {"latency": {"value": 100.0}}}"#;
const RUST_BENCH: &str = "test bench_one ... bench:       3,161 ns/iter (+/- 975)\n";

/// A report run with `adapter`, starting `minute` minutes into the day.
fn adapted_report(adapter: &str, results: &str, minute: u32) -> serde_json::Value {
    serde_json::json!({
        "branch": "main",
        "testbed": "localhost",
        "start_time": format!("2024-01-01T00:{minute:02}:00Z"),
        "end_time": format!("2024-01-01T00:{minute:02}:30Z"),
        "results": [results],
        "settings": { "adapter": adapter },
    })
}

// GET /v0/projects/{project}/reports?adapter= - the adapter as the list names it, so a language
// adapter is found under magic, and the total counts only what matches
#[tokio::test]
async fn reports_list_filters_by_adapter_as_listed() {
    let server = TestServer::new().await;
    let (token, slug) = ingest_project(&server, "adapterfilter").await;
    let mut posted = Vec::new();
    for (minute, (adapter, results)) in [
        ("json", BMF_V0),
        ("rust", RUST_BENCH),
        ("magic", BMF_V0),
        ("rust_bench", RUST_BENCH),
    ]
    .into_iter()
    .enumerate()
    {
        let minute = u32::try_from(minute).expect("Too many reports");
        let report = adapted_report(adapter, results, minute);
        posted.push(post_report_body(&server, &token, &slug, &report).await.uuid);
    }
    let [json, rust, magic, rust_bench] = posted.as_slice() else {
        panic!("Expected four reports");
    };

    for (adapter, expected) in [
        ("json", vec![*json]),
        ("magic", vec![*magic, *rust]),
        ("rust", vec![*magic, *rust]),
        ("rust_bench", vec![*rust_bench]),
        ("go_bench", Vec::new()),
    ] {
        let (listed, total) =
            list_reports(&server, &token, &slug, &format!("?adapter={adapter}")).await;
        assert_eq!(listed, expected, "{adapter}");
        assert_eq!(
            total,
            u64::try_from(expected.len()).expect("Too many reports"),
            "{adapter}"
        );
    }
}

// GET /v0/projects/{project}/reports - reports with the same times are in the order they were made
// in, whichever way the list goes, so the pages of a list hold each report once. A window holds a
// report that starts or ends right at its limit.
//
// Kills: ties in the order of the testbeds or in no order, a page sorted another way than the list
// that it is cut from, and a window whose limits are left out.
#[tokio::test]
async fn reports_list_has_one_order_over_all_pages() {
    let server = TestServer::new().await;
    let (token, slug) = ingest_project(&server, "listorder").await;
    let mut posted = Vec::new();
    // The testbeds are made in turn, and later reports ran on earlier ones.
    for (minute, testbed) in [
        (0, "a"),
        (1, "b"),
        (1, "c"),
        (1, "b"),
        (1, "a"),
        (1, "c"),
        (2, "a"),
    ] {
        let mut report = adapted_report("json", BMF_V0, minute);
        report["testbed"] = testbed.into();
        posted.push(post_report_body(&server, &token, &slug, &report).await.uuid);
    }
    diesel::update(schema::report::table)
        .set(schema::report::created.eq(base_timestamp()))
        .execute(&mut server.db_conn())
        .expect("Failed to set when the reports were created");
    let [first, ties @ .., last] = posted.as_slice() else {
        panic!("Expected seven reports");
    };
    let start = 1_704_067_200_000i64;
    let (minute, half) = (60_000, 30_000);

    for (direction, before, after) in [("asc", first, last), ("desc", last, first)] {
        let ordered: Vec<_> = std::iter::once(before).chain(ties).chain([after]).collect();
        for (window, expected) in [
            (String::new(), ordered.as_slice()),
            (
                format!(
                    "&start_time={}&end_time={}",
                    start + minute,
                    start + minute + half
                ),
                &ordered[1..6],
            ),
        ] {
            let mut listed = Vec::new();
            for page in 1..=4 {
                let query = format!("?direction={direction}&per_page=2&page={page}{window}");
                let (reports, total) = list_reports(&server, &token, &slug, &query).await;
                assert_eq!(total, expected.len() as u64, "{query}");
                listed.extend(reports);
            }
            assert!(
                listed.iter().eq(expected.iter().copied()),
                "{direction}{window}: {listed:?} is not {expected:?}"
            );
        }
        let (listed, _) = list_reports(
            &server,
            &token,
            &slug,
            &format!("?direction={direction}&end_time={}", start + half),
        )
        .await;
        assert_eq!(listed, [*first], "{direction}");
    }
}

// GET /v0/projects/{project}/reports?alerts=active - only the reports with an alert that is still
// active, whatever their other alerts
#[tokio::test]
async fn reports_list_filters_by_alerts_active() {
    let server = TestServer::new().await;
    let user = server
        .signup("Test User", "reportactivealerts@example.com")
        .await;
    let org = server.create_org(&user, "Report Active Alerts Org").await;
    let project = server
        .create_v0_project(&user, &org, "Report Active Alerts Project")
        .await;
    let slug = project.slug.to_string();

    let report = |day: usize, one: f64, two: f64| {
        let results = serde_json::json!({
            "bench_one": { "latency": { "value": one } },
            "bench_two": { "latency": { "value": two } },
        });
        serde_json::json!({
            "branch": "main",
            "testbed": "localhost",
            "start_time": format!("2024-01-{day:02}T00:00:00Z"),
            "end_time": format!("2024-01-{day:02}T00:01:00Z"),
            "results": [results.to_string()],
        })
    };
    for (day, value) in [10.0, 10.1, 9.9, 10.0, 10.2].into_iter().enumerate() {
        let body = report(day + 1, value, value);
        post_report_body(&server, &user.token, &slug, &body).await;
        if day == 0 {
            let resp = server
                .client
                .post(server.api_url(&format!("/v0/projects/{slug}/thresholds")))
                .header(
                    bencher_json::AUTHORIZATION,
                    bencher_json::bearer_header(&user.token),
                )
                .json(&serde_json::json!({
                    "branch": "main",
                    "testbed": "localhost",
                    "measure": "latency",
                    "test": "t_test",
                    "min_sample_size": 2,
                    "max_sample_size": 64,
                    "upper_boundary": 0.98,
                }))
                .send()
                .await
                .expect("Request failed");
            assert_eq!(resp.status(), StatusCode::CREATED);
        }
    }
    // Each jump raises one alert; the first is dismissed.
    let dismissed = post_report_body(&server, &user.token, &slug, &report(6, 1000.0, 10.0)).await;
    let active = post_report_body(&server, &user.token, &slug, &report(7, 10.1, 1000.0)).await;
    let alerts = |report: &JsonReport| report.alerts.clone().expect("No alerts");
    assert_eq!(alerts(&dismissed).len(), 1);
    assert_eq!(alerts(&active).len(), 1);
    for alert in alerts(&dismissed) {
        let resp = server
            .client
            .patch(server.api_url(&format!("/v0/projects/{slug}/alerts/{}", alert.uuid)))
            .header(
                bencher_json::AUTHORIZATION,
                bencher_json::bearer_header(&user.token),
            )
            .json(&serde_json::json!({ "status": "dismissed" }))
            .send()
            .await
            .expect("Request failed");
        assert_eq!(resp.status(), StatusCode::OK);
    }

    let (listed, total) = list_reports(&server, &user.token, &slug, "?alerts=active").await;
    assert_eq!(listed, vec![active.uuid]);
    assert_eq!(total, 1);
}

// GET /v0/projects/{project}/reports - each iteration counts its lines, one per variant, measure,
// and metric name, alike when the report is posted and when the list collapses it
#[tokio::test]
async fn reports_count_the_lines_of_each_iteration() {
    let server = TestServer::new().await;
    let (token, slug) = ingest_project(&server, "reportlines").await;
    let results = serde_json::json!({
        "bench_one": [{ "measures": { "latency": { "value": 1.0, "p99": 2.0 } } }],
        "bench_two": [{ "measures": { "latency": { "value": 3.0 } } }],
    });
    let posted = post_report_body(
        &server,
        &token,
        &slug,
        &ingest_report(&[results.to_string()], 1),
    )
    .await;
    let counts = vec![JsonReportIterationCounts {
        benchmarks: 2,
        measures: 1,
        lines: 3,
    }];
    assert_eq!(posted.counts.results, counts);

    let resp = server
        .client
        .get(server.api_url(&format!("/v0/projects/{slug}/reports")))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&token),
        )
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::OK);
    let reports: JsonReports = resp.json().await.expect("Failed to parse response");
    let listed = reports.0.first().expect("Reports are empty");
    assert_eq!(listed.counts.results, counts);
}

// DELETE /v0/projects/{project}/reports/{report} - deleting a report deletes its warnings
#[tokio::test]
async fn reports_delete_deletes_warnings() {
    let server = TestServer::new().await;
    let user = server
        .signup("Test User", "reportdelwarn@example.com")
        .await;
    let org = server.create_org(&user, "Report Del Warn Org").await;
    let project = server
        .create_project(&user, &org, "Report Del Warn Project")
        .await;
    let project_slug: &str = project.slug.as_ref();
    let report = post_report_past_the_metric_cap(&server, &user.token, project_slug).await;
    let report_id: ReportId = schema::report::table
        .filter(schema::report::uuid.eq(report.uuid))
        .select(schema::report::id)
        .first(&mut server.db_conn())
        .expect("Failed to load the report id");
    assert_eq!(report_warning_rows(&server, report_id), 1);

    let resp = server
        .client
        .delete(server.api_url(&format!(
            "/v0/projects/{project_slug}/reports/{}",
            report.uuid
        )))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);
    assert_eq!(report_warning_rows(&server, report_id), 0);
}

/// A signed up user's token and the slug of a new project to report into.
async fn ingest_project(server: &TestServer, label: &str) -> (String, String) {
    let user = server
        .signup("Test User", &format!("ingest{label}@example.com"))
        .await;
    let org = server
        .create_org(&user, &format!("Ingest Org {label}"))
        .await;
    let project = server
        .create_v0_project(&user, &org, &format!("Ingest Project {label}"))
        .await;
    (user.token, project.slug.to_string())
}

fn ingest_report(results: &[String], bmf_version: u8) -> serde_json::Value {
    serde_json::json!({
        "branch": "main",
        "testbed": "localhost",
        "start_time": "2024-01-01T00:00:00Z",
        "end_time": "2024-01-01T00:01:00Z",
        "results": results,
        "bmf_version": bmf_version,
        "settings": { "adapter": "json" },
    })
}

async fn try_post_ingest(
    server: &TestServer,
    token: &str,
    project_slug: &str,
    report: &serde_json::Value,
) -> (StatusCode, String) {
    let resp = server
        .client
        .post(server.api_url(&format!("/v0/projects/{project_slug}/reports")))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(token),
        )
        .json(report)
        .send()
        .await
        .expect("Request failed");
    let status = resp.status();
    let body = resp.text().await.expect("Failed to read the response");
    (status, body)
}

async fn post_ingest(
    server: &TestServer,
    token: &str,
    project_slug: &str,
    report: &serde_json::Value,
) -> Option<Vec<JsonReportWarning>> {
    let (status, body) = try_post_ingest(server, token, project_slug, report).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let report: JsonReport = serde_json::from_str(&body).expect("Failed to parse the report");
    report.warnings
}

fn skipped(resource: ReportWarningResource, count: u32) -> JsonReportWarning {
    JsonReportWarning {
        resource,
        action: ReportWarningAction::Skip,
        count,
    }
}

/// Every metric a project ingested, as its benchmark, its variant's parameters, its measure, and
/// its name, sorted.
fn ingested(server: &TestServer, project_slug: &str) -> Vec<(String, String, String, String)> {
    let project_id = get_project_id(server, project_slug);
    let mut ingested = schema::metric::table
        .inner_join(
            schema::report_benchmark::table
                .inner_join(schema::benchmark::table)
                .inner_join(schema::variant::table),
        )
        .inner_join(schema::measure::table)
        .filter(schema::benchmark::project_id.eq(project_id))
        .select((
            schema::benchmark::name,
            schema::variant::parameters,
            schema::measure::slug,
            schema::metric::name,
        ))
        .load::<(BenchmarkName, ParameterSet, Slug, MetricName)>(&mut server.db_conn())
        .expect("Failed to load the ingested metrics")
        .into_iter()
        .map(|(benchmark, parameters, measure, metric)| {
            (
                benchmark.to_string(),
                parameters.canonical(),
                measure.to_string(),
                metric.to_string(),
            )
        })
        .collect::<Vec<_>>();
    ingested.sort();
    ingested
}

fn row(
    benchmark: &str,
    parameters: &str,
    measure: &str,
    metric: &str,
) -> (String, String, String, String) {
    (
        benchmark.to_owned(),
        parameters.to_owned(),
        measure.to_owned(),
        metric.to_owned(),
    )
}

fn long_benchmark() -> String {
    "b".repeat(BenchmarkName::MAX_LEN + 1)
}

/// One past the longest measure or metric name.
fn long_name() -> String {
    "n".repeat(MetricName::MAX_LEN + 1)
}

// A harness that supplies no parameters of its own still gets the run's parameters
// on every benchmark, even when the adapter is chosen automatically.
#[tokio::test]
async fn reports_post_adds_run_parameters_to_harness_output() {
    let server = TestServer::new().await;
    let (token, slug) = ingest_project(&server, "harnessparams").await;
    let settings = serde_json::json!({
        "adapter": "magic", "parameters": { "cores": 4 }, "benchmark_prefix": "api "
    });
    let output = format!("{RUST_BENCH}test bench_two ... bench:       5,127 ns/iter (+/- 200)\n");
    let report = settled_report(&output, 1, &settings);
    assert_eq!(post_ingest(&server, &token, &slug, &report).await, None);
    assert_eq!(
        ingested(&server, &slug),
        vec![
            row("api bench_one", r#"{"cores":4}"#, "latency", "median"),
            row("api bench_one", r#"{"cores":4}"#, "latency", "range"),
            row("api bench_two", r#"{"cores":4}"#, "latency", "median"),
            row("api bench_two", r#"{"cores":4}"#, "latency", "range"),
        ]
    );
}

#[tokio::test]
async fn reports_post_adds_run_parameters_to_every_variant_and_iteration() {
    let server = TestServer::new().await;
    let (token, slug) = ingest_project(&server, "runparams").await;
    let results = serde_json::json!({
        "sort": [
            { "parameters": { "size": 1 }, "measures": { "latency": { "mean": 3 } } },
            { "parameters": { "size": 2 }, "measures": { "latency": { "mean": 5 } } }
        ]
    });
    let mut report = ingest_report(&[results.to_string(), results.to_string()], 1);
    report["settings"]["parameters"] = serde_json::json!({"boost": true, "kernel": "7.3.5"});
    let warnings = post_ingest(&server, &token, &slug, &report).await;
    assert_eq!(warnings, None);
    let small = row(
        "sort",
        r#"{"boost":true,"kernel":"7.3.5","size":1}"#,
        "latency",
        "mean",
    );
    let large = row(
        "sort",
        r#"{"boost":true,"kernel":"7.3.5","size":2}"#,
        "latency",
        "mean",
    );
    assert_eq!(
        ingested(&server, &slug),
        vec![small.clone(), small, large.clone(), large]
    );
}

#[tokio::test]
async fn reports_post_refuses_invalid_run_parameters_before_storing_metrics() {
    let server = TestServer::new().await;
    let (token, slug) = ingest_project(&server, "badparams").await;
    let full = (0..MAX_PARAMETER_KEYS)
        .map(|n| (format!("k{n}"), serde_json::json!(n)))
        .collect::<serde_json::Map<_, _>>();
    let sized = r#"{"sort":[{"parameters":{"size":1},"measures":{"latency":{"mean":3}}}]}"#;
    for (version, parameters, message) in [
        (0, serde_json::json!({"boost":true}), "BMF version 1"),
        (1, serde_json::json!({"Bencher.cmd":"x"}), "reserved"),
        (1, serde_json::json!({"size":2}), "size"),
        (1, serde_json::json!(full), "16"),
    ] {
        // Put the conflicting variant last to catch a write of the first iteration.
        let mut report = if version == 0 {
            ingest_report(&[BMF_V0.to_owned()], version)
        } else {
            ingest_report(&[BMF_V1.to_owned(), sized.to_owned()], version)
        };
        report["settings"]["parameters"] = parameters;
        let (status, body) = try_post_ingest(&server, &token, &slug, &report).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert!(body.contains(message), "{body}");
        assert_eq!(ingested(&server, &slug), []);
    }
}

// POST /v0/projects/{project}/reports - a variant whose parameters fail validation is skipped
// and warned of, whichever way they fail
#[tokio::test]
async fn reports_post_skips_a_variant_whose_parameters_fail_validation() {
    let server = TestServer::new().await;
    let (token, project_slug) = ingest_project(&server, "badvariant").await;

    let too_many_keys = (0..=MAX_PARAMETER_KEYS)
        .map(|n| (format!("k{n}"), serde_json::json!(n)))
        .collect::<serde_json::Map<_, _>>();
    let measures = serde_json::json!({ "latency": { "value": 1.0 } });
    let results = serde_json::json!({
        "bench": [
            { "parameters": { "size": 1 }, "measures": measures },
            { "parameters": too_many_keys, "measures": measures },
            { "parameters": { "size": [1] }, "measures": measures },
            { "parameters": { "": 1 }, "measures": measures },
        ]
    });
    let report = ingest_report(&[results.to_string()], 1);
    let warnings = post_ingest(&server, &token, &project_slug, &report).await;

    assert_eq!(
        warnings,
        Some(vec![skipped(ReportWarningResource::Variant, 3)])
    );
    assert_eq!(
        ingested(&server, &project_slug),
        vec![row("bench", r#"{"size":1}"#, "latency", "value")]
    );
}

// POST /v0/projects/{project}/reports - an empty string is a parameter value of its own
//
// Kills: an empty string value rejected, which skips its variant with a warning, or stored as if
// the key were unset.
#[tokio::test]
async fn reports_post_ingests_an_empty_parameter_value() {
    let server = TestServer::new().await;
    let (token, project_slug) = ingest_project(&server, "emptyvalue").await;

    let measures = serde_json::json!({ "latency": { "value": 1.0 } });
    let results = serde_json::json!({
        "bench": [
            { "parameters": { "env": "" }, "measures": measures },
            { "measures": measures },
        ]
    });
    let report = ingest_report(&[results.to_string()], 1);
    let warnings = post_ingest(&server, &token, &project_slug, &report).await;

    assert_eq!(warnings, None);
    assert_eq!(
        ingested(&server, &project_slug),
        vec![
            row("bench", r#"{"env":""}"#, "latency", "value"),
            row("bench", "{}", "latency", "value"),
        ]
    );
}

// POST /v0/projects/{project}/reports - a metric whose name fails validation is skipped and warned
// of, and the rest of its measure is ingested
#[tokio::test]
async fn reports_post_skips_a_metric_whose_name_fails_validation() {
    let server = TestServer::new().await;
    let (token, project_slug) = ingest_project(&server, "badmetric").await;

    let results = serde_json::json!({
        "bench": [{ "measures": { "latency": { "value": 1.0, long_name(): 2.0 } } }]
    });
    let report = ingest_report(&[results.to_string()], 1);
    let warnings = post_ingest(&server, &token, &project_slug, &report).await;

    assert_eq!(
        warnings,
        Some(vec![skipped(ReportWarningResource::Metric, 1)])
    );
    assert_eq!(
        ingested(&server, &project_slug),
        vec![row("bench", "{}", "latency", "value")]
    );
}

/// One BMF v1 payload with one bad benchmark, variant, measure, and metric among good ones. The
/// bad variant also names a bad measure and a bad metric, which are not counted again.
fn one_of_each() -> String {
    serde_json::json!({
        "good": [
            {
                "parameters": { "size": 1 },
                "measures": {
                    "latency": { "value": 1.0, "p99": 2.0, long_name(): 3.0 },
                    long_name(): { "value": 4.0 },
                },
            },
            {
                "parameters": { "size": [2] },
                "measures": {
                    "latency": { "value": 5.0, long_name(): 6.0 },
                    long_name(): { "value": 7.0 },
                },
            },
        ],
        long_benchmark(): [{ "measures": { "latency": { "value": 8.0 } } }],
    })
    .to_string()
}

// POST /v0/projects/{project}/reports - one payload skips each item that fails at its own level,
// with one warning for each, and ingests every good item
#[tokio::test]
async fn reports_post_skips_one_of_each_in_one_v1_payload() {
    let server = TestServer::new().await;
    let (token, project_slug) = ingest_project(&server, "oneofeach").await;

    let report = ingest_report(&[one_of_each()], 1);
    let warnings = post_ingest(&server, &token, &project_slug, &report).await;

    assert_eq!(
        warnings,
        Some(vec![
            skipped(ReportWarningResource::Benchmark, 1),
            skipped(ReportWarningResource::Variant, 1),
            skipped(ReportWarningResource::Measure, 1),
            skipped(ReportWarningResource::Metric, 1),
        ])
    );
    assert_eq!(
        ingested(&server, &project_slug),
        vec![
            row("good", r#"{"size":1}"#, "latency", "p99"),
            row("good", r#"{"size":1}"#, "latency", "value"),
        ]
    );
}

// POST /v0/projects/{project}/reports - a skip is counted in every payload it occurs in
#[tokio::test]
async fn reports_post_counts_a_skip_in_each_payload() {
    let server = TestServer::new().await;
    let (token, project_slug) = ingest_project(&server, "eachpayload").await;

    let report = ingest_report(&[one_of_each(), one_of_each()], 1);
    let warnings = post_ingest(&server, &token, &project_slug, &report).await;

    assert_eq!(
        warnings,
        Some(vec![
            skipped(ReportWarningResource::Benchmark, 2),
            skipped(ReportWarningResource::Variant, 2),
            skipped(ReportWarningResource::Measure, 2),
            skipped(ReportWarningResource::Metric, 2),
        ])
    );
    assert_eq!(
        ingested(&server, &project_slug),
        vec![
            row("good", r#"{"size":1}"#, "latency", "p99"),
            row("good", r#"{"size":1}"#, "latency", "p99"),
            row("good", r#"{"size":1}"#, "latency", "value"),
            row("good", r#"{"size":1}"#, "latency", "value"),
        ]
    );
}

// POST /v0/projects/{project}/reports - a report level field stays strict: a bad branch name is a
// 400 and creates no report, however lenient its results are
#[tokio::test]
async fn reports_post_with_a_bad_branch_name_is_a_bad_request() {
    let server = TestServer::new().await;
    let (token, project_slug) = ingest_project(&server, "badbranch").await;

    let mut report = ingest_report(&[one_of_each()], 1);
    report["branch"] = serde_json::json!("");
    let (status, body) = try_post_ingest(&server, &token, &project_slug, &report).await;

    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    let project_id = get_project_id(&server, &project_slug);
    let reports: i64 = schema::report::table
        .filter(schema::report::project_id.eq(project_id))
        .count()
        .get_result(&mut server.db_conn())
        .expect("Failed to count the reports");
    assert_eq!(reports, 0);
}

// POST /v0/projects/{project}/reports - a benchmark named by a UUID the project does not have is
// a failed lookup, not a skip
#[tokio::test]
async fn reports_post_with_an_unknown_benchmark_uuid_fails() {
    let server = TestServer::new().await;
    let (token, project_slug) = ingest_project(&server, "unknownuuid").await;

    let results = serde_json::json!({
        BenchmarkUuid::new().to_string(): { "latency": { "value": 1.0 } },
    });
    let report = ingest_report(&[results.to_string()], 0);
    let (status, body) = try_post_ingest(&server, &token, &project_slug, &report).await;

    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
}

// POST /v0/projects/{project}/reports - a new benchmark the daily creation ceiling refuses is
// skipped and warned of in every payload it occurs in, and the benchmark it admitted is ingested
#[cfg(feature = "plus")]
#[tokio::test]
async fn reports_post_skips_a_benchmark_past_the_creation_ceiling() {
    // One creation of each resource: the report's branch, testbed, measure, and first benchmark.
    let server = TestServer::new_with_creation_limits(1, 1).await;
    let (token, project_slug) = ingest_project(&server, "benchmarkceiling").await;

    let first = serde_json::json!({ "first": { "latency": { "value": 1.0 } } });
    let both = serde_json::json!({
        "first": { "latency": { "value": 2.0 } },
        "second": { "latency": { "value": 3.0 } },
    });
    let report = ingest_report(&[first.to_string(), both.to_string(), both.to_string()], 0);
    let warnings = post_ingest(&server, &token, &project_slug, &report).await;

    assert_eq!(
        warnings,
        Some(vec![skipped(ReportWarningResource::Benchmark, 2)])
    );
    assert_eq!(
        ingested(&server, &project_slug),
        vec![
            row("first", "{}", "latency", "value"),
            row("first", "{}", "latency", "value"),
            row("first", "{}", "latency", "value"),
        ]
    );
}

// POST /v0/projects/{project}/reports - a new measure the daily creation ceiling refuses is skipped
// and warned of, and the measure it admitted is ingested
#[cfg(feature = "plus")]
#[tokio::test]
async fn reports_post_skips_a_measure_past_the_creation_ceiling() {
    // One creation of each resource: the report's branch, testbed, benchmark, and first measure.
    let server = TestServer::new_with_creation_limits(1, 1).await;
    let (token, project_slug) = ingest_project(&server, "measureceiling").await;

    let first = serde_json::json!({ "bench": { "latency": { "value": 1.0 } } });
    let both = serde_json::json!({
        "bench": {
            "latency": { "value": 2.0 },
            "throughput": { "value": 3.0 },
        }
    });
    let report = ingest_report(&[first.to_string(), both.to_string()], 0);
    let warnings = post_ingest(&server, &token, &project_slug, &report).await;

    assert_eq!(
        warnings,
        Some(vec![skipped(ReportWarningResource::Measure, 1)])
    );
    assert_eq!(
        ingested(&server, &project_slug),
        vec![
            row("bench", "{}", "latency", "value"),
            row("bench", "{}", "latency", "value"),
        ]
    );
}

// POST /v0/projects/{project}/reports - a listed measure the daily creation ceiling refuses is
// skipped and warned of like any measure it refuses, whether the results hold the measure the
// ceiling admitted or not
//
// Kills: a filter that drops a listed measure the ceiling refused without warning of it.
#[cfg(feature = "plus")]
#[tokio::test]
async fn reports_post_warns_of_a_listed_measure_past_the_creation_ceiling() {
    let both = serde_json::json!({
        "bench": { "first-new": { "value": 1.0 }, "second-new": { "value": 2.0 } }
    });
    let first = serde_json::json!({ "bench": { "first-new": { "value": 1.0 } } });
    for (label, results, listed, kept) in [
        (
            "listedceiling",
            both,
            ["first-new", "second-new"],
            vec![row("bench", "{}", "first-new", "value")],
        ),
        (
            "unreported",
            first,
            ["never-reported", "first-new"],
            Vec::new(),
        ),
    ] {
        // One creation of each resource: the report's branch, testbed, benchmark, and first
        // listed measure.
        let server = TestServer::new_with_creation_limits(1, 1).await;
        let (token, project_slug) = ingest_project(&server, label).await;
        let report = keeping(&results, 0, &listed);
        let warnings = post_ingest(&server, &token, &project_slug, &report).await;
        assert_eq!(
            warnings,
            Some(vec![skipped(ReportWarningResource::Measure, 1)]),
            "{label}"
        );
        assert_eq!(ingested(&server, &project_slug), kept, "{label}");
    }
}

// POST /v0/projects/{project}/reports - a BMF v1 variant whose every measure the daily creation
// ceiling refuses measured nothing, so it writes no row
#[cfg(feature = "plus")]
#[tokio::test]
async fn reports_post_writes_no_row_for_a_variant_whose_every_measure_is_refused() {
    // Two creations of each resource: the first payload's two measures fill the measure budget.
    let server = TestServer::new_with_creation_limits(2, 2).await;
    let (token, project_slug) = ingest_project(&server, "emptyvariant").await;

    let first = serde_json::json!({
        "bench": [{ "measures": { "latency": { "value": 1.0 }, "throughput": { "value": 2.0 } } }]
    });
    let refused = serde_json::json!({
        "bench": [{ "parameters": { "size": 1 }, "measures": { "other": { "value": 3.0 } } }]
    });
    let report = ingest_report(&[first.to_string(), refused.to_string()], 1);
    let warnings = post_ingest(&server, &token, &project_slug, &report).await;

    assert_eq!(
        warnings,
        Some(vec![skipped(ReportWarningResource::Measure, 1)])
    );
    let project_id = get_project_id(&server, &project_slug);
    let report_benchmarks: i64 = schema::report_benchmark::table
        .inner_join(schema::benchmark::table)
        .filter(schema::benchmark::project_id.eq(project_id))
        .count()
        .get_result(&mut server.db_conn())
        .expect("Failed to count the report benchmarks");
    assert_eq!(report_benchmarks, 1);
}

// POST /v0/projects/{project}/reports - a threshold declared on a new measure that the daily
// creation ceiling refuses is skipped and warned of, in either form of `thresholds.models`, and the
// rest of the report is ingested
#[cfg(feature = "plus")]
#[tokio::test]
async fn reports_post_skips_a_threshold_on_a_measure_past_the_creation_ceiling() {
    // One creation of each resource per project, so of two new measures only the first created
    // fits, and the other is refused for its threshold and again for its results.
    let server = TestServer::new_with_creation_limits(1, 1).await;

    let model = serde_json::json!({ "test": "percentage", "upper_boundary": 0.1 });
    let measures =
        serde_json::json!({ "latency": { "value": 1.0 }, "throughput": { "value": 2.0 } });
    let map = (
        serde_json::json!({ "bench": measures }),
        0,
        serde_json::json!({ "latency": model, "throughput": model }),
    );
    let list = (
        serde_json::json!({ "bench": [{ "measures": measures }] }),
        1,
        serde_json::json!([
            { "measure": "latency", "metric": "value", "model": model },
            { "measure": "throughput", "metric": "value", "model": model },
        ]),
    );
    for (label, (results, bmf_version, models)) in [("map", map), ("list", list)] {
        let (token, project_slug) = ingest_project(&server, &format!("threshold{label}")).await;
        let mut report = ingest_report(&[results.to_string()], bmf_version);
        report["thresholds"] = serde_json::json!({ "models": models });
        let warnings = post_ingest(&server, &token, &project_slug, &report).await;

        assert_eq!(
            warnings,
            Some(vec![
                skipped(ReportWarningResource::Measure, 1),
                skipped(ReportWarningResource::Threshold, 1),
            ]),
            "{label}"
        );
        assert_eq!(ingested(&server, &project_slug).len(), 1, "{label}");
        let project_id = get_project_id(&server, &project_slug);
        let thresholds: i64 = schema::threshold::table
            .filter(schema::threshold::project_id.eq(project_id))
            .count()
            .get_result(&mut server.db_conn())
            .expect("Failed to count the thresholds");
        assert_eq!(thresholds, 1, "{label}");
    }
}

// A report names the project key that created it in the response, the list, and the report
// itself, and still names it once the key is revoked. A report a user created names no key.
#[tokio::test]
async fn reports_name_the_project_key_that_created_them() {
    let server = TestServer::new().await;
    let user = server.signup("Test User", "reportkey@example.com").await;
    let org = server.create_org(&user, "Report Key Org").await;
    let project = server
        .create_v0_project(&user, &org, "Report Key Project")
        .await;
    let project_slug: &str = project.slug.as_ref();
    let key = create_project_key(&server, &user, project_slug, "ci-key").await;
    let named_key = Some((key.uuid, "ci-key".to_owned()));

    let by_key = post_report(&server, key.key.as_ref(), project_slug).await;
    let by_user = post_report(&server, &user.token, project_slug).await;
    assert_eq!(creator(&by_key), (None, named_key.clone()));
    assert_eq!(creator(&by_user), (Some(user.uuid), None));

    let resp = server
        .client
        .get(server.api_url(&format!("/v0/projects/{project_slug}/reports")))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::OK);
    let reports: JsonReports = resp.json().await.expect("Failed to parse response");
    let mut listed: Vec<_> = reports
        .0
        .iter()
        .map(|report| (report.uuid, creator(report)))
        .collect();
    listed.sort_by_key(|(uuid, _)| *uuid);
    let mut expected = vec![
        (by_key.uuid, (None, named_key.clone())),
        (by_user.uuid, (Some(user.uuid), None)),
    ];
    expected.sort_by_key(|(uuid, _)| *uuid);
    assert_eq!(listed, expected);

    let resp = server
        .client
        .delete(server.api_url(&format!("/v0/projects/{project_slug}/keys/{}", key.uuid)))
        .headers(server.fresh_session(&user))
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);

    let resp = server
        .client
        .get(server.api_url(&format!(
            "/v0/projects/{project_slug}/reports/{}",
            by_key.uuid
        )))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::OK);
    let revoked: JsonReport = resp.json().await.expect("Failed to parse response");
    assert_eq!(creator(&revoked), (None, named_key));
}

async fn create_project_key(
    server: &TestServer,
    user: &TestUser,
    project_slug: &str,
    name: &str,
) -> JsonProjectKeyCreated {
    let resp = server
        .client
        .post(server.api_url(&format!("/v0/projects/{project_slug}/keys")))
        .headers(server.fresh_session(user))
        .json(&serde_json::json!({ "name": name }))
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::CREATED);
    resp.json().await.expect("Failed to parse response")
}

/// Who created a report: the user's UUID, and the project key's UUID and name.
fn creator(report: &JsonReport) -> (Option<UserUuid>, Option<(ProjectKeyUuid, String)>) {
    (
        report.user.as_ref().map(|user| user.uuid),
        report
            .project_key
            .as_ref()
            .map(|key| (key.uuid, key.name.as_ref().to_owned())),
    )
}

const BMF_V1: &str = r#"{"bench_one": [{"measures": {"latency": {"median": 100.0}}}]}"#;

/// A report of `results` declared at `bmf_version`, or at the project's when `None`.
fn parse_report(adapter: &str, results: &[&str], bmf_version: Option<u8>) -> serde_json::Value {
    let mut report = serde_json::json!({
        "branch": "main",
        "testbed": "localhost",
        "start_time": "2024-01-01T00:00:00Z",
        "end_time": "2024-01-01T00:01:00Z",
        "results": results,
        "settings": { "adapter": adapter },
    });
    if let Some(bmf_version) = bmf_version
        && let Some(object) = report.as_object_mut()
    {
        object.insert("bmf_version".to_owned(), bmf_version.into());
    }
    report
}

type Parse = (Option<BmfVersion>, Option<Adapter>, Option<ParseOutcome>);

fn parse_of(report: &JsonReport) -> (Option<BmfVersion>, Option<ParseOutcome>) {
    (report.bmf_version, report.parse_outcome)
}

/// The parse the newest report of the project recorded.
fn stored_parse(server: &TestServer, project_slug: &str) -> Parse {
    let project_id = get_project_id(server, project_slug);
    schema::report::table
        .filter(schema::report::project_id.eq(project_id))
        .order(schema::report::id.desc())
        .select((
            schema::report::bmf_version,
            schema::report::resolved_adapter,
            schema::report::parse_outcome,
        ))
        .first(&mut server.db_conn())
        .expect("Failed to read the report")
}

// POST /v0/projects/{project}/reports - a report records the BMF version it was read at, the leaf a
// version 1 report resolved to, and how its results parsed; its response and its read carry the
// version and the outcome
//
// Kills: a version taken from anything but the declared one, else the project's; a version 0
// report that records a leaf; a version 1 report through `magic`, `json`, or a harness node that
// records none or the node; an outcome that calls results with no metric parsed; and a response
// that leaves out the stored version or outcome.
#[tokio::test]
async fn reports_post_records_the_parse() {
    let server = TestServer::new().await;
    let (token, project_slug) = ingest_project(&server, "parse").await;
    let parsed_v0 = (Some(BmfVersion::V0), None, Some(ParseOutcome::Parsed));
    let parsed_v1 = (
        Some(BmfVersion::V1),
        Some(Adapter::JsonV1),
        Some(ParseOutcome::Parsed),
    );
    let empty_v0 = (Some(BmfVersion::V0), None, Some(ParseOutcome::Empty));
    let empty_v1 = (
        Some(BmfVersion::V1),
        Some(Adapter::JsonV1),
        Some(ParseOutcome::Empty),
    );
    for (adapter, results, bmf_version, expected) in [
        ("magic", vec![BMF_V0], None, parsed_v0),
        ("rust_bench", vec![RUST_BENCH], Some(0), parsed_v0),
        (
            "rust_bench",
            vec![RUST_BENCH],
            Some(1),
            (
                Some(BmfVersion::V1),
                Some(Adapter::RustBenchText),
                Some(ParseOutcome::Parsed),
            ),
        ),
        ("magic", vec![RUST_BENCH, BMF_V0], Some(0), parsed_v0),
        ("magic", vec![BMF_V1], Some(1), parsed_v1),
        ("json", vec![BMF_V1, BMF_V1], Some(1), parsed_v1),
        ("json_v1", vec![BMF_V1], Some(1), parsed_v1),
        ("magic", vec![], None, empty_v0),
        ("json", vec!["{}"], Some(0), empty_v0),
        ("json", vec![r#"{"bench_one": {}}"#], Some(0), empty_v0),
        ("magic", vec!["{}"], Some(1), empty_v1),
        (
            "json",
            vec![r#"{"bench_one": [{"measures": {}}]}"#],
            Some(1),
            empty_v1,
        ),
        (
            "json",
            vec![r#"{"bench_one": [{"measures": {"latency": {}}}]}"#],
            Some(1),
            empty_v1,
        ),
    ] {
        let case = format!("{adapter} {results:?} at {bmf_version:?}");
        let report = post_report_body(
            &server,
            &token,
            &project_slug,
            &parse_report(adapter, &results, bmf_version),
        )
        .await;
        let (version, _, outcome) = expected;
        assert_eq!(parse_of(&report), (version, outcome), "{case}");
        assert_eq!(stored_parse(&server, &project_slug), expected, "{case}");
        let read = get_report(&server, &token, &project_slug, report.uuid).await;
        assert_eq!(parse_of(&read), (version, outcome), "{case}");
    }
}

// POST /v0/projects/{project}/reports - a version 1 report that names a language adapter reads as
// `magic`: it records `magic` and the leaf that claimed its results
//
// Kills: a language adapter refused at version 1, or stored as itself rather than as `magic`.
#[tokio::test]
async fn reports_post_reads_a_language_adapter_as_magic_at_v1() {
    let server = TestServer::new().await;
    let (token, project_slug) = ingest_project(&server, "language").await;
    let project_id = get_project_id(&server, &project_slug);
    for adapter in [
        "rust", "cpp", "go", "java", "c_sharp", "js", "python", "ruby", "shell", "dart",
    ] {
        let report = post_report_body(
            &server,
            &token,
            &project_slug,
            &parse_report(adapter, &[BMF_V1], Some(1)),
        )
        .await;
        assert_eq!(report.adapter, Adapter::Magic, "{adapter}");
        let stored: (Adapter, Option<Adapter>, Option<ParseOutcome>) = schema::report::table
            .filter(schema::report::project_id.eq(project_id))
            .order(schema::report::id.desc())
            .select((
                schema::report::adapter,
                schema::report::resolved_adapter,
                schema::report::parse_outcome,
            ))
            .first(&mut server.db_conn())
            .expect("Failed to read the report");
        assert_eq!(
            stored,
            (
                Adapter::Magic,
                Some(Adapter::JsonV1),
                Some(ParseOutcome::Parsed)
            ),
            "{adapter}"
        );
    }
}

// POST /v0/projects/{project}/reports - results that fail to parse are refused as they always
// were, and the report they leave behind records the failure
//
// Kills: a failed parse that records nothing, records the outcome of the iterations that did
// parse, or records a leaf.
#[tokio::test]
async fn reports_post_records_a_failed_parse() {
    let server = TestServer::new().await;
    let (token, project_slug) = ingest_project(&server, "parsefail").await;
    let failed_v0 = (Some(BmfVersion::V0), None, Some(ParseOutcome::Failed));
    let failed_v1 = (Some(BmfVersion::V1), None, Some(ParseOutcome::Failed));
    for (adapter, results, bmf_version, expected) in [
        ("magic", vec!["not benchmark output"], Some(0), failed_v0),
        (
            "magic",
            vec![BMF_V0, "not benchmark output"],
            Some(0),
            failed_v0,
        ),
        (
            "magic",
            vec![BMF_V1, "not benchmark output"],
            Some(1),
            failed_v1,
        ),
        ("rust_bench", vec![BMF_V0], None, failed_v0),
        ("magic", vec![BMF_V0], Some(1), failed_v1),
    ] {
        let case = format!("{adapter} {results:?} at {bmf_version:?}");
        let (status, body) = try_post_ingest(
            &server,
            &token,
            &project_slug,
            &parse_report(adapter, &results, bmf_version),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{case}: {body}");
        assert_eq!(stored_parse(&server, &project_slug), expected, "{case}");
    }
}

async fn get_report(
    server: &TestServer,
    token: &str,
    project_slug: &str,
    report_uuid: ReportUuid,
) -> JsonReport {
    let resp = server
        .client
        .get(server.api_url(&format!(
            "/v0/projects/{project_slug}/reports/{report_uuid}"
        )))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(token),
        )
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::OK);
    resp.json().await.expect("Failed to parse the report")
}

// POST /v0/projects/{project}/reports - only the listed measures are stored, each matched by name
// or slug, at both versions: a dropped measure leaves no measure, metric, or series, a benchmark
// left with nothing leaves no benchmark or report benchmark, and a listed measure the results
// lack is created empty
//
// Kills: a filter that keeps an unlisted measure, matches only the spelling the results use or
// misses a built-in measure listed by its name, creates a dropped measure or the benchmark it
// emptied, writes their report benchmark or series, refuses a listed measure the results lack,
// or records a parse the filter emptied.
#[tokio::test]
async fn reports_post_keeps_only_the_listed_measures() {
    let server = TestServer::new().await;
    for bmf_version in [0, 1] {
        let (token, project_slug) = ingest_project(&server, &format!("keep{bmf_version}")).await;
        let (measures_before, _, _, _) = stored(&server, &project_slug);
        let report = keeping(
            &kept_and_dropped(bmf_version),
            bmf_version,
            &["Latency", "throughput", "My Kept", "Ge", "never-reported"],
        );
        let (status, body) = try_post_ingest(&server, &token, &project_slug, &report).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        let report: JsonReport = serde_json::from_str(&body).expect("Failed to parse the report");
        assert_eq!(report.warnings, None, "{bmf_version}");
        assert_eq!(
            report.parse_outcome,
            Some(ParseOutcome::Parsed),
            "{bmf_version}"
        );

        assert_eq!(
            ingested(&server, &project_slug),
            vec![
                row("bench_kept", "{}", "global-bus-events", "value"),
                row("bench_kept", "{}", "latency", "value"),
                row("bench_kept", "{}", "my-kept", "value"),
                row("bench_kept", "{}", "throughput", "value"),
            ],
            "{bmf_version}"
        );
        let mut measures = measures_before;
        measures.extend(
            [
                "global-bus-events",
                "latency",
                "my-kept",
                "never-reported",
                "throughput",
            ]
            .map(str::to_owned),
        );
        measures.sort();
        measures.dedup();
        let series = if cfg!(feature = "plus") { 4 } else { 0 };
        assert_eq!(
            stored(&server, &project_slug),
            (measures, vec!["bench_kept".to_owned()], 1, series),
            "{bmf_version}"
        );
    }
}

// POST /v0/projects/{project}/reports - a list of measures none of which the results hold drops
// every measure, and the report still parsed; an empty list keeps every measure
//
// Kills: a filter that keeps everything when nothing it lists is present, an empty list that
// drops everything, and a report the filter emptied recorded as empty or failed.
#[tokio::test]
async fn reports_post_keeps_nothing_unlisted_and_everything_for_an_empty_list() {
    let server = TestServer::new().await;
    for bmf_version in [0, 1] {
        let (token, project_slug) = ingest_project(&server, &format!("none{bmf_version}")).await;
        let report = keeping(
            &kept_and_dropped(bmf_version),
            bmf_version,
            &["never-reported"],
        );
        let report = post_report_body(&server, &token, &project_slug, &report).await;
        assert_eq!(
            report.parse_outcome,
            Some(ParseOutcome::Parsed),
            "{bmf_version}"
        );
        assert_eq!(
            ingested(&server, &project_slug),
            Vec::new(),
            "{bmf_version}"
        );
        let (_, benchmarks, report_benchmarks, _) = stored(&server, &project_slug);
        assert_eq!(
            (benchmarks, report_benchmarks),
            (Vec::new(), 0),
            "{bmf_version}"
        );

        let (token, project_slug) = ingest_project(&server, &format!("all{bmf_version}")).await;
        let report = keeping(&kept_and_dropped(bmf_version), bmf_version, &[]);
        post_report_body(&server, &token, &project_slug, &report).await;
        assert_eq!(ingested(&server, &project_slug).len(), 6, "{bmf_version}");
    }
}

// POST /v0/projects/{project}/reports - a list of 65 measures keeps its first 64, so a measure
// listed 65th is dropped, and the report warns of the one entry it cut, at both versions
//
// Kills: a list that is refused or not cut, a cut that keeps the last 64 or keeps 65, and a cut
// that warns of nothing or under any other resource or action.
#[tokio::test]
async fn reports_post_cuts_a_measure_listed_65th() {
    let server = TestServer::new().await;
    for bmf_version in [0, 1] {
        let (token, project_slug) = ingest_project(&server, &format!("cut{bmf_version}")).await;
        let listed = listed_with_latency_last(65);
        let listed = listed.iter().map(String::as_str).collect::<Vec<_>>();
        let report = keeping(&kept_and_dropped(bmf_version), bmf_version, &listed);
        let report = post_report_body(&server, &token, &project_slug, &report).await;
        assert_eq!(
            report.warnings,
            Some(vec![JsonReportWarning {
                resource: ReportWarningResource::Measure,
                action: ReportWarningAction::Ignore,
                count: 1,
            }]),
            "{bmf_version}"
        );
        assert_eq!(
            ingested(&server, &project_slug),
            vec![row("bench_kept", "{}", "throughput", "value")],
            "{bmf_version}"
        );
    }
}

// POST /v0/projects/{project}/reports - a list of exactly 64 measures keeps all of them, with no
// warning
//
// Kills: a cut that keeps 63, and a warning when nothing is cut.
#[tokio::test]
async fn reports_post_keeps_all_64_listed_measures() {
    let server = TestServer::new().await;
    let (token, project_slug) = ingest_project(&server, "keep64").await;
    let listed = listed_with_latency_last(64);
    let listed = listed.iter().map(String::as_str).collect::<Vec<_>>();
    let report = keeping(&kept_and_dropped(1), 1, &listed);
    let report = post_report_body(&server, &token, &project_slug, &report).await;
    assert_eq!(report.warnings, None);
    assert_eq!(
        ingested(&server, &project_slug),
        vec![
            row("bench_kept", "{}", "latency", "value"),
            row("bench_kept", "{}", "throughput", "value"),
        ]
    );
}

// POST /v0/projects/{project}/reports - the average setting is ignored with a warning at BMF
// version 1, and works as it always has at version 0
//
// Kills: an average at version 1 that warns of nothing, warns more than once, or warns under any
// other resource or action, and an average at version 0 that warns.
#[tokio::test]
async fn reports_post_ignores_the_average_at_version_1() {
    let server = TestServer::new().await;
    let (token, project_slug) = ingest_project(&server, "average").await;
    for (bmf_version, results, warnings) in [
        (0, BMF_V0, None),
        (
            1,
            BMF_V1,
            Some(vec![JsonReportWarning {
                resource: ReportWarningResource::Average,
                action: ReportWarningAction::Ignore,
                count: 1,
            }]),
        ),
    ] {
        let report = settled_report(
            results,
            bmf_version,
            &serde_json::json!({ "adapter": "json", "average": "median" }),
        );
        let report = post_report_body(&server, &token, &project_slug, &report).await;
        assert_eq!(report.warnings, warnings, "{bmf_version}");
        let read = get_report(&server, &token, &project_slug, report.uuid).await;
        assert_eq!(read.warnings, warnings, "{bmf_version}");
    }
}

// POST /v0/projects/{project}/reports - the results keep a listed measure by its UUID, its slug,
// or its name, however the list spells it, and a name that is the slug of another measure is that
// measure
//
// Kills: a filter that misses a listed measure by one of its names, or that keeps another measure
// whose slug is the name of a listed one.
#[tokio::test]
async fn reports_post_keeps_a_listed_measure_by_each_of_its_names() {
    let server = TestServer::new().await;
    let (token, project_slug) = ingest_project(&server, "eachname").await;
    let create = async |name: &str, slug: &str| {
        let resp = server
            .client
            .post(server.api_url(&format!("/v0/projects/{project_slug}/measures")))
            .header(
                bencher_json::AUTHORIZATION,
                bencher_json::bearer_header(&token),
            )
            .json(&serde_json::json!({ "name": name, "slug": slug, "units": "units" }))
            .send()
            .await
            .expect("Request failed");
        assert_eq!(resp.status(), StatusCode::CREATED, "{name}");
        let measure: bencher_json::JsonMeasure =
            resp.json().await.expect("Failed to parse the measure");
        measure.uuid.to_string()
    };
    let alpha = create("Alpha One", "alpha").await;
    create("beta", "beta-slug").await;
    create("gamma", "gamma-slug").await;
    create("Not Listed", "gamma").await;
    let result = |measure: &str| serde_json::json!([{ "measures": { measure: { "value": 1.0 } } }]);
    let results = serde_json::json!({
        "1-uuid": result(&alpha),
        "2-slug": result("alpha"),
        "3-name": result("Alpha One"),
        "4-plain-name": result("beta"),
        "5-slug": result("gamma-slug"),
        "6-slug-of-another": result("gamma"),
    });

    let report = keeping(&results, 1, &[&alpha, "beta", "gamma-slug"]);
    post_report_body(&server, &token, &project_slug, &report).await;

    assert_eq!(
        ingested(&server, &project_slug),
        vec![
            row("1-uuid", "{}", "alpha", "value"),
            row("2-slug", "{}", "alpha", "value"),
            row("3-name", "{}", "alpha", "value"),
            row("4-plain-name", "{}", "beta-slug", "value"),
            row("5-slug", "{}", "gamma-slug", "value"),
        ]
    );
}

// POST /v0/projects/{project}/reports - a measure whose name makes no slug is kept when it is
// listed by that name, and another such measure is not
//
// Kills: a filter that cannot match a measure whose name makes no slug, or that matches every
// such measure as one.
#[tokio::test]
async fn reports_post_keeps_a_listed_measure_whose_name_makes_no_slug() {
    let server = TestServer::new().await;
    let (token, project_slug) = ingest_project(&server, "unslugged").await;
    let results = serde_json::json!({
        "bench": [{ "measures": {
            "~~~": { "value": 1.0 },
            "!!!": { "value": 2.0 },
            "latency": { "value": 3.0 },
        } }],
    });
    let report = keeping(&results, 1, &["~~~"]);
    post_report_body(&server, &token, &project_slug, &report).await;
    assert_eq!(
        ingested(&server, &project_slug),
        vec![row("bench", "{}", Slug::for_name("~~~").as_ref(), "value")]
    );
}

// POST /v0/projects/{project}/reports - a measure whose name is too long for a plain slug is kept
// when it is listed by its name, on the report that creates it and on the next
//
// Kills: a listed name that resolves to anything but the measure its results create.
#[tokio::test]
async fn reports_post_keeps_a_listed_measure_whose_name_is_too_long_for_a_plain_slug() {
    let server = TestServer::new().await;
    let (token, project_slug) = ingest_project(&server, "hashed").await;
    let name = "吞吐量".repeat(7);
    let mut measures = serde_json::Map::new();
    measures.insert(name.clone(), serde_json::json!({ "value": 1.0 }));
    measures.insert("latency".to_owned(), serde_json::json!({ "value": 2.0 }));
    let results = serde_json::json!({ "bench": [{ "measures": measures }] });
    let report = keeping(&results, 1, &[&name]);
    let kept = row("bench", "{}", Slug::for_name(&name).as_ref(), "value");

    post_report_body(&server, &token, &project_slug, &report).await;
    assert_eq!(ingested(&server, &project_slug), vec![kept.clone()]);

    post_report_body(&server, &token, &project_slug, &report).await;
    assert_eq!(ingested(&server, &project_slug), vec![kept.clone(), kept]);
}

// POST /v0/projects/{project}/reports - of 2 new measures whose names make one plain slug, only
// the listed one is kept, and the other is never created
//
// Kills: a filter that matches measures by the slug their names make rather than by the measure
// a listed name resolves to, and a dropped measure that is created anyway.
#[tokio::test]
async fn reports_post_keeps_only_the_listed_of_two_names_with_one_plain_slug() {
    let server = TestServer::new().await;
    let results = serde_json::json!({
        "bench": [{ "measures": {
            "Bench-One": { "value": 1.0 },
            "Bench_One": { "value": 2.0 },
        } }],
    });
    for (label, listed, dropped) in [
        ("underscore", "Bench_One", "Bench-One"),
        ("dash", "Bench-One", "Bench_One"),
    ] {
        let (token, project_slug) = ingest_project(&server, label).await;
        let report = keeping(&results, 1, &[listed]);
        post_report_body(&server, &token, &project_slug, &report).await;
        assert_eq!(
            metric_measure_names(&server, &project_slug),
            vec![listed.to_owned()],
            "{listed}"
        );
        assert!(
            !measure_names(&server, &project_slug).contains(&dropped.to_owned()),
            "{listed}"
        );
    }
}

// POST /v0/projects/{project}/reports - a listed UUID the project does not hold is skipped, and
// the report keeps what else it lists
//
// Kills: a listed UUID the project does not hold that fails the report or keeps nothing.
#[tokio::test]
async fn reports_post_skips_a_listed_measure_uuid_the_project_does_not_hold() {
    let server = TestServer::new().await;
    let (token, project_slug) = ingest_project(&server, "uuid").await;
    let results = serde_json::json!({
        "bench": [{ "measures": { "latency": { "value": 1.0 }, "throughput": { "value": 2.0 } } }],
    });
    let missing = MeasureUuid::new().to_string();
    let report = keeping(&results, 1, &[&missing, "latency"]);
    post_report_body(&server, &token, &project_slug, &report).await;
    assert_eq!(
        ingested(&server, &project_slug),
        vec![row("bench", "{}", "latency", "value")]
    );
}

// POST /v0/projects/{project}/reports - a measure the project already holds is dropped when the
// filter does not list it
//
// Kills: a filter that keeps every result measure the project holds.
#[tokio::test]
async fn reports_post_drops_a_held_measure_it_does_not_list() {
    let server = TestServer::new().await;
    let (token, project_slug) = ingest_project(&server, "heldunlisted").await;
    let results = serde_json::json!({
        "bench": { "latency": { "value": 1.0 }, "throughput": { "value": 2.0 } }
    });
    let unfiltered = settled_report(
        &results.to_string(),
        0,
        &serde_json::json!({ "adapter": "json" }),
    );
    post_report_body(&server, &token, &project_slug, &unfiltered).await;
    post_report_body(
        &server,
        &token,
        &project_slug,
        &keeping(&results, 0, &["latency"]),
    )
    .await;
    assert_eq!(
        ingested(&server, &project_slug),
        vec![
            row("bench", "{}", "latency", "value"),
            row("bench", "{}", "latency", "value"),
            row("bench", "{}", "throughput", "value"),
        ]
    );
}

// POST /v0/projects/{project}/reports - a listed measure the project does not hold yet is created
// in the unit its own result gives, or as the built-in it names
//
// Kills: a listed measure created in the generic unit or in another result's unit, and a listed
// built-in slug created as anything but the built-in.
#[tokio::test]
async fn reports_post_creates_a_listed_measure_in_its_unit() {
    let server = TestServer::new().await;
    let (token, project_slug) = ingest_project(&server, "listedunits").await;
    let widgets = "alpha                   time:   [1.0 widgets 2.0 widgets 3.0 widgets]\n";
    let gadgets = "beta                    time:   [1.0 gadgets 2.0 gadgets 3.0 gadgets]\n";
    let mut report = parse_report("rust_criterion", &[widgets, gadgets], Some(1));
    report["settings"]["measures"] = serde_json::json!(["gadgets"]);
    post_report_body(&server, &token, &project_slug, &report).await;
    let report = settled_report(
        GO_BENCHMEM,
        1,
        &serde_json::json!({ "adapter": "go_bench", "measures": ["allocations"] }),
    );
    post_report_body(&server, &token, &project_slug, &report).await;

    let measures: std::collections::BTreeSet<String> = ingested(&server, &project_slug)
        .into_iter()
        .map(|(_, _, measure, _)| measure)
        .collect();
    assert_eq!(
        measures,
        ["allocations", "gadgets"].map(str::to_owned).into()
    );
    let project_id = get_project_id(&server, &project_slug);
    let units = schema::measure::table
        .filter(schema::measure::project_id.eq(project_id))
        .filter(schema::measure::slug.eq_any(["allocations", "gadgets", "widgets"]))
        .order(schema::measure::slug)
        .select((schema::measure::slug, schema::measure::units))
        .load::<(String, String)>(&mut server.db_conn())
        .expect("Failed to load the measures");
    assert_eq!(
        units,
        [("allocations", "allocations"), ("gadgets", "gadgets")]
            .map(|(slug, units)| (slug.to_owned(), units.to_owned()))
    );
}

/// The names of the measures a project's metrics are on, sorted.
fn metric_measure_names(server: &TestServer, project_slug: &str) -> Vec<String> {
    let project_id = get_project_id(server, project_slug);
    let mut names = schema::metric::table
        .inner_join(schema::measure::table)
        .filter(schema::measure::project_id.eq(project_id))
        .select(schema::measure::name)
        .load::<String>(&mut server.db_conn())
        .expect("Failed to load the measures");
    names.sort();
    names
}

/// The names of a project's measures.
fn measure_names(server: &TestServer, project_slug: &str) -> Vec<String> {
    let project_id = get_project_id(server, project_slug);
    schema::measure::table
        .filter(schema::measure::project_id.eq(project_id))
        .select(schema::measure::name)
        .load::<String>(&mut server.db_conn())
        .expect("Failed to load the measures")
}

// POST /v0/projects/{project}/reports - a measure the project holds is kept when it is listed by
// its name, though the results name it by a slug that the name does not make
//
// Kills: a filter that resolves a listed name to the measure it would create instead of the
// measure the project holds.
#[tokio::test]
async fn reports_post_keeps_an_existing_measure_listed_by_a_name_whose_slug_differs() {
    let server = TestServer::new().await;
    let (token, project_slug) = ingest_project(&server, "existing").await;
    let resp = server
        .client
        .post(server.api_url(&format!("/v0/projects/{project_slug}/measures")))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&token),
        )
        .json(&serde_json::json!({ "name": "Wall Clock", "slug": "wall", "units": "seconds" }))
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::CREATED);
    let results = serde_json::json!({
        "bench": [{ "measures": { "wall": { "value": 1.0 }, "latency": { "value": 2.0 } } }],
    });
    let report = keeping(&results, 1, &["Wall Clock"]);
    post_report_body(&server, &token, &project_slug, &report).await;
    assert_eq!(
        ingested(&server, &project_slug),
        vec![row("bench", "{}", "wall", "value")]
    );
}

// POST /v0/projects/{project}/reports - a measure a version 1 leaf names at run time is created in
// the unit its harness gives, and a measure the project already holds keeps its own unit
//
// Kills: a measure named at run time created with the generic unit, and a leaf's unit applied to
// a measure the project already holds in a unit of its own.
#[tokio::test]
async fn reports_post_creates_a_measure_named_at_run_time_in_its_unit() {
    let server = TestServer::new().await;
    let (token, project_slug) = ingest_project(&server, "units").await;
    let resp = server
        .client
        .post(server.api_url(&format!("/v0/projects/{project_slug}/measures")))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&token),
        )
        .json(&serde_json::json!({ "name": "events", "slug": "events", "units": "branches" }))
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::CREATED);
    for results in [CRITERION_CYCLES_PER_BYTE, CRITERION_PERF_EVENTS] {
        post_report_body(
            &server,
            &token,
            &project_slug,
            &parse_report("rust_criterion", &[results], Some(1)),
        )
        .await;
    }
    assert_eq!(
        measure_units(&server, &project_slug),
        [("cpb", "cpb"), ("cycles", "cycles"), ("events", "branches")]
            .map(|(slug, units)| (slug.to_owned(), units.to_owned()))
    );
}

// POST /v0/projects/{project}/reports - a measure a threshold created in the generic unit takes the
// unit a version 1 leaf gives it once the results parse
//
// Kills: a leaf's unit that never replaces the generic unit of a measure the project holds.
#[tokio::test]
async fn reports_post_replaces_the_generic_unit_of_a_measure_a_threshold_created() {
    let server = TestServer::new().await;
    let (token, project_slug) = ingest_project(&server, "placeholder").await;
    let mut report = parse_report("rust_criterion", &[CRITERION_CYCLES_PER_BYTE], Some(1));
    report["thresholds"] = serde_json::json!({
        "models": [{
            "measure": "cpb",
            "metric": "typical",
            "model": { "test": "percentage", "upper_boundary": 0.25 },
        }]
    });
    post_report_body(&server, &token, &project_slug, &report).await;
    assert_eq!(
        measure_units(&server, &project_slug),
        [("cpb", "cpb"), ("cycles", "cycles")]
            .map(|(slug, units)| (slug.to_owned(), units.to_owned()))
    );
}

// POST /v0/projects/{project}/reports - the units that replace the generic unit of a measure bring
// their default scale, and a report whose unit is the generic one leaves the measure's steps
//
// Kills: steps of the generic unit left on units they do not convert, a default not given to the
// new units, and steps reset by every report in the generic unit.
#[tokio::test]
async fn reports_post_replaces_the_scale_only_with_the_generic_unit() {
    let server = TestServer::new().await;
    let (token, project_slug) = ingest_project(&server, "placeholderscale").await;
    let project_id = get_project_id(&server, &project_slug);
    let dozens = r#"[{"factor":12.0,"units":"dozens"}]"#;
    for name in ["Measure (units)", "bytes (B)"] {
        let resp = server
            .client
            .post(server.api_url(&format!("/v0/projects/{project_slug}/measures")))
            .header(
                bencher_json::AUTHORIZATION,
                bencher_json::bearer_header(&token),
            )
            .json(&serde_json::json!({
                "name": name,
                "units": "Measure (units)",
                "scale": serde_json::from_str::<serde_json::Value>(dozens).expect("Steps"),
            }))
            .send()
            .await
            .expect("Request failed");
        assert_eq!(resp.status(), StatusCode::CREATED);
    }
    for unit in ["Measure (units)", "bytes (B)"] {
        let statistic = serde_json::json!({
            "estimate": 2.0,
            "lower_bound": 1.0,
            "upper_bound": 3.0,
            "unit": unit,
        });
        let results = serde_json::json!({
            "reason": "benchmark-complete",
            "id": "bench",
            "throughput": [],
            "typical": statistic,
            "mean": statistic,
            "median": statistic,
            "median_abs_dev": statistic,
        });
        let report = parse_report("rust_criterion", &[&results.to_string()], Some(1));
        post_report_body(&server, &token, &project_slug, &report).await;
    }
    let measures = schema::measure::table
        .filter(schema::measure::project_id.eq(project_id))
        .filter(schema::measure::name.eq_any(["Measure (units)", "bytes (B)"]))
        .order(schema::measure::name)
        .select((schema::measure::units, schema::measure::scale))
        .load::<(String, String)>(&mut server.db_conn())
        .expect("Failed to load the measures");
    let bytes = bencher_json::Scale::for_units(&"bytes (B)".parse().expect("Units"));
    assert_eq!(
        measures,
        [
            ("Measure (units)".to_owned(), dozens.to_owned()),
            ("bytes (B)".to_owned(), bytes.to_string()),
        ]
    );
}

// POST /v0/projects/{project}/reports - a leaf that names a built-in measure in a unit of its own
// creates the built-in in the built-in's unit
//
// Kills: a leaf's unit applied to a built-in measure.
#[tokio::test]
async fn reports_post_creates_a_built_in_measure_in_its_own_unit() {
    let server = TestServer::new().await;
    let (token, project_slug) = ingest_project(&server, "builtin").await;
    let results = "fib 15                  time:   [1.0 file-size 2.0 file-size 3.0 file-size]\n";
    post_report_body(
        &server,
        &token,
        &project_slug,
        &parse_report("rust_criterion", &[results], Some(1)),
    )
    .await;
    let units = measure_units(&server, &project_slug);
    assert!(
        units.contains(&("file-size".to_owned(), "bytes (B)".to_owned())),
        "{units:?}"
    );
}

/// The slug and units of each measure a project holds that a version 1 Rust leaf names at run
/// time or a criterion plugin reports, sorted by slug.
fn measure_units(server: &TestServer, project_slug: &str) -> Vec<(String, String)> {
    let project_id = get_project_id(server, project_slug);
    schema::measure::table
        .filter(schema::measure::project_id.eq(project_id))
        .filter(schema::measure::slug.eq_any(["cpb", "cycles", "events", "file-size"]))
        .order(schema::measure::slug)
        .select((schema::measure::slug, schema::measure::units))
        .load::<(String, String)>(&mut server.db_conn())
        .expect("Failed to load the measures")
}

// POST /v0/projects/{project}/reports - the C++ and Go leaves create CPU time, allocations, and
// allocated bytes in their own units
//
// Kills: a new built-in measure missing from the server's built-ins, which creates it in the
// generic unit, and allocated bytes created without the unit the Go leaf gives it.
#[tokio::test]
async fn reports_post_creates_the_cpp_and_go_measures_in_their_units() {
    let server = TestServer::new().await;
    let (token, project_slug) = ingest_project(&server, "cppgo").await;
    for (adapter, results) in [("cpp_google", GOOGLE_MEMORY), ("go_bench", GO_BENCHMEM)] {
        post_report_body(
            &server,
            &token,
            &project_slug,
            &parse_report(adapter, &[results], Some(1)),
        )
        .await;
    }
    let project_id = get_project_id(&server, &project_slug);
    let measures = schema::measure::table
        .filter(schema::measure::project_id.eq(project_id))
        .filter(schema::measure::slug.eq_any(["allocated", "allocations", "cpu-time"]))
        .order(schema::measure::slug)
        .select((
            schema::measure::slug,
            schema::measure::name,
            schema::measure::units,
        ))
        .load::<(String, String, String)>(&mut server.db_conn())
        .expect("Failed to load the measures");
    assert_eq!(
        measures,
        [
            ("allocated", "Allocated", "bytes (B)"),
            ("allocations", "Allocations", "allocations"),
            ("cpu-time", "CPU Time", "nanoseconds (ns)"),
        ]
        .map(|(slug, name, units)| (slug.to_owned(), name.to_owned(), units.to_owned()))
    );
}

// POST /v0/projects/{project}/reports - the JMH and BenchmarkDotNet leaves create their new
// built-in measures and the measures they name at run time in their own units
//
// Kills: a new built-in measure missing from the server's built-ins, which creates it in the
// generic unit, and a measure a leaf names at run time created without the unit its harness gives.
#[tokio::test]
async fn reports_post_creates_the_jmh_and_dot_net_measures_in_their_units() {
    let server = TestServer::new().await;
    let (token, project_slug) = ingest_project(&server, "jvmdotnet").await;
    for (adapter, results) in [
        ("java_jmh", JMH_MODES),
        ("java_jmh", JMH_GC),
        ("c_sharp_dot_net", DOT_NET_DIAGNOSERS),
    ] {
        post_report_body(
            &server,
            &token,
            &project_slug,
            &parse_report(adapter, &[results], Some(1)),
        )
        .await;
    }
    let project_id = get_project_id(&server, &project_slug);
    let measures = schema::measure::table
        .filter(schema::measure::project_id.eq(project_id))
        .filter(schema::measure::slug.eq_any([
            "allocated",
            "exceptionfrequency",
            "gc-alloc-rate",
            "gen0-collects-per-1000-ops",
            "sample-time",
            "single-shot-time",
        ]))
        .order(schema::measure::slug)
        .select((
            schema::measure::slug,
            schema::measure::name,
            schema::measure::units,
        ))
        .load::<(String, String, String)>(&mut server.db_conn())
        .expect("Failed to load the measures");
    assert_eq!(
        measures,
        [
            ("allocated", "Allocated", "bytes (B)"),
            ("exceptionfrequency", "ExceptionFrequency", "Count"),
            ("gc-alloc-rate", "gc.alloc.rate", "MB/sec"),
            (
                "gen0-collects-per-1000-ops",
                "Gen0 Collects per 1000 Operations",
                "collects / 1000 operations"
            ),
            ("sample-time", "Sample Time", "nanoseconds (ns)"),
            ("single-shot-time", "Single Shot Time", "nanoseconds (ns)"),
        ]
        .map(|(slug, name, units)| (slug.to_owned(), name.to_owned(), units.to_owned()))
    );
}

// POST /v0/projects/{project}/reports - a JMH payload whose only variant has a parameter past the
// limit is a report that warns of the skipped variant
//
// Kills: a leaf that returns no results when it skipped every variant, which refuses the report.
#[tokio::test]
async fn reports_post_warns_of_a_jmh_variant_past_the_parameter_limit() {
    let server = TestServer::new().await;
    let (token, project_slug) = ingest_project(&server, "jmhlongparam").await;
    let report = post_report_body(
        &server,
        &token,
        &project_slug,
        &parse_report("java_jmh", &[JMH_LONG_PARAM_ONLY], Some(1)),
    )
    .await;
    assert_eq!(
        report.warnings,
        Some(vec![skipped(ReportWarningResource::Variant, 1)])
    );
}

// POST /v0/projects/{project}/reports - the Dart leaf creates cycles and page faults in their own
// units
//
// Kills: the page faults built-in missing from the server's built-ins, which creates it in the
// generic unit.
#[tokio::test]
async fn reports_post_creates_the_dart_measures_in_their_units() {
    let server = TestServer::new().await;
    let (token, project_slug) = ingest_project(&server, "dart").await;
    post_report_body(
        &server,
        &token,
        &project_slug,
        &parse_report("dart_benchmark_harness", &[DART_EMITTERS], Some(1)),
    )
    .await;
    let project_id = get_project_id(&server, &project_slug);
    let measures = schema::measure::table
        .filter(schema::measure::project_id.eq(project_id))
        .filter(schema::measure::slug.eq_any(["cycles", "page-faults"]))
        .order(schema::measure::slug)
        .select((
            schema::measure::slug,
            schema::measure::name,
            schema::measure::units,
        ))
        .load::<(String, String, String)>(&mut server.db_conn())
        .expect("Failed to load the measures");
    assert_eq!(
        measures,
        [
            ("cycles", "Cycles", "cycles"),
            ("page-faults", "Page Faults", "faults"),
        ]
        .map(|(slug, name, units)| (slug.to_owned(), name.to_owned(), units.to_owned()))
    );
}

// POST /v0/projects/{project}/reports - the Swift package-benchmark leaves create their new
// built-in measures in their units, and a custom metric's measure in the harness's count unit
//
// The harness measures running threads and context switches only on macOS, so a Linux capture's
// peak threads and retains are renamed to stand in for them.
//
// Kills: a new built-in measure missing from the server's built-ins, which creates it in the
// generic unit, and a custom metric's measure created without its unit.
#[tokio::test]
async fn reports_post_creates_the_swift_measures_in_their_units() {
    let server = TestServer::new().await;
    let (token, project_slug) = ingest_project(&server, "swift").await;
    let macos = SWIFT_INFLUX
        .replace(",Threads(peak),", ",Threads(running),")
        .replace(",Retains,", ",Contextswitches,");
    post_report_body(
        &server,
        &token,
        &project_slug,
        &parse_report(
            "swift_benchmark",
            &[SWIFT_INFLUX, SWIFT_INFLUX_JEMALLOC, &macos],
            Some(1),
        ),
    )
    .await;
    let project_id = get_project_id(&server, &project_slug);
    let expected = [
        (
            "allocated-resident-memory",
            "Allocated Resident Memory",
            "bytes (B)",
        ),
        ("cachehits", "CacheHits", "#"),
        ("large-allocations", "Large Allocations", "allocations"),
        (
            "leaked-resident-memory",
            "Leaked Resident Memory",
            "bytes (B)",
        ),
        ("logical-io", "Logical I/O", "bytes (B)"),
        ("object-allocations", "Object Allocations", "objects"),
        ("peak-memory-delta", "Peak Memory Delta", "bytes (B)"),
        ("peak-threads", "Peak Threads", "threads"),
        ("peak-virtual-memory", "Peak Virtual Memory", "bytes (B)"),
        ("physical-io", "Physical I/O", "bytes (B)"),
        ("releases", "Releases", "releases"),
        ("retains", "Retains", "retains"),
        ("running-threads", "Running Threads", "threads"),
        ("small-allocations", "Small Allocations", "allocations"),
        ("unfreed-allocations", "Unfreed Allocations", "allocations"),
        ("unfreed-bytes", "Unfreed Bytes", "bytes (B)"),
        (
            "unreleased-references",
            "Unreleased References",
            "references",
        ),
    ];
    let measures = schema::measure::table
        .filter(schema::measure::project_id.eq(project_id))
        .filter(schema::measure::slug.eq_any(expected.map(|(slug, _, _)| slug)))
        .order(schema::measure::slug)
        .select((
            schema::measure::slug,
            schema::measure::name,
            schema::measure::units,
        ))
        .load::<(String, String, String)>(&mut server.db_conn())
        .expect("Failed to load the measures");
    assert_eq!(
        measures,
        expected.map(|(slug, name, units)| (slug.to_owned(), name.to_owned(), units.to_owned()))
    );
}

// POST /v0/projects/{project}/reports - the Divan leaf creates its new built-in measures in their
// units
//
// Kills: a new built-in measure missing from the server's built-ins, which creates it in the
// generic unit.
#[tokio::test]
async fn reports_post_creates_the_divan_measures_in_their_units() {
    let server = TestServer::new().await;
    let (token, project_slug) = ingest_project(&server, "divan").await;
    post_report_body(
        &server,
        &token,
        &project_slug,
        &parse_report(
            "rust_divan",
            &[DIVAN_ALLOC, DIVAN_MORE, DIVAN_BINARY_SHAPES],
            Some(1),
        ),
    )
    .await;
    let project_id = get_project_id(&server, &project_slug);
    let measures = schema::measure::table
        .filter(schema::measure::project_id.eq(project_id))
        .filter(schema::measure::slug.eq_any([
            "chars-throughput",
            "cycles-throughput",
            "deallocated",
            "deallocations",
            "grown",
            "grows",
            "max-allocated",
            "max-allocations",
            "shrinks",
            "shrunk",
        ]))
        .order(schema::measure::slug)
        .select((
            schema::measure::slug,
            schema::measure::name,
            schema::measure::units,
        ))
        .load::<(String, String, String)>(&mut server.db_conn())
        .expect("Failed to load the measures");
    assert_eq!(
        measures,
        [
            (
                "chars-throughput",
                "Chars Throughput",
                "characters / second (char/s)"
            ),
            (
                "cycles-throughput",
                "Cycles Throughput",
                "cycles / second (Hz)"
            ),
            ("deallocated", "Deallocated", "bytes (B)"),
            ("deallocations", "Deallocations", "deallocations"),
            ("grown", "Grown", "bytes (B)"),
            ("grows", "Grows", "grows"),
            ("max-allocated", "Max Allocated", "bytes (B)"),
            ("max-allocations", "Max Allocations", "allocations"),
            ("shrinks", "Shrinks", "shrinks"),
            ("shrunk", "Shrunk", "bytes (B)"),
        ]
        .map(|(slug, name, units)| (slug.to_owned(), name.to_owned(), units.to_owned()))
    );
}

// POST /v0/projects/{project}/reports - the hyperfine and asv leaves create their new built-in
// measures in their units
//
// Kills: a new built-in measure missing from the server's built-ins, which creates it in the
// generic unit.
#[tokio::test]
async fn reports_post_creates_the_hyperfine_and_asv_measures_in_their_units() {
    let server = TestServer::new().await;
    let (token, project_slug) = ingest_project(&server, "hyperfineasv").await;
    for (adapter, results) in [
        ("shell_hyperfine", HYPERFINE_COUNTERS),
        ("python_asv", ASV_PARAMS),
    ] {
        post_report_body(
            &server,
            &token,
            &project_slug,
            &parse_report(adapter, &[results], Some(1)),
        )
        .await;
    }
    let project_id = get_project_id(&server, &project_slug);
    let measures = schema::measure::table
        .filter(schema::measure::project_id.eq(project_id))
        .filter(schema::measure::slug.eq_any([
            "branch-misses",
            "cache-misses",
            "cache-references",
            "memory",
            "peak-memory",
            "system-time",
            "user-time",
        ]))
        .order(schema::measure::slug)
        .select((
            schema::measure::slug,
            schema::measure::name,
            schema::measure::units,
        ))
        .load::<(String, String, String)>(&mut server.db_conn())
        .expect("Failed to load the measures");
    assert_eq!(
        measures,
        [
            ("branch-misses", "Branch Misses", "misses"),
            ("cache-misses", "Cache Misses", "misses"),
            ("cache-references", "Cache References", "references"),
            ("memory", "Memory", "bytes (B)"),
            ("peak-memory", "Peak Memory", "bytes (B)"),
            ("system-time", "System Time", "nanoseconds (ns)"),
            ("user-time", "User Time", "nanoseconds (ns)"),
        ]
        .map(|(slug, name, units)| (slug.to_owned(), name.to_owned(), units.to_owned()))
    );
}

// POST /v0/projects/{project}/reports - the mitata leaf creates its new built-in measures in their
// units
//
// Kills: `heap`, `gc-time`, or a counter's measure missing from the server's built-ins, which
// creates it in the generic unit.
#[tokio::test]
async fn reports_post_creates_the_mitata_measures_in_their_units() {
    let server = TestServer::new().await;
    let (token, project_slug) = ingest_project(&server, "mitata").await;
    let mut counters: serde_json::Value =
        serde_json::from_str(MITATA_COUNTERS).expect("Failed to parse the counters");
    let event = serde_json::json!({ "min": 1.0, "max": 9.0, "avg": 5.0 });
    counters["benchmarks"][0]["runs"][0]["stats"]["counters"] = serde_json::json!({
        "l1": { "miss_loads": event, "miss_stores": event },
        "cycles": { "min": 1.0, "max": 9.0, "avg": 5.0, "stalls": event },
        "branches": { "min": 1.0, "max": 9.0, "avg": 5.0, "mispredicted": event },
        "instructions": { "min": 1.0, "max": 9.0, "avg": 5.0, "loads_and_stores": event },
    });
    let counters = counters.to_string();
    post_report_body(
        &server,
        &token,
        &project_slug,
        &parse_report("js_mitata", &[MITATA_GC, &counters], Some(1)),
    )
    .await;
    let project_id = get_project_id(&server, &project_slug);
    let measures = schema::measure::table
        .filter(schema::measure::project_id.eq(project_id))
        .filter(schema::measure::slug.eq_any([
            "branches",
            "gc-time",
            "heap",
            "l1-load-misses",
            "l1-store-misses",
            "loads-and-stores",
            "stall-cycles",
        ]))
        .order(schema::measure::slug)
        .select((
            schema::measure::slug,
            schema::measure::name,
            schema::measure::units,
        ))
        .load::<(String, String, String)>(&mut server.db_conn())
        .expect("Failed to load the measures");
    assert_eq!(
        measures,
        [
            ("branches", "Branches", "branches"),
            ("gc-time", "GC Time", "nanoseconds (ns)"),
            ("heap", "Heap", "bytes (B)"),
            ("l1-load-misses", "L1 Load Misses", "misses"),
            ("l1-store-misses", "L1 Store Misses", "misses"),
            ("loads-and-stores", "Loads and Stores", "instructions"),
            ("stall-cycles", "Stall Cycles", "cycles"),
        ]
        .map(|(slug, name, units)| (slug.to_owned(), name.to_owned(), units.to_owned()))
    );
}

// POST /v0/projects/{project}/reports - the fio leaves create their new built-in measures in their
// units
//
// Kills: a new built-in measure missing from the server's built-ins, which creates it in the
// generic unit.
#[tokio::test]
async fn reports_post_creates_the_fio_measures_in_their_units() {
    let server = TestServer::new().await;
    let (token, project_slug) = ingest_project(&server, "fio").await;
    for results in [FIO_SLAT, FIO_IO_ERRORS] {
        post_report_body(
            &server,
            &token,
            &project_slug,
            &parse_report("storage_fio", &[results], Some(1)),
        )
        .await;
    }
    let project_id = get_project_id(&server, &project_slug);
    let measures = schema::measure::table
        .filter(schema::measure::project_id.eq(project_id))
        .filter(schema::measure::slug.eq_any([
            "completion-latency",
            "context-switches",
            "cpu-utilization",
            "io-errors",
            "major-page-faults",
            "minor-page-faults",
            "submission-latency",
        ]))
        .order(schema::measure::slug)
        .select((
            schema::measure::slug,
            schema::measure::name,
            schema::measure::units,
        ))
        .load::<(String, String, String)>(&mut server.db_conn())
        .expect("Failed to load the measures");
    assert_eq!(
        measures,
        [
            (
                "completion-latency",
                "Completion Latency",
                "nanoseconds (ns)"
            ),
            ("context-switches", "Context Switches", "switches"),
            ("cpu-utilization", "CPU Utilization", "percentage (%)"),
            ("io-errors", "I/O Errors", "errors"),
            ("major-page-faults", "Major Page Faults", "faults"),
            ("minor-page-faults", "Minor Page Faults", "faults"),
            (
                "submission-latency",
                "Submission Latency",
                "nanoseconds (ns)"
            ),
        ]
        .map(|(slug, name, units)| (slug.to_owned(), name.to_owned(), units.to_owned()))
    );
}

// POST /v0/projects/{project}/reports - the iperf3 leaf creates its new built-in measures in their
// units
//
// Kills: a new built-in measure missing from the server's built-ins, which creates it in the
// generic unit.
#[tokio::test]
async fn reports_post_creates_the_iperf3_measures_in_their_units() {
    let server = TestServer::new().await;
    let (token, project_slug) = ingest_project(&server, "iperf3").await;
    for results in [IPERF3_TCP, IPERF3_UDP_REVERSE] {
        post_report_body(
            &server,
            &token,
            &project_slug,
            &parse_report("network_iperf3", &[results], Some(1)),
        )
        .await;
    }
    let project_id = get_project_id(&server, &project_slug);
    let measures = schema::measure::table
        .filter(schema::measure::project_id.eq(project_id))
        .filter(schema::measure::slug.eq_any([
            "bits-throughput",
            "congestion-window",
            "lost-packets",
            "out-of-order-packets",
            "packet-jitter",
            "packet-loss",
            "retransmits",
            "round-trip-time",
            "send-window",
        ]))
        .order(schema::measure::slug)
        .select((
            schema::measure::slug,
            schema::measure::name,
            schema::measure::units,
        ))
        .load::<(String, String, String)>(&mut server.db_conn())
        .expect("Failed to load the measures");
    assert_eq!(
        measures,
        [
            ("bits-throughput", "Bits Throughput", "bits / second (b/s)"),
            ("congestion-window", "Congestion Window", "bytes (B)"),
            ("lost-packets", "Lost Packets", "packets"),
            ("out-of-order-packets", "Out-of-Order Packets", "packets"),
            ("packet-jitter", "Packet Jitter", "nanoseconds (ns)"),
            ("packet-loss", "Packet Loss", "percentage (%)"),
            ("retransmits", "Retransmits", "retransmits"),
            ("round-trip-time", "Round-Trip Time", "nanoseconds (ns)"),
            ("send-window", "Send Window", "bytes (B)"),
        ]
        .map(|(slug, name, units)| (slug.to_owned(), name.to_owned(), units.to_owned()))
    );
}

// POST /v0/projects/{project}/reports - the Reassure leaf creates `renders` in its unit
//
// Kills: `renders` missing from the server's built-ins, which creates it in the generic unit.
#[tokio::test]
async fn reports_post_creates_the_reassure_measures_in_their_units() {
    let server = TestServer::new().await;
    let (token, project_slug) = ingest_project(&server, "reassure").await;
    post_report_body(
        &server,
        &token,
        &project_slug,
        &parse_report("js_reassure", &[REASSURE_CURRENT], Some(1)),
    )
    .await;
    let project_id = get_project_id(&server, &project_slug);
    let measures = schema::measure::table
        .filter(schema::measure::project_id.eq(project_id))
        .filter(schema::measure::slug.eq("renders"))
        .select((
            schema::measure::slug,
            schema::measure::name,
            schema::measure::units,
        ))
        .load::<(String, String, String)>(&mut server.db_conn())
        .expect("Failed to load the measures");
    assert_eq!(
        measures,
        [("renders", "Renders", "renders")].map(|(slug, name, units)| (
            slug.to_owned(),
            name.to_owned(),
            units.to_owned()
        ))
    );
}

// POST /v0/projects/{project}/reports - the Haskell criterion leaf creates its new built-in measures
// in their units
//
// Kills: `gc-copied` or `gc-collections` missing from the server's built-ins, which creates it in
// the generic unit.
#[tokio::test]
async fn reports_post_creates_the_haskell_criterion_measures_in_their_units() {
    let server = TestServer::new().await;
    let (token, project_slug) = ingest_project(&server, "haskellcriterion").await;
    post_report_body(
        &server,
        &token,
        &project_slug,
        &parse_report(
            "haskell_criterion",
            &[HASKELL_CRITERION_RESPONDERS],
            Some(1),
        ),
    )
    .await;
    let project_id = get_project_id(&server, &project_slug);
    let measures = schema::measure::table
        .filter(schema::measure::project_id.eq(project_id))
        .filter(schema::measure::slug.eq_any(["gc-collections", "gc-copied"]))
        .order(schema::measure::slug)
        .select((
            schema::measure::slug,
            schema::measure::name,
            schema::measure::units,
        ))
        .load::<(String, String, String)>(&mut server.db_conn())
        .expect("Failed to load the measures");
    assert_eq!(
        measures,
        [
            ("gc-collections", "GC Collections", "collections"),
            ("gc-copied", "GC Copied", "bytes (B)"),
        ]
        .map(|(slug, name, units)| (slug.to_owned(), name.to_owned(), units.to_owned()))
    );
}

// POST /v0/projects/{project}/reports - the Lighthouse leaf creates its new built-in measures in
// their units
//
// Kills: a new built-in measure missing from the server's built-ins, which creates it in the
// generic unit.
#[tokio::test]
async fn reports_post_creates_the_lighthouse_measures_in_their_units() {
    let server = TestServer::new().await;
    let (token, project_slug) = ingest_project(&server, "lighthouse").await;
    post_report_body(
        &server,
        &token,
        &project_slug,
        &parse_report("web_lighthouse", &[LIGHTHOUSE_PERF_ONLY], Some(1)),
    )
    .await;
    let project_id = get_project_id(&server, &project_slug);
    let measures = schema::measure::table
        .filter(schema::measure::project_id.eq(project_id))
        .filter(schema::measure::slug.eq_any([
            "category-score",
            "cumulative-layout-shift",
            "dom-elements",
            "first-contentful-paint",
            "largest-contentful-paint",
            "main-thread-time",
            "max-potential-first-input-delay",
            "script-execution-time",
            "server-response-time",
            "speed-index",
            "time-to-interactive",
            "total-blocking-time",
            "transfer-size",
        ]))
        .order(schema::measure::slug)
        .select((
            schema::measure::slug,
            schema::measure::name,
            schema::measure::units,
        ))
        .load::<(String, String, String)>(&mut server.db_conn())
        .expect("Failed to load the measures");
    assert_eq!(
        measures,
        [
            ("category-score", "Category Score", "percentage (%)"),
            (
                "cumulative-layout-shift",
                "Cumulative Layout Shift",
                "layout shift score"
            ),
            ("dom-elements", "DOM Elements", "elements"),
            (
                "first-contentful-paint",
                "First Contentful Paint",
                "nanoseconds (ns)"
            ),
            (
                "largest-contentful-paint",
                "Largest Contentful Paint",
                "nanoseconds (ns)"
            ),
            ("main-thread-time", "Main-Thread Time", "nanoseconds (ns)"),
            (
                "max-potential-first-input-delay",
                "Max Potential First Input Delay",
                "nanoseconds (ns)"
            ),
            (
                "script-execution-time",
                "Script Execution Time",
                "nanoseconds (ns)"
            ),
            (
                "server-response-time",
                "Server Response Time",
                "nanoseconds (ns)"
            ),
            ("speed-index", "Speed Index", "nanoseconds (ns)"),
            (
                "time-to-interactive",
                "Time to Interactive",
                "nanoseconds (ns)"
            ),
            (
                "total-blocking-time",
                "Total Blocking Time",
                "nanoseconds (ns)"
            ),
            ("transfer-size", "Transfer Size", "bytes (B)"),
        ]
        .map(|(slug, name, units)| (slug.to_owned(), name.to_owned(), units.to_owned()))
    );
}

// POST /v0/projects/{project}/reports - the `time` leaves create their new built-in measures in
// their units
//
// Kills: a new built-in measure missing from the server's built-ins, which creates it in the
// generic unit.
#[tokio::test]
async fn reports_post_creates_the_time_measures_in_their_units() {
    let server = TestServer::new().await;
    let (token, project_slug) = ingest_project(&server, "time").await;
    post_report_body(
        &server,
        &token,
        &project_slug,
        &parse_report("shell_time", &[TIME_VERBOSE], Some(1)),
    )
    .await;
    let project_id = get_project_id(&server, &project_slug);
    let measures = schema::measure::table
        .filter(schema::measure::project_id.eq(project_id))
        .filter(schema::measure::slug.eq_any([
            "block-io",
            "involuntary-context-switches",
            "voluntary-context-switches",
        ]))
        .order(schema::measure::slug)
        .select((
            schema::measure::slug,
            schema::measure::name,
            schema::measure::units,
        ))
        .load::<(String, String, String)>(&mut server.db_conn())
        .expect("Failed to load the measures");
    assert_eq!(
        measures,
        [
            ("block-io", "Block I/O", "blocks"),
            (
                "involuntary-context-switches",
                "Involuntary Context Switches",
                "switches"
            ),
            (
                "voluntary-context-switches",
                "Voluntary Context Switches",
                "switches"
            ),
        ]
        .map(|(slug, name, units)| (slug.to_owned(), name.to_owned(), units.to_owned()))
    );
}

// POST /v0/projects/{project}/reports - the benchmark prefix goes in front of every name at
// version 1, whether a harness leaf, the user's own BMF JSON, or `magic` parsed it, and a version
// 0 report ignores it
//
// Kills: a server that never applies the prefix, applies it to some adapters only, or applies it
// at version 0.
#[tokio::test]
async fn reports_post_prefixes_every_benchmark_name_at_version_1_only() {
    let server = TestServer::new().await;
    for (adapter, results, bmf_version, benchmark) in [
        ("rust_bench", RUST_BENCH, 1, "api bench_one"),
        ("magic", RUST_BENCH, 1, "api bench_one"),
        ("json", BMF_V1, 1, "api bench_one"),
        ("rust_bench", RUST_BENCH, 0, "bench_one"),
        ("json", BMF_V0, 0, "bench_one"),
    ] {
        let label = format!("prefix{adapter}{bmf_version}").replace('_', "");
        let (token, project_slug) = ingest_project(&server, &label).await;
        let report = settled_report(
            results,
            bmf_version,
            &serde_json::json!({ "adapter": adapter, "benchmark_prefix": "api " }),
        );
        let report = post_report_body(&server, &token, &project_slug, &report).await;
        assert_eq!(report.warnings, None, "{label}");
        let (_, benchmarks, _, _) = stored(&server, &project_slug);
        assert_eq!(benchmarks, vec![benchmark.to_owned()], "{label}");
    }
}

// POST /v0/projects/{project}/reports - a benchmark whose prefixed name is too long is skipped,
// and the report warns of it
//
// Kills: a prefixed name past the limit that is stored or refuses the report, and a skip that the
// report does not warn of.
#[tokio::test]
async fn reports_post_warns_of_a_benchmark_whose_prefixed_name_is_too_long() {
    let server = TestServer::new().await;
    let (token, project_slug) = ingest_project(&server, "prefixlong").await;
    let prefix = "p".repeat(256);
    let too_long = "t".repeat(BenchmarkName::MAX_LEN - prefix.len() + 1);
    let entry = serde_json::json!([{ "measures": { "latency": { "value": 1.0 } } }]);
    let results = serde_json::json!({ "bench_one": entry, too_long: entry });
    let report = settled_report(
        &results.to_string(),
        1,
        &serde_json::json!({ "adapter": "json", "benchmark_prefix": prefix }),
    );
    let report = post_report_body(&server, &token, &project_slug, &report).await;
    assert_eq!(
        report.warnings,
        Some(vec![skipped(ReportWarningResource::Benchmark, 1)])
    );
    let (_, benchmarks, _, _) = stored(&server, &project_slug);
    assert_eq!(benchmarks, vec![format!("{prefix}bench_one")]);
}

// POST /v0/projects/{project}/reports - k6 names nothing for the test as a whole, so its one
// benchmark is named by the run's benchmark prefix trimmed of trailing whitespace, else `k6`,
// whether its harness or `magic` read it, and the measures filter applies to it
//
// Kills: a server that names the benchmark only when the run sets a prefix, keeps the prefix's
// trailing space or puts it in front of `k6`, or keeps a measure the run dropped from it.
#[tokio::test]
async fn reports_post_names_the_k6_benchmark_by_the_trimmed_prefix_else_k6() {
    let server = TestServer::new().await;
    for (label, adapter, prefix, measures, benchmark) in [
        ("k6none", "http_k6", None, None, "k6"),
        ("k6prefix", "http_k6", Some("api "), None, "api"),
        ("k6magic", "magic", Some("api "), None, "api"),
        (
            "k6measure",
            "http_k6",
            Some("api "),
            Some(["latency"]),
            "api",
        ),
    ] {
        let (token, project_slug) = ingest_project(&server, label).await;
        let mut settings = serde_json::json!({ "adapter": adapter });
        if let Some(prefix) = prefix {
            settings["benchmark_prefix"] = prefix.into();
        }
        if let Some(measures) = measures {
            settings["measures"] = serde_json::json!(measures);
        }
        let report = settled_report(K6_EXPORT_SIMPLE, 1, &settings);
        let report = post_report_body(&server, &token, &project_slug, &report).await;
        assert_eq!(report.warnings, None, "{label}");
        let (_, benchmarks, _, _) = stored(&server, &project_slug);
        assert_eq!(benchmarks, vec![benchmark.to_owned()], "{label}");
        if measures.is_some() {
            let ingested = ingested(&server, &project_slug);
            assert!(!ingested.is_empty(), "{label}");
            assert!(
                ingested
                    .iter()
                    .all(|(_, _, measure, _)| measure == "latency"),
                "{label}: {ingested:?}"
            );
        }
    }
}

// POST /v0/projects/{project}/reports - the k6 leaves create their new built-in measures in their
// units, a status code IANA assigns as a built-in measure, and one it does not as a measure named
// at run time
//
// Kills: a new built-in measure missing from the server's built-ins, which creates it in the
// generic unit, and a code IANA does not assign made in the generic unit.
#[tokio::test]
async fn reports_post_creates_the_k6_measures_in_their_units() {
    let server = TestServer::new().await;
    let (token, project_slug) = ingest_project(&server, "k6units").await;
    post_report_body(
        &server,
        &token,
        &project_slug,
        &parse_report("http_k6", &[K6_EXPORT_SUMMARY], Some(1)),
    )
    .await;
    let expected = [
        ("blocked-time", "Blocked Time", "nanoseconds (ns)"),
        ("check-failures", "Check Failures", "checks"),
        ("check-passes", "Check Passes", "checks"),
        ("check-ratio", "Check Ratio", "percentage (%)"),
        ("connecting-time", "Connecting Time", "nanoseconds (ns)"),
        ("dropped-iterations", "Dropped Iterations", "iterations"),
        ("failed-requests", "Failed Requests", "requests"),
        ("failure-ratio", "Failure Ratio", "percentage (%)"),
        ("group-time", "Group Time", "nanoseconds (ns)"),
        (
            "iteration-throughput",
            "Iteration Throughput",
            "iterations / second (iterations/s)",
        ),
        ("iteration-time", "Iteration Time", "nanoseconds (ns)"),
        ("iterations", "Iterations", "iterations"),
        ("receiving-time", "Receiving Time", "nanoseconds (ns)"),
        ("requests", "Requests", "requests"),
        ("responses-200", "Responses 200", "responses"),
        ("responses-599", "responses-599", "responses"),
        ("sending-time", "Sending Time", "nanoseconds (ns)"),
        (
            "tls-handshaking-time",
            "TLS Handshaking Time",
            "nanoseconds (ns)",
        ),
        ("waiting-time", "Waiting Time", "nanoseconds (ns)"),
    ];
    let project_id = get_project_id(&server, &project_slug);
    let measures = schema::measure::table
        .filter(schema::measure::project_id.eq(project_id))
        .filter(schema::measure::slug.eq_any(expected.map(|(slug, _, _)| slug)))
        .order(schema::measure::slug)
        .select((
            schema::measure::slug,
            schema::measure::name,
            schema::measure::units,
        ))
        .load::<(String, String, String)>(&mut server.db_conn())
        .expect("Failed to load the measures");
    assert_eq!(
        measures,
        expected.map(|(slug, name, units)| (slug.to_owned(), name.to_owned(), units.to_owned()))
    );
}

// POST /v0/projects/{project}/reports - the wrk leaf creates its new built-in measures in their
// units
//
// Kills: a new built-in measure missing from the server's built-ins, which creates it in the
// generic unit.
#[tokio::test]
async fn reports_post_creates_the_wrk_measures_in_their_units() {
    let server = TestServer::new().await;
    let (token, project_slug) = ingest_project(&server, "wrkunits").await;
    post_report_body(
        &server,
        &token,
        &project_slug,
        &parse_report(
            "http_wrk",
            &[WRK_MIXED_TIMEOUT, WRK2_SLOW_UNCORRECTED],
            Some(1),
        ),
    )
    .await;
    let expected = [
        ("connect-errors", "Connect Errors", "errors"),
        ("error-responses", "Error Responses", "responses"),
        ("read-errors", "Read Errors", "errors"),
        ("timeouts", "Timeouts", "timeouts"),
        (
            "uncorrected-latency",
            "Uncorrected Latency",
            "nanoseconds (ns)",
        ),
        ("write-errors", "Write Errors", "errors"),
    ];
    let project_id = get_project_id(&server, &project_slug);
    let measures = schema::measure::table
        .filter(schema::measure::project_id.eq(project_id))
        .filter(schema::measure::slug.eq_any(expected.map(|(slug, _, _)| slug)))
        .order(schema::measure::slug)
        .select((
            schema::measure::slug,
            schema::measure::name,
            schema::measure::units,
        ))
        .load::<(String, String, String)>(&mut server.db_conn())
        .expect("Failed to load the measures");
    assert_eq!(
        measures,
        expected.map(|(slug, name, units)| (slug.to_owned(), name.to_owned(), units.to_owned()))
    );
}

const WRK_MIXED_TIMEOUT: &str =
    include_str!("../../../bencher_adapter/tool_output/http/wrk/mixed_timeout.txt");
const WRK2_SLOW_UNCORRECTED: &str =
    include_str!("../../../bencher_adapter/tool_output/http/wrk/wrk2_slow_u_latency.txt");

// POST /v0/projects/{project}/reports - the oha leaves create their new built-in measures in
// their units
//
// Kills: a new built-in measure missing from the server's built-ins, which creates it in the
// generic unit.
#[tokio::test]
async fn reports_post_creates_the_oha_measures_in_their_units() {
    let server = TestServer::new().await;
    let (token, project_slug) = ingest_project(&server, "ohaunits").await;
    post_report_body(
        &server,
        &token,
        &project_slug,
        &parse_report("http_oha", &[OHA_MIXED_BREAKDOWN], Some(1)),
    )
    .await;
    let expected = [
        ("dns-dialup-time", "DNS Dialup Time", "nanoseconds (ns)"),
        ("dns-lookup-time", "DNS Lookup Time", "nanoseconds (ns)"),
        ("responses-2xx", "Responses 2xx", "responses"),
        ("responses-4xx", "Responses 4xx", "responses"),
        ("responses-5xx", "Responses 5xx", "responses"),
        ("size-per-request", "Size per Request", "bytes (B)"),
        ("success-ratio", "Success Ratio", "percentage (%)"),
        (
            "time-to-first-byte",
            "Time to First Byte",
            "nanoseconds (ns)",
        ),
    ];
    let project_id = get_project_id(&server, &project_slug);
    let measures = schema::measure::table
        .filter(schema::measure::project_id.eq(project_id))
        .filter(schema::measure::slug.eq_any(expected.map(|(slug, _, _)| slug)))
        .order(schema::measure::slug)
        .select((
            schema::measure::slug,
            schema::measure::name,
            schema::measure::units,
        ))
        .load::<(String, String, String)>(&mut server.db_conn())
        .expect("Failed to load the measures");
    assert_eq!(
        measures,
        expected.map(|(slug, name, units)| (slug.to_owned(), name.to_owned(), units.to_owned()))
    );
}

const OHA_MIXED_BREAKDOWN: &str =
    include_str!("../../../bencher_adapter/tool_output/http/oha/mixed_timeout_breakdown.json");

// POST /v0/projects/{project}/reports - the Vegeta leaves create their new built-in measures in
// their units
//
// Kills: a new built-in measure missing from the server's built-ins, which creates it in the
// generic unit.
#[tokio::test]
async fn reports_post_creates_the_vegeta_measures_in_their_units() {
    let server = TestServer::new().await;
    let (token, project_slug) = ingest_project(&server, "vegetaunits").await;
    post_report_body(
        &server,
        &token,
        &project_slug,
        &parse_report("http_vegeta", &[VEGETA_MIXED, VEGETA_CODES], Some(1)),
    )
    .await;
    let expected = [
        ("responses-1xx", "Responses 1xx", "responses"),
        ("responses-3xx", "Responses 3xx", "responses"),
    ];
    let project_id = get_project_id(&server, &project_slug);
    let measures = schema::measure::table
        .filter(schema::measure::project_id.eq(project_id))
        .filter(schema::measure::slug.eq_any(expected.map(|(slug, _, _)| slug)))
        .order(schema::measure::slug)
        .select((
            schema::measure::slug,
            schema::measure::name,
            schema::measure::units,
        ))
        .load::<(String, String, String)>(&mut server.db_conn())
        .expect("Failed to load the measures");
    assert_eq!(
        measures,
        expected.map(|(slug, name, units)| (slug.to_owned(), name.to_owned(), units.to_owned()))
    );
}

const VEGETA_MIXED: &str =
    include_str!("../../../bencher_adapter/tool_output/http/vegeta/mixed.json");
const VEGETA_CODES: &str =
    include_str!("../../../bencher_adapter/tool_output/http/vegeta/codes.json");

// POST /v0/projects/{project}/reports - the Fortio leaf creates its new built-in measures in their
// units
//
// Kills: a new built-in measure missing from the server's built-ins, which creates it in the
// generic unit.
#[tokio::test]
async fn reports_post_creates_the_fortio_measures_in_their_units() {
    let server = TestServer::new().await;
    let (token, project_slug) = ingest_project(&server, "fortiounits").await;
    post_report_body(
        &server,
        &token,
        &project_slug,
        &parse_report("http_fortio", &[FORTIO_MIXED], Some(1)),
    )
    .await;
    let expected = [("connections-opened", "Connections Opened", "connections")];
    let project_id = get_project_id(&server, &project_slug);
    let measures = schema::measure::table
        .filter(schema::measure::project_id.eq(project_id))
        .filter(schema::measure::slug.eq_any(expected.map(|(slug, _, _)| slug)))
        .order(schema::measure::slug)
        .select((
            schema::measure::slug,
            schema::measure::name,
            schema::measure::units,
        ))
        .load::<(String, String, String)>(&mut server.db_conn())
        .expect("Failed to load the measures");
    assert_eq!(
        measures,
        expected.map(|(slug, name, units)| (slug.to_owned(), name.to_owned(), units.to_owned()))
    );
}

const FORTIO_MIXED: &str =
    include_str!("../../../bencher_adapter/tool_output/http/fortio/mixed_timeout.json");

// POST /v0/projects/{project}/reports - the Locust leaves create their new built-in measure in
// its unit
//
// Kills: a new built-in measure missing from the server's built-ins, which creates it in the
// generic unit.
#[tokio::test]
async fn reports_post_creates_the_locust_measures_in_their_units() {
    let server = TestServer::new().await;
    let (token, project_slug) = ingest_project(&server, "locustunits").await;
    post_report_body(
        &server,
        &token,
        &project_slug,
        &parse_report("http_locust", &[LOCUST_MULTI_STATS], Some(1)),
    )
    .await;
    let expected = [("size-per-request", "Size per Request", "bytes (B)")];
    let project_id = get_project_id(&server, &project_slug);
    let measures = schema::measure::table
        .filter(schema::measure::project_id.eq(project_id))
        .filter(schema::measure::slug.eq_any(expected.map(|(slug, _, _)| slug)))
        .order(schema::measure::slug)
        .select((
            schema::measure::slug,
            schema::measure::name,
            schema::measure::units,
        ))
        .load::<(String, String, String)>(&mut server.db_conn())
        .expect("Failed to load the measures");
    assert_eq!(
        measures,
        expected.map(|(slug, name, units)| (slug.to_owned(), name.to_owned(), units.to_owned()))
    );
}

const LOCUST_MULTI_STATS: &str =
    include_str!("../../../bencher_adapter/tool_output/http/locust/multi_stats.csv");

// POST /v0/projects/{project}/reports - the Artillery leaf creates its new built-in measures in
// their units, and a measure per error code named at run time
//
// Kills: a new built-in measure missing from the server's built-ins, which creates it in the
// generic unit, and an error code's measure made in the generic unit.
#[tokio::test]
async fn reports_post_creates_the_artillery_measures_in_their_units() {
    let server = TestServer::new().await;
    let (token, project_slug) = ingest_project(&server, "artilleryunits").await;
    post_report_body(
        &server,
        &token,
        &project_slug,
        &parse_report(
            "http_artillery",
            &[ARTILLERY_CODES, ARTILLERY_EXTENDED_TLS],
            Some(1),
        ),
    )
    .await;
    let expected = [
        ("errors-etimedout", "errors-etimedout", "errors"),
        ("failed-iterations", "Failed Iterations", "iterations"),
        ("request-time", "Request Time", "nanoseconds (ns)"),
    ];
    let project_id = get_project_id(&server, &project_slug);
    let measures = schema::measure::table
        .filter(schema::measure::project_id.eq(project_id))
        .filter(schema::measure::slug.eq_any(expected.map(|(slug, _, _)| slug)))
        .order(schema::measure::slug)
        .select((
            schema::measure::slug,
            schema::measure::name,
            schema::measure::units,
        ))
        .load::<(String, String, String)>(&mut server.db_conn())
        .expect("Failed to load the measures");
    assert_eq!(
        measures,
        expected.map(|(slug, name, units)| (slug.to_owned(), name.to_owned(), units.to_owned()))
    );
}

const ARTILLERY_CODES: &str =
    include_str!("../../../bencher_adapter/tool_output/http/artillery/codes.json");
const ARTILLERY_EXTENDED_TLS: &str =
    include_str!("../../../bencher_adapter/tool_output/http/artillery/extended_tls.json");

// POST /v0/projects/{project}/reports - the ghz leaves create a built-in measure for each status
// code gRPC registers in its unit, and one for a code it does not register named at run time
//
// Kills: a gRPC status measure missing from the server's built-ins, which creates it in the
// generic unit under its slug as its name, and an unregistered code made in the generic unit.
#[tokio::test]
async fn reports_post_creates_the_ghz_measures_in_their_units() {
    let server = TestServer::new().await;
    let (token, project_slug) = ingest_project(&server, "ghzunits").await;
    post_report_body(
        &server,
        &token,
        &project_slug,
        &parse_report("grpc_ghz", &[GHZ_CODES], Some(1)),
    )
    .await;
    let expected = [
        ("grpc-status-17", "grpc-status-17", "responses"),
        ("grpc-status-aborted", "gRPC Status Aborted", "responses"),
        (
            "grpc-status-already-exists",
            "gRPC Status Already Exists",
            "responses",
        ),
        (
            "grpc-status-cancelled",
            "gRPC Status Cancelled",
            "responses",
        ),
        (
            "grpc-status-data-loss",
            "gRPC Status Data Loss",
            "responses",
        ),
        (
            "grpc-status-deadline-exceeded",
            "gRPC Status Deadline Exceeded",
            "responses",
        ),
        (
            "grpc-status-failed-precondition",
            "gRPC Status Failed Precondition",
            "responses",
        ),
        ("grpc-status-internal", "gRPC Status Internal", "responses"),
        (
            "grpc-status-invalid-argument",
            "gRPC Status Invalid Argument",
            "responses",
        ),
        (
            "grpc-status-not-found",
            "gRPC Status Not Found",
            "responses",
        ),
        ("grpc-status-ok", "gRPC Status OK", "responses"),
        (
            "grpc-status-out-of-range",
            "gRPC Status Out of Range",
            "responses",
        ),
        (
            "grpc-status-permission-denied",
            "gRPC Status Permission Denied",
            "responses",
        ),
        (
            "grpc-status-resource-exhausted",
            "gRPC Status Resource Exhausted",
            "responses",
        ),
        (
            "grpc-status-unauthenticated",
            "gRPC Status Unauthenticated",
            "responses",
        ),
        (
            "grpc-status-unavailable",
            "gRPC Status Unavailable",
            "responses",
        ),
        (
            "grpc-status-unimplemented",
            "gRPC Status Unimplemented",
            "responses",
        ),
        ("grpc-status-unknown", "gRPC Status Unknown", "responses"),
    ];
    let project_id = get_project_id(&server, &project_slug);
    let measures = schema::measure::table
        .filter(schema::measure::project_id.eq(project_id))
        .filter(schema::measure::slug.eq_any(expected.map(|(slug, _, _)| slug)))
        .order(schema::measure::slug)
        .select((
            schema::measure::slug,
            schema::measure::name,
            schema::measure::units,
        ))
        .load::<(String, String, String)>(&mut server.db_conn())
        .expect("Failed to load the measures");
    assert_eq!(
        measures,
        expected.map(|(slug, name, units)| (slug.to_owned(), name.to_owned(), units.to_owned()))
    );
}

const GHZ_CODES: &str = include_str!("../../../bencher_adapter/tool_output/grpc/ghz/codes.json");
const K6_EXPORT_SIMPLE: &str =
    include_str!("../../../bencher_adapter/tool_output/http/k6/export_simple.json");
const K6_EXPORT_SUMMARY: &str =
    include_str!("../../../bencher_adapter/tool_output/http/k6/export_summary.json");
const JMH_MODES: &str = include_str!("../../../bencher_adapter/tool_output/java/jmh/modes.json");
const MITATA_GC: &str =
    include_str!("../../../bencher_adapter/tool_output/js/mitata/default_gc.json");
const FIO_SLAT: &str =
    include_str!("../../../bencher_adapter/tool_output/storage/fio/io_uring_slat.json");
const FIO_IO_ERRORS: &str = include_str!(
    "../../../bencher_adapter/tool_output/storage/fio/continue_on_error_io_errors_normal.txt"
);
const IPERF3_TCP: &str =
    include_str!("../../../bencher_adapter/tool_output/network/iperf3/tcp.json");
const IPERF3_UDP_REVERSE: &str =
    include_str!("../../../bencher_adapter/tool_output/network/iperf3/udp_loss_reverse.json");
const TIME_VERBOSE: &str =
    include_str!("../../../bencher_adapter/tool_output/shell/time/gnu_v.txt");
const MITATA_COUNTERS: &str =
    include_str!("../../../bencher_adapter/tool_output/js/mitata/counters.json");
const REASSURE_CURRENT: &str =
    include_str!("../../../bencher_adapter/tool_output/js/reassure/current.perf");
const HYPERFINE_COUNTERS: &str =
    include_str!("../../../bencher_adapter/tool_output/shell/hyperfine/v2_counters.json");
const LIGHTHOUSE_PERF_ONLY: &str =
    include_str!("../../../bencher_adapter/tool_output/web/lighthouse/perf_only.json");
const ASV_PARAMS: &str = include_str!("../../../bencher_adapter/tool_output/python/asv/params.txt");
const SWIFT_INFLUX: &str =
    include_str!("../../../bencher_adapter/tool_output/swift/benchmark/influx.csv");
const SWIFT_INFLUX_JEMALLOC: &str = include_str!(
    "../../../bencher_adapter/tool_output/swift/benchmark/influx_swift62_jemalloc.csv"
);
const HASKELL_CRITERION_RESPONDERS: &str = include_str!(
    "../../../bencher_adapter/tool_output/haskell/criterion/criterion_responders.json"
);
const DART_EMITTERS: &str =
    include_str!("../../../bencher_adapter/tool_output/dart/benchmark_harness/emitters.txt");
const JMH_LONG_PARAM_ONLY: &str =
    include_str!("../../../bencher_adapter/tool_output/java/jmh/long_param_only.json");
const JMH_GC: &str = include_str!("../../../bencher_adapter/tool_output/java/jmh/gc_1_36.json");
const DOT_NET_DIAGNOSERS: &str =
    include_str!("../../../bencher_adapter/tool_output/c_sharp/dot_net/diagnosers.json");

const GOOGLE_MEMORY: &str =
    include_str!("../../../bencher_adapter/tool_output/cpp/google/memory.json");
const GO_BENCHMEM: &str =
    include_str!("../../../bencher_adapter/tool_output/go/bench/benchmem.txt");

const DIVAN_ALLOC: &str =
    include_str!("../../../bencher_adapter/tool_output/rust/divan/alloc_default.txt");
const DIVAN_MORE: &str =
    include_str!("../../../bencher_adapter/tool_output/rust/divan/more_default.txt");
const DIVAN_BINARY_SHAPES: &str =
    include_str!("../../../bencher_adapter/tool_output/rust/divan/bytes_binary_shapes.txt");

const CRITERION_CYCLES_PER_BYTE: &str =
    include_str!("../../../bencher_adapter/tool_output/rust/criterion/cycles_per_byte.txt");
const CRITERION_PERF_EVENTS: &str =
    include_str!("../../../bencher_adapter/tool_output/rust/criterion/json_perf_events.txt");

/// A report of `results` at `bmf_version` that keeps only `measures`.
fn keeping(results: &serde_json::Value, bmf_version: u8, measures: &[&str]) -> serde_json::Value {
    settled_report(
        &results.to_string(),
        bmf_version,
        &serde_json::json!({ "adapter": "json", "measures": measures }),
    )
}

/// A report of `results` at `bmf_version` with `settings`.
fn settled_report(
    results: &str,
    bmf_version: u8,
    settings: &serde_json::Value,
) -> serde_json::Value {
    serde_json::json!({
        "branch": "main",
        "testbed": "localhost",
        "start_time": "2024-01-01T00:00:00Z",
        "end_time": "2024-01-01T00:01:00Z",
        "results": [results],
        "bmf_version": bmf_version,
        "settings": settings,
    })
}

/// `count` measures to keep: `throughput` first, `latency` last, and measures the results lack
/// between them.
fn listed_with_latency_last(count: usize) -> Vec<String> {
    std::iter::once("throughput".to_owned())
        .chain((1..count - 1).map(|n| format!("m{n}")))
        .chain(std::iter::once("latency".to_owned()))
        .collect()
}

/// The kept and dropped measures, and a benchmark with only a dropped one, at `bmf_version`.
fn kept_and_dropped(bmf_version: u8) -> serde_json::Value {
    let kept = serde_json::json!({
        "latency": { "value": 1.0 },
        "throughput": { "value": 2.0 },
        "my-kept": { "value": 3.0 },
        "my-dropped": { "value": 4.0 },
        "global-bus-events": { "value": 6.0 },
    });
    let dropped = serde_json::json!({ "my-dropped": { "value": 5.0 } });
    if bmf_version == 0 {
        serde_json::json!({ "bench_kept": kept, "bench_dropped": dropped })
    } else {
        serde_json::json!({
            "bench_kept": [{ "measures": kept }],
            "bench_dropped": [{ "measures": dropped }],
        })
    }
}

/// The slugs of a project's measures, its benchmarks' names, its report benchmarks, and the
/// series it bills, as Plus counts them.
fn stored(server: &TestServer, project_slug: &str) -> (Vec<String>, Vec<String>, i64, i64) {
    let project_id = get_project_id(server, project_slug);
    let mut conn = server.db_conn();
    let measures = schema::measure::table
        .filter(schema::measure::project_id.eq(project_id))
        .order(schema::measure::slug)
        .select(schema::measure::slug)
        .load::<Slug>(&mut conn)
        .expect("Failed to load the measures")
        .into_iter()
        .map(|slug| slug.to_string())
        .collect();
    let benchmarks = schema::benchmark::table
        .filter(schema::benchmark::project_id.eq(project_id))
        .order(schema::benchmark::name)
        .select(schema::benchmark::name)
        .load::<BenchmarkName>(&mut conn)
        .expect("Failed to load the benchmarks")
        .into_iter()
        .map(|name| name.to_string())
        .collect();
    let report_benchmarks = schema::report_benchmark::table
        .inner_join(schema::benchmark::table)
        .filter(schema::benchmark::project_id.eq(project_id))
        .count()
        .get_result(&mut conn)
        .expect("Failed to count the report benchmarks");
    #[cfg(feature = "plus")]
    let series = schema::series_last_seen::table
        .filter(schema::series_last_seen::project_id.eq(project_id))
        .count()
        .get_result(&mut conn)
        .expect("Failed to count the series");
    #[cfg(not(feature = "plus"))]
    let series = 0;
    (measures, benchmarks, report_benchmarks, series)
}

// POST /v0/projects/{project}/reports - a testbed, branch, benchmark, or measure named by a name
// that is also a slug, but not its slug, is that resource: neither a new one nor a conflict, and
// the lists filtered by it hold it; a measure kept by its slug is the measure the results name by
// such a name, and a measure kept by such a name is that measure, so the metric on it is kept
#[tokio::test]
async fn reports_post_finds_each_resource_by_its_slug_shaped_name() {
    let server = TestServer::new().await;
    let name = slug_shaped_name();
    let cases = [
        (
            "slugnametestbed",
            "testbeds",
            serde_json::json!({}),
            report_naming("main", &name, "bench", "latency"),
            "/testbed/uuid",
            &[
                ("reports", "testbed"),
                ("thresholds", "testbed"),
                ("runs", "testbed"),
            ][..],
        ),
        (
            "slugnamebranch",
            "branches",
            serde_json::json!({}),
            report_naming(&name, "localhost", "bench", "latency"),
            "/branch/uuid",
            &[
                ("reports", "branch"),
                ("thresholds", "branch"),
                ("runs", "branch"),
            ][..],
        ),
        (
            "slugnamebenchmark",
            "benchmarks",
            serde_json::json!({}),
            report_naming("main", "localhost", &name, "latency"),
            "/results/0/0/benchmark/uuid",
            &[][..],
        ),
        (
            "slugnamemeasure",
            "measures",
            serde_json::json!({ "units": "ns" }),
            report_naming("main", "localhost", "bench", &name),
            "/results/0/0/measures/0/measure/uuid",
            &[("thresholds", "measure")][..],
        ),
        (
            "slugnamekeep",
            "measures",
            serde_json::json!({ "units": "ns" }),
            keeping(
                &serde_json::json!({ "bench": { name.clone(): { "value": 1.0 } } }),
                0,
                &[&other_slug()],
            ),
            "/results/0/0/measures/0/measure/uuid",
            &[][..],
        ),
        (
            "slugnamelist",
            "measures",
            serde_json::json!({ "units": "ns" }),
            keeping(
                &serde_json::json!({ "bench": { other_slug(): { "value": 1.0 } } }),
                0,
                &[&name],
            ),
            "/results/0/0/measures/0/measure/uuid",
            &[][..],
        ),
    ];
    for (label, resources, fields, report, used, filters) in cases {
        assert_report_finds_by_slug_shaped_name(
            &server, label, resources, fields, report, used, filters,
        )
        .await;
    }
}

/// A name that is also a valid slug, as long as a slug can be.
fn slug_shaped_name() -> String {
    "a".repeat(Slug::MAX_LEN)
}

/// Another slug, which the resource named [`slug_shaped_name`] is created with.
fn other_slug() -> String {
    "t".repeat(Slug::MAX_LEN)
}

/// Post a report that names an existing resource by [`slug_shaped_name`], a valid slug that is
/// not the resource's slug, and assert that the report uses that resource and creates no other,
/// and that each list filtered by that name holds what the report made.
async fn assert_report_finds_by_slug_shaped_name(
    server: &TestServer,
    label: &str,
    resources: &str,
    fields: serde_json::Value,
    report: serde_json::Value,
    used: &str,
    filters: &[(&str, &str)],
) {
    let (token, project_slug) = ingest_project(server, label).await;
    let mut body = fields;
    if let Some(object) = body.as_object_mut() {
        object.insert("name".to_owned(), slug_shaped_name().into());
        object.insert("slug".to_owned(), other_slug().into());
    }
    let path = format!("/v0/projects/{project_slug}/{resources}");
    let resp = server
        .client
        .post(server.api_url(&path))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&token),
        )
        .json(&body)
        .send()
        .await
        .expect("Request failed");
    assert_eq!(
        resp.status(),
        StatusCode::CREATED,
        "{label}: POST {resources}"
    );
    let created: serde_json::Value = resp.json().await.expect("Failed to parse the resource");
    let listed = async || {
        let resp = server
            .client
            .get(server.api_url(&path))
            .header(
                bencher_json::AUTHORIZATION,
                bencher_json::bearer_header(&token),
            )
            .send()
            .await
            .expect("Request failed");
        assert_eq!(resp.status(), StatusCode::OK, "{label}: GET {resources}");
        resp.headers()
            .get("x-total-count")
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.parse::<u64>().ok())
            .expect("No total count")
    };
    let before = listed().await;

    let (status, text) = try_post_ingest(server, &token, &project_slug, &report).await;

    assert_eq!(status, StatusCode::CREATED, "{label}: {text}");
    let report: serde_json::Value =
        serde_json::from_str(&text).expect("Failed to parse the report");
    assert_eq!(
        report.pointer(used),
        created.get("uuid"),
        "{label}: {resources}"
    );
    assert_eq!(listed().await, before, "{label}: {resources}");
    for (list, filter) in filters {
        let path = match *list {
            "runs" => format!("/v0/console/projects/{project_slug}/runs"),
            _ => format!("/v0/projects/{project_slug}/{list}"),
        };
        let resp = server
            .client
            .get(server.api_url(&format!("{path}?{filter}={}", slug_shaped_name())))
            .header(
                bencher_json::AUTHORIZATION,
                bencher_json::bearer_header(&token),
            )
            .send()
            .await
            .expect("Request failed");
        assert_eq!(
            resp.status(),
            StatusCode::OK,
            "{label}: GET {list}?{filter}"
        );
        let listed: serde_json::Value = resp.json().await.expect("Failed to parse the list");
        let items = listed
            .as_array()
            .or_else(|| listed.get("runs").and_then(serde_json::Value::as_array))
            .map(Vec::len);
        assert_eq!(items, Some(1), "{label}: GET {list}?{filter}");
    }
}

/// A report on `branch` and `testbed` of one result, `benchmark` in `measure`, with a threshold
/// on `measure`.
fn report_naming(branch: &str, testbed: &str, benchmark: &str, measure: &str) -> serde_json::Value {
    serde_json::json!({
        "branch": branch,
        "testbed": testbed,
        "start_time": "2024-01-01T00:00:00Z",
        "end_time": "2024-01-01T00:01:00Z",
        "results": [serde_json::json!({ benchmark: { measure: { "value": 1.0 } } }).to_string()],
        "bmf_version": 0,
        "thresholds": {
            "models": { measure: { "test": "t_test", "upper_boundary": 0.99 } },
        },
    })
}
