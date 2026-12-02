#![expect(
    unused_crate_dependencies,
    clippy::expect_used,
    clippy::missing_assert_message,
    clippy::similar_names,
    clippy::tests_outside_test_module,
    clippy::too_many_lines,
    clippy::uninlined_format_args,
    reason = "integration test file"
)]
//! Integration tests for project threshold endpoints.

use bencher_api_tests::{TestServer, TestUser, helpers::get_project_id};
#[cfg(feature = "plus")]
use bencher_json::JsonReportIterationCounts;
use bencher_json::{
    HeadIdempotencyKey, JsonReport, JsonThreshold, JsonThresholds, MetricName, ModelUuid,
    ThresholdUuid,
    project::{
        report::{JsonReportWarning, ReportWarningAction, ReportWarningResource},
        threshold::MAX_ACTIVE_THRESHOLDS,
    },
};
use bencher_schema::{
    model::project::{
        ProjectId,
        branch::{BranchId, head::HeadId},
        threshold::{
            InsertThreshold, QueryThreshold, ThresholdId,
            model::{InsertModel, ModelId, QueryModel},
        },
    },
    schema,
};
use diesel::{ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _, SelectableHelper as _};
use http::{Method, StatusCode};

// GET /v0/projects/{project}/thresholds - list thresholds
#[tokio::test]
async fn thresholds_list() {
    let server = TestServer::new().await;
    let user = server
        .signup("Test User", "thresholdlist@example.com")
        .await;
    let org = server.create_org(&user, "Threshold Org").await;
    let project = server
        .create_project(&user, &org, "Threshold Project")
        .await;

    let project_slug: &str = project.slug.as_ref();
    let resp = server
        .client
        .get(server.api_url(&format!("/v0/projects/{}/thresholds", project_slug)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .send()
        .await
        .expect("Request failed");

    assert_eq!(resp.status(), StatusCode::OK);
    let thresholds: JsonThresholds = resp.json().await.expect("Failed to parse response");
    // New project should have no thresholds
    assert!(thresholds.0.is_empty());
}

// GET /v0/projects/{project}/thresholds - requires auth
#[tokio::test]
async fn thresholds_list_requires_auth() {
    let server = TestServer::new().await;
    let user = server
        .signup("Test User", "thresholdauth@example.com")
        .await;
    let org = server.create_org(&user, "Threshold Auth Org").await;
    let project = server
        .create_project(&user, &org, "Threshold Auth Project")
        .await;

    let project_slug: &str = project.slug.as_ref();
    let resp = server
        .client
        .get(server.api_url(&format!("/v0/projects/{}/thresholds", project_slug)))
        .send()
        .await
        .expect("Request failed");

    // Public project can be viewed without auth
    assert!(
        resp.status() == StatusCode::OK || resp.status() == StatusCode::BAD_REQUEST,
        "Expected OK or BAD_REQUEST, got: {}",
        resp.status()
    );
}

// GET /v0/projects/{project}/thresholds/{threshold} - not found
#[tokio::test]
async fn thresholds_get_not_found() {
    let server = TestServer::new().await;
    let user = server
        .signup("Test User", "thresholdnotfound@example.com")
        .await;
    let org = server.create_org(&user, "Threshold NotFound Org").await;
    let project = server
        .create_project(&user, &org, "Threshold NotFound Project")
        .await;

    let project_slug: &str = project.slug.as_ref();
    let resp = server
        .client
        .get(server.api_url(&format!(
            "/v0/projects/{}/thresholds/00000000-0000-0000-0000-000000000000",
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

/// Helper: create a branch, testbed, measure, and threshold for a project.
/// Returns the created `JsonThreshold`.
async fn create_threshold_with_model(
    server: &TestServer,
    user: &TestUser,
    project_slug: &str,
) -> JsonThreshold {
    // Create a branch
    let body = serde_json::json!({
        "name": "threshold-branch",
        "slug": "threshold-branch"
    });
    let resp = server
        .client
        .post(server.api_url(&format!("/v0/projects/{}/branches", project_slug)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&body)
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::CREATED);

    // Create a testbed
    let body = serde_json::json!({
        "name": "threshold-testbed",
        "slug": "threshold-testbed"
    });
    let resp = server
        .client
        .post(server.api_url(&format!("/v0/projects/{}/testbeds", project_slug)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&body)
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::CREATED);

    // Create a measure
    let body = serde_json::json!({
        "name": "throughput",
        "slug": "throughput",
        "units": "ops/sec"
    });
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

    // Create a threshold with a t-test model
    let body = serde_json::json!({
        "branch": "threshold-branch",
        "testbed": "threshold-testbed",
        "measure": "throughput",
        "test": "t_test",
        "max_sample_size": 64,
        "upper_boundary": 0.99
    });
    let resp = server
        .client
        .post(server.api_url(&format!("/v0/projects/{}/thresholds", project_slug)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&body)
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::CREATED);
    resp.json().await.expect("Failed to parse threshold")
}

// GET /v0/projects/{project}/thresholds/{threshold}?model= - view threshold with specific model
#[tokio::test]
async fn thresholds_get_with_model_query() {
    let server = TestServer::new().await;
    let user = server
        .signup("Test User", "thresholdmodel@example.com")
        .await;
    let org = server.create_org(&user, "Threshold Model Org").await;
    let project = server
        .create_project(&user, &org, "Threshold Model Project")
        .await;
    let project_slug: &str = project.slug.as_ref();

    // Create threshold with initial model (model A)
    let threshold = create_threshold_with_model(&server, &user, project_slug).await;
    let model_a = threshold.model.expect("threshold should have a model");
    let model_a_uuid = model_a.uuid;

    // GET without ?model= returns current model (model A)
    let resp = server
        .client
        .get(server.api_url(&format!(
            "/v0/projects/{}/thresholds/{}",
            project_slug, threshold.uuid
        )))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::OK);
    let t: JsonThreshold = resp.json().await.expect("Failed to parse threshold");
    assert_eq!(
        t.model.as_ref().expect("model should exist").uuid,
        model_a_uuid
    );

    // PUT to update threshold with a new model (model B)
    let update_body = serde_json::json!({
        "test": "percentage",
        "max_sample_size": 32,
        "upper_boundary": 0.05
    });
    let resp = server
        .client
        .put(server.api_url(&format!(
            "/v0/projects/{}/thresholds/{}",
            project_slug, threshold.uuid
        )))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&update_body)
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::OK);
    let updated: JsonThreshold = resp
        .json()
        .await
        .expect("Failed to parse updated threshold");
    let model_b = updated
        .model
        .expect("updated threshold should have a model");
    let model_b_uuid = model_b.uuid;
    // New model should be different from old model
    assert_ne!(model_a_uuid, model_b_uuid);

    // GET without ?model= returns current model (model B)
    let resp = server
        .client
        .get(server.api_url(&format!(
            "/v0/projects/{}/thresholds/{}",
            project_slug, threshold.uuid
        )))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::OK);
    let t: JsonThreshold = resp.json().await.expect("Failed to parse threshold");
    assert_eq!(
        t.model.as_ref().expect("model should exist").uuid,
        model_b_uuid
    );

    // GET with ?model=<model_a_uuid> returns historical model A
    let resp = server
        .client
        .get(server.api_url(&format!(
            "/v0/projects/{}/thresholds/{}?model={}",
            project_slug, threshold.uuid, model_a_uuid
        )))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::OK);
    let t: JsonThreshold = resp.json().await.expect("Failed to parse threshold");
    assert_eq!(
        t.model.as_ref().expect("model should exist").uuid,
        model_a_uuid
    );

    // GET with ?model=<model_b_uuid> returns current model B explicitly
    let resp = server
        .client
        .get(server.api_url(&format!(
            "/v0/projects/{}/thresholds/{}?model={}",
            project_slug, threshold.uuid, model_b_uuid
        )))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::OK);
    let t: JsonThreshold = resp.json().await.expect("Failed to parse threshold");
    assert_eq!(
        t.model.as_ref().expect("model should exist").uuid,
        model_b_uuid
    );
}

// GET /v0/projects/{project}/thresholds/{threshold}?model=<nonexistent> - returns 404
#[tokio::test]
async fn thresholds_get_with_nonexistent_model() {
    let server = TestServer::new().await;
    let user = server
        .signup("Test User", "thresholdmodelnf@example.com")
        .await;
    let org = server.create_org(&user, "Threshold ModelNF Org").await;
    let project = server
        .create_project(&user, &org, "Threshold ModelNF Project")
        .await;
    let project_slug: &str = project.slug.as_ref();

    // Create threshold with a model
    let threshold = create_threshold_with_model(&server, &user, project_slug).await;

    // GET with a nonexistent model UUID should return 404
    let bogus_uuid = ModelUuid::new();
    let resp = server
        .client
        .get(server.api_url(&format!(
            "/v0/projects/{}/thresholds/{}?model={}",
            project_slug, threshold.uuid, bogus_uuid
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

// GET /v0/projects/{project}/thresholds/{threshold}?model=<other_threshold_model> - returns 404
#[tokio::test]
async fn thresholds_get_with_wrong_threshold_model() {
    let server = TestServer::new().await;
    let user = server
        .signup("Test User", "thresholdmodelwrong@example.com")
        .await;
    let org = server.create_org(&user, "Threshold ModelWrong Org").await;
    let project = server
        .create_project(&user, &org, "Threshold ModelWrong Project")
        .await;
    let project_slug: &str = project.slug.as_ref();

    // Create first threshold (with its own model)
    let threshold_a = create_threshold_with_model(&server, &user, project_slug).await;
    let model_a_uuid = threshold_a.model.as_ref().expect("model should exist").uuid;

    // Create a second branch/testbed/measure for a second threshold
    let body = serde_json::json!({
        "name": "other-branch",
        "slug": "other-branch"
    });
    let resp = server
        .client
        .post(server.api_url(&format!("/v0/projects/{}/branches", project_slug)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&body)
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::CREATED);

    // Create second threshold (reuse testbed and measure, different branch)
    let body = serde_json::json!({
        "branch": "other-branch",
        "testbed": "threshold-testbed",
        "measure": "throughput",
        "test": "z_score",
        "max_sample_size": 16,
        "upper_boundary": 0.95
    });
    let resp = server
        .client
        .post(server.api_url(&format!("/v0/projects/{}/thresholds", project_slug)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&body)
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::CREATED);
    let threshold_b: JsonThreshold = resp.json().await.expect("Failed to parse threshold B");

    // GET threshold B with threshold A's model UUID should return 404
    let resp = server
        .client
        .get(server.api_url(&format!(
            "/v0/projects/{}/thresholds/{}?model={}",
            project_slug, threshold_b.uuid, model_a_uuid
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

async fn create_project_with_branch_testbed_measure(
    server: &TestServer,
    user: &TestUser,
    org_name: &str,
    project_name: &str,
) -> String {
    let org = server.create_org(user, org_name).await;
    let project = server.create_v0_project(user, &org, project_name).await;
    let project_slug: String = AsRef::<str>::as_ref(&project.slug).to_owned();

    for (path, body) in [
        (
            "branches",
            serde_json::json!({"name": "ssize-branch", "slug": "ssize-branch"}),
        ),
        (
            "testbeds",
            serde_json::json!({"name": "ssize-testbed", "slug": "ssize-testbed"}),
        ),
        (
            "measures",
            serde_json::json!({
                "name": "latency",
                "slug": "latency",
                "units": "ns",
            }),
        ),
    ] {
        let resp = server
            .client
            .post(server.api_url(&format!("/v0/projects/{project_slug}/{path}")))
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

    project_slug
}

#[tokio::test]
async fn create_threshold_percentage_max_sample_size_one_succeeds() {
    let server = TestServer::new().await;
    let user = server
        .signup("Test User", "ssize-percentage@example.com")
        .await;
    let project_slug = create_project_with_branch_testbed_measure(
        &server,
        &user,
        "Sample Size Percentage Org",
        "Sample Size Percentage Project",
    )
    .await;

    let body = serde_json::json!({
        "branch": "ssize-branch",
        "testbed": "ssize-testbed",
        "measure": "latency",
        "test": "percentage",
        "max_sample_size": 1,
        "upper_boundary": 0.05,
    });
    let resp = server
        .client
        .post(server.api_url(&format!("/v0/projects/{project_slug}/thresholds")))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&body)
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::CREATED);
    let _threshold: JsonThreshold = resp.json().await.expect("Failed to parse threshold");
}

#[tokio::test]
async fn create_threshold_t_test_max_sample_size_one_rejected() {
    let server = TestServer::new().await;
    let user = server.signup("Test User", "ssize-ttest@example.com").await;
    let project_slug = create_project_with_branch_testbed_measure(
        &server,
        &user,
        "Sample Size TTest Org",
        "Sample Size TTest Project",
    )
    .await;

    let body = serde_json::json!({
        "branch": "ssize-branch",
        "testbed": "ssize-testbed",
        "measure": "latency",
        "test": "t_test",
        "max_sample_size": 1,
        "upper_boundary": 0.99,
    });
    let resp = server
        .client
        .post(server.api_url(&format!("/v0/projects/{project_slug}/thresholds")))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&body)
        .send()
        .await
        .expect("Request failed");
    assert!(
        resp.status().is_client_error(),
        "Expected 4xx, got: {}",
        resp.status()
    );
}

#[tokio::test]
async fn create_threshold_iqr_max_sample_size_one_rejected() {
    let server = TestServer::new().await;
    let user = server.signup("Test User", "ssize-iqr@example.com").await;
    let project_slug = create_project_with_branch_testbed_measure(
        &server,
        &user,
        "Sample Size IQR Org",
        "Sample Size IQR Project",
    )
    .await;

    let body = serde_json::json!({
        "branch": "ssize-branch",
        "testbed": "ssize-testbed",
        "measure": "latency",
        "test": "iqr",
        "max_sample_size": 1,
        "upper_boundary": 1.5,
    });
    let resp = server
        .client
        .post(server.api_url(&format!("/v0/projects/{project_slug}/thresholds")))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&body)
        .send()
        .await
        .expect("Request failed");
    assert!(
        resp.status().is_client_error(),
        "Expected 4xx, got: {}",
        resp.status()
    );
}

async fn send_json(
    server: &TestServer,
    user: &TestUser,
    method: Method,
    path: &str,
    body: &serde_json::Value,
) -> (StatusCode, String) {
    let resp = server
        .client
        .request(method, server.api_url(path))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(body)
        .send()
        .await
        .expect("Request failed");
    let status = resp.status();
    let body = resp.text().await.expect("Failed to read the response");
    (status, body)
}

/// A project with `usage` thresholds, seeded through the threshold endpoint so that no report is
/// spent: one bare threshold, which a report can address, and the rest one per metric name.
async fn project_with_thresholds(
    server: &TestServer,
    label: &str,
    usage: usize,
) -> (TestUser, String) {
    let user = server
        .signup("Test User", &format!("ceiling-{label}@example.com"))
        .await;
    let project_slug = create_project_with_branch_testbed_measure(
        server,
        &user,
        &format!("Ceiling {label} Org"),
        &format!("Ceiling {label} Project"),
    )
    .await;
    for n in 0..usage {
        let threshold = serde_json::json!({
            "branch": "ssize-branch",
            "testbed": "ssize-testbed",
            "measure": "latency",
            "metric": (n > 0).then(|| format!("p{n}")),
            "test": "percentage",
            "upper_boundary": 0.05,
        });
        let path = format!("/v0/projects/{project_slug}/thresholds");
        let (status, body) = send_json(server, &user, Method::POST, &path, &threshold).await;
        assert_eq!(status, StatusCode::CREATED, "seed threshold {n}: {body}");
    }
    (user, project_slug)
}

async fn post_report(
    server: &TestServer,
    user: &TestUser,
    project_slug: &str,
    thresholds: Option<serde_json::Value>,
) -> (StatusCode, String) {
    let report = serde_json::json!({
        "branch": "ssize-branch",
        "testbed": "ssize-testbed",
        "start_time": "2024-01-01T00:00:00Z",
        "end_time": "2024-01-01T00:01:00Z",
        "results": ["{\"bench\": {\"latency\": {\"value\": 1.0}}}"],
        "thresholds": thresholds,
    });
    let path = format!("/v0/projects/{project_slug}/reports");
    send_json(server, user, Method::POST, &path, &report).await
}

/// Report thresholds that create one threshold on each of `count` new measures.
#[cfg(feature = "plus")]
fn new_thresholds(count: usize) -> serde_json::Value {
    let models = (1..=count)
        .map(|n| {
            (
                format!("measure-{n}"),
                serde_json::json!({ "test": "percentage", "upper_boundary": 0.05 }),
            )
        })
        .collect::<serde_json::Map<_, _>>();
    serde_json::json!({ "models": models })
}

#[cfg(feature = "plus")]
async fn threshold_count(
    server: &TestServer,
    user: &TestUser,
    project_slug: &str,
    query: &str,
) -> usize {
    let resp = server
        .client
        .get(server.api_url(&format!("/v0/projects/{project_slug}/thresholds{query}")))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::OK);
    let thresholds: JsonThresholds = resp.json().await.expect("Failed to parse thresholds");
    thresholds.0.len()
}

/// The report was created with its one result, whatever became of its thresholds.
#[cfg(feature = "plus")]
fn assert_report_results(status: StatusCode, body: &str) {
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let report: JsonReport = serde_json::from_str(body).expect("Failed to parse the report");
    assert_eq!(
        report.counts.results,
        vec![JsonReportIterationCounts {
            benchmarks: 1,
            measures: 1,
            lines: 1,
        }],
        "the report kept its results"
    );
}

fn project_id(server: &TestServer, project_slug: &str) -> ProjectId {
    ProjectId::try_from_raw(get_project_id(server, project_slug)).expect("valid project ID")
}

/// The API refuses a threshold past the ceiling, so this one goes straight into the database.
#[cfg(feature = "plus")]
fn insert_threshold_past_the_ceiling(server: &TestServer, project_slug: &str) {
    let project_id = project_id(server, project_slug);
    let mut conn = server.db_conn();
    let QueryThreshold {
        branch_id,
        testbed_id,
        parameters,
        measure_id,
        created,
        modified,
        ..
    } = schema::threshold::table
        .filter(schema::threshold::project_id.eq(project_id))
        .first(&mut conn)
        .expect("Failed to load a seed threshold");
    diesel::insert_into(schema::threshold::table)
        .values(InsertThreshold {
            uuid: ThresholdUuid::new(),
            project_id,
            branch_id,
            testbed_id,
            parameters,
            measure_id,
            metric: Some("direct".parse().expect("valid metric name")),
            model_id: None,
            changepoint_model_id: None,
            created,
            modified,
        })
        .execute(&mut conn)
        .expect("Failed to insert a threshold");
}

/// The API stops at the cap on active thresholds, so these go straight into the database: `count`
/// more thresholds with a model beside the first seed threshold, each copying its model.
///
/// They go in by descending UUID, so their row order is not their UUID order.
fn insert_active_thresholds(server: &TestServer, project_slug: &str, count: usize) {
    let project_id = project_id(server, project_slug);
    let mut conn = server.db_conn();
    let seed: QueryThreshold = schema::threshold::table
        .filter(schema::threshold::project_id.eq(project_id))
        .order(schema::threshold::id.asc())
        .first(&mut conn)
        .expect("Failed to load a seed threshold");
    let model = schema::model::table
        .filter(schema::model::threshold_id.eq(seed.id))
        .select(QueryModel::as_select())
        .first(&mut conn)
        .expect("Failed to load the seed model");
    let mut uuids = std::iter::repeat_with(ThresholdUuid::new)
        .take(count)
        .collect::<Vec<_>>();
    uuids.sort_unstable_by(|left, right| right.cmp(left));
    for (n, uuid) in uuids.into_iter().enumerate() {
        diesel::insert_into(schema::threshold::table)
            .values(InsertThreshold {
                uuid,
                project_id,
                branch_id: seed.branch_id,
                testbed_id: seed.testbed_id,
                parameters: None,
                measure_id: seed.measure_id,
                metric: Some(format!("direct-{n}").parse().expect("valid metric name")),
                model_id: None,
                changepoint_model_id: None,
                created: seed.created,
                modified: seed.modified,
            })
            .execute(&mut conn)
            .expect("Failed to insert a threshold");
        let threshold_id: ThresholdId = schema::threshold::table
            .filter(schema::threshold::uuid.eq(uuid))
            .select(schema::threshold::id)
            .first(&mut conn)
            .expect("Failed to load the threshold id");
        let insert_model = InsertModel::with_threshold_id(model, threshold_id);
        diesel::insert_into(schema::model::table)
            .values(&insert_model)
            .execute(&mut conn)
            .expect("Failed to insert a model");
        let model_id: ModelId = schema::model::table
            .filter(schema::model::uuid.eq(insert_model.uuid))
            .select(schema::model::id)
            .first(&mut conn)
            .expect("Failed to load the model id");
        diesel::update(schema::threshold::table.filter(schema::threshold::id.eq(threshold_id)))
            .set(schema::threshold::model_id.eq(model_id))
            .execute(&mut conn)
            .expect("Failed to give the threshold its model");
    }
}

/// Every threshold on a branch: its UUID, the metric name it checks, and whether it carries a
/// model.
fn branch_thresholds(
    server: &TestServer,
    project_slug: &str,
    branch: &str,
) -> Vec<(ThresholdUuid, String, bool)> {
    let project_id = project_id(server, project_slug);
    let mut conn = server.db_conn();
    let branch_id: BranchId = schema::branch::table
        .filter(schema::branch::project_id.eq(project_id))
        .filter(schema::branch::name.eq(branch))
        .select(schema::branch::id)
        .first(&mut conn)
        .expect("Failed to load the branch");
    schema::threshold::table
        .filter(schema::threshold::branch_id.eq(branch_id))
        .select((
            schema::threshold::uuid,
            schema::threshold::metric,
            schema::threshold::model_id,
        ))
        .load::<(ThresholdUuid, Option<MetricName>, Option<ModelId>)>(&mut conn)
        .expect("Failed to load the thresholds")
        .into_iter()
        .map(|(uuid, metric, model_id)| {
            (
                uuid,
                metric.map_or_else(|| "value".to_owned(), |metric| metric.to_string()),
                model_id.is_some(),
            )
        })
        .collect()
}

/// The UUIDs of every threshold in a project.
async fn threshold_uuids(
    server: &TestServer,
    user: &TestUser,
    project_slug: &str,
) -> Vec<ThresholdUuid> {
    let resp = server
        .client
        .get(server.api_url(&format!(
            "/v0/projects/{project_slug}/thresholds?per_page=255"
        )))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::OK);
    let thresholds: JsonThresholds = resp.json().await.expect("Failed to parse thresholds");
    thresholds
        .0
        .into_iter()
        .map(|threshold| threshold.uuid)
        .collect()
}

fn new_threshold(metric: &str) -> serde_json::Value {
    serde_json::json!({
        "branch": "ssize-branch",
        "testbed": "ssize-testbed",
        "measure": "latency",
        "metric": metric,
        "test": "percentage",
        "upper_boundary": 0.05,
    })
}

// A branch, testbed, and measure carry at most `MAX_ACTIVE_THRESHOLDS` thresholds with a model, and
// one whose model was removed no longer counts.
#[tokio::test]
async fn active_cap_refuses_a_create_past_it() {
    let server = TestServer::new().await;
    let (user, project_slug) =
        project_with_thresholds(&server, "capcreate", MAX_ACTIVE_THRESHOLDS).await;
    let path = format!("/v0/projects/{project_slug}/thresholds");

    let (status, body) =
        send_json(&server, &user, Method::POST, &path, &new_threshold("past")).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");

    let stripped = threshold_uuids(&server, &user, &project_slug)
        .await
        .into_iter()
        .next()
        .expect("a seed threshold");
    let remove = serde_json::json!({ "test": null });
    let (status, body) = send_json(
        &server,
        &user,
        Method::PUT,
        &format!("{path}/{stripped}"),
        &remove,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let (status, body) =
        send_json(&server, &user, Method::POST, &path, &new_threshold("past")).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
}

// Giving a model to a threshold that has none counts toward the cap, and changing the model of
// one that has a model does not.
#[tokio::test]
async fn active_cap_refuses_to_give_a_model_past_it() {
    let server = TestServer::new().await;
    let (user, project_slug) =
        project_with_thresholds(&server, "capupdate", MAX_ACTIVE_THRESHOLDS).await;
    let path = format!("/v0/projects/{project_slug}/thresholds");
    let mut uuids = threshold_uuids(&server, &user, &project_slug)
        .await
        .into_iter();
    let stripped = uuids.next().expect("a seed threshold");
    let active = uuids.next().expect("another seed threshold");

    let remove = serde_json::json!({ "test": null });
    let (status, body) = send_json(
        &server,
        &user,
        Method::PUT,
        &format!("{path}/{stripped}"),
        &remove,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) =
        send_json(&server, &user, Method::POST, &path, &new_threshold("past")).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");

    let model = serde_json::json!({ "test": "t_test", "upper_boundary": 0.99 });
    let (status, body) = send_json(
        &server,
        &user,
        Method::PUT,
        &format!("{path}/{stripped}"),
        &model,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    let (status, body) = send_json(
        &server,
        &user,
        Method::PUT,
        &format!("{path}/{active}"),
        &model,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

/// A model whose test checks a line, for a threshold's changepoint slot.
fn changepoint_model() -> serde_json::Value {
    serde_json::json!({
        "test": "changepoint",
        "max_sample_size": 50,
        "upper_boundary": 0.05,
        "significance": 0.001,
    })
}

fn project_threshold_count(server: &TestServer, project_slug: &str) -> i64 {
    schema::threshold::table
        .filter(schema::threshold::project_id.eq(project_id(server, project_slug)))
        .count()
        .get_result(&mut server.db_conn())
        .expect("Failed to count the thresholds")
}

// A threshold with only a changepoint model counts toward the cap, a threshold with both slots
// counts once, and a threshold counts until both of its slots are empty, on the API and in a
// report.
#[tokio::test]
async fn active_cap_counts_a_threshold_with_either_slot_once() {
    let server = TestServer::new().await;
    let (user, project_slug) =
        project_with_thresholds(&server, "capslots", MAX_ACTIVE_THRESHOLDS).await;
    let path = format!("/v0/projects/{project_slug}/thresholds");
    let mut uuids = threshold_uuids(&server, &user, &project_slug)
        .await
        .into_iter();
    let only = format!("{path}/{}", uuids.next().expect("a seed threshold"));
    let both = format!("{path}/{}", uuids.next().expect("another seed threshold"));

    let (status, body) = send_json(
        &server,
        &user,
        Method::PUT,
        &only,
        &serde_json::json!({ "test": null, "changepoint_model": changepoint_model() }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) =
        send_json(&server, &user, Method::POST, &path, &new_threshold("past")).await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "only a changepoint model counts: {body}"
    );

    let with_changepoint = serde_json::json!({
        "test": "percentage",
        "upper_boundary": 0.05,
        "changepoint_model": changepoint_model(),
    });
    let (status, body) = send_json(&server, &user, Method::PUT, &both, &with_changepoint).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "a second slot does not count again: {body}"
    );
    let (status, body) = send_json(
        &server,
        &user,
        Method::PUT,
        &both,
        &serde_json::json!({ "test": null }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) =
        send_json(&server, &user, Method::POST, &path, &new_threshold("past")).await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "the changepoint model still counts: {body}"
    );
    let (status, body) = send_json(
        &server,
        &user,
        Method::PUT,
        &both,
        &serde_json::json!({ "test": null, "changepoint_model": null }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let mut past = new_threshold("past");
    past["changepoint_model"] = changepoint_model();
    let (status, body) = send_json(&server, &user, Method::POST, &path, &past).await;
    assert_eq!(status, StatusCode::CREATED, "both slots count once: {body}");
    let (status, body) = send_json(
        &server,
        &user,
        Method::POST,
        &path,
        &new_threshold("further"),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");

    let count = project_threshold_count(&server, &project_slug);
    let report = serde_json::json!({
        "branch": "ssize-branch",
        "testbed": "ssize-testbed",
        "start_time": "2024-01-01T00:00:00Z",
        "end_time": "2024-01-01T00:01:00Z",
        "results": [serde_json::json!({
            "bench": [{ "parameters": {}, "measures": { "latency": { "value": 1.0 } } }]
        })
        .to_string()],
        "bmf_version": 1,
        "thresholds": { "models": [
            { "measure": "latency", "metric": "report", "model": changepoint_model() },
        ] },
    });
    let (status, body) = send_json(
        &server,
        &user,
        Method::POST,
        &format!("/v0/projects/{project_slug}/reports"),
        &report,
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(
        project_threshold_count(&server, &project_slug),
        count,
        "the report skipped a threshold with only a changepoint model"
    );
}

// A threshold with only a changepoint model already counts toward the cap, so giving it a model
// at the cap does not count it again.
#[tokio::test]
async fn active_cap_admits_a_model_for_a_threshold_with_only_a_changepoint_model() {
    let server = TestServer::new().await;
    let (user, project_slug) =
        project_with_thresholds(&server, "capmodel", MAX_ACTIVE_THRESHOLDS).await;
    let path = format!("/v0/projects/{project_slug}/thresholds");
    let only = format!(
        "{path}/{}",
        threshold_uuids(&server, &user, &project_slug)
            .await
            .into_iter()
            .next()
            .expect("a seed threshold")
    );
    let (status, body) = send_json(
        &server,
        &user,
        Method::PUT,
        &only,
        &serde_json::json!({ "test": null, "changepoint_model": changepoint_model() }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let model = serde_json::json!({ "test": "t_test", "upper_boundary": 0.99 });
    let (status, body) = send_json(&server, &user, Method::PUT, &only, &model).await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

// A report that would fill both slots of a threshold past the cap skips the threshold once, so
// its warning counts the thresholds it skipped, whether they exist or are new.
#[tokio::test]
async fn active_cap_skips_a_threshold_with_both_slots_once() {
    let server = TestServer::new().await;
    let (user, project_slug) =
        project_with_thresholds(&server, "capskip", MAX_ACTIVE_THRESHOLDS).await;
    let path = format!("/v0/projects/{project_slug}/thresholds");
    let (bare, _, _) = branch_thresholds(&server, &project_slug, "ssize-branch")
        .into_iter()
        .find(|(_, metric, _)| metric == "value")
        .expect("the bare threshold");
    let (status, body) = send_json(
        &server,
        &user,
        Method::PUT,
        &format!("{path}/{bare}"),
        &serde_json::json!({ "test": null }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) =
        send_json(&server, &user, Method::POST, &path, &new_threshold("past")).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let count = project_threshold_count(&server, &project_slug);

    let model = serde_json::json!({ "test": "percentage", "upper_boundary": 0.05 });
    let entries = ["value", "new"]
        .into_iter()
        .flat_map(|metric| {
            [model.clone(), changepoint_model()].map(|slot_model| {
                serde_json::json!({ "measure": "latency", "metric": metric, "model": slot_model })
            })
        })
        .collect::<Vec<_>>();
    // Results on another measure, so no threshold on latency is skipped for a metric they lack.
    let report = serde_json::json!({
        "branch": "ssize-branch",
        "testbed": "ssize-testbed",
        "start_time": "2024-01-01T00:00:00Z",
        "end_time": "2024-01-01T00:01:00Z",
        "results": [serde_json::json!({
            "bench": [{ "parameters": {}, "measures": { "throughput": { "value": 1.0 } } }]
        })
        .to_string()],
        "bmf_version": 1,
        "thresholds": { "models": entries },
    });
    let (status, body) = send_json(
        &server,
        &user,
        Method::POST,
        &format!("/v0/projects/{project_slug}/reports"),
        &report,
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let report: JsonReport = serde_json::from_str(&body).expect("Failed to parse the report");
    assert_eq!(
        report.warnings,
        Some(vec![JsonReportWarning {
            resource: ReportWarningResource::Threshold,
            action: ReportWarningAction::Skip,
            count: 2,
        }])
    );
    assert_eq!(project_threshold_count(&server, &project_slug), count);
    let slots = schema::threshold::table
        .filter(schema::threshold::uuid.eq(bare))
        .select((
            schema::threshold::model_id,
            schema::threshold::changepoint_model_id,
        ))
        .first::<(Option<ModelId>, Option<ModelId>)>(&mut server.db_conn())
        .expect("Failed to load the bare threshold");
    assert_eq!(slots, (None, None), "the report skipped the bare threshold");
}

// A start point clone copies what fits under the cap, in the UUID order of the thresholds it
// copies, and skips the rest.
#[tokio::test]
async fn a_start_point_clone_past_the_active_cap_copies_what_fits_in_uuid_order() {
    let server = TestServer::new().await;
    let (user, project_slug) = project_with_thresholds(&server, "capclone", 1).await;
    // More than one past the cap, so that any other order copies a different set.
    insert_active_thresholds(&server, &project_slug, MAX_ACTIVE_THRESHOLDS + 3);
    // A start point is a version, so the branch needs a report to be cloned from.
    let (status, body) = post_report(&server, &user, &project_slug, None).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");

    let mut source = branch_thresholds(&server, &project_slug, "ssize-branch");
    source.sort();
    let mut fits = source
        .into_iter()
        .take(MAX_ACTIVE_THRESHOLDS)
        .map(|(_, metric, has_model)| (metric, has_model))
        .collect::<Vec<_>>();
    fits.sort();

    let clone = serde_json::json!({
        "name": "capped",
        "start_point": { "branch": "ssize-branch", "clone_thresholds": true }
    });
    let path = format!("/v0/projects/{project_slug}/branches");
    let (status, body) = send_json(&server, &user, Method::POST, &path, &clone).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");

    let mut copied = branch_thresholds(&server, &project_slug, "capped")
        .into_iter()
        .map(|(_, metric, has_model)| (metric, has_model))
        .collect::<Vec<_>>();
    copied.sort();
    assert_eq!(copied, fits);
}

// A report's start point clone that passes the cap warns of what it skipped on that report, when the
// report creates the branch and when it resets the branch's head.
#[tokio::test]
async fn a_report_whose_start_point_clone_passes_the_active_cap_warns_of_what_it_skipped() {
    let server = TestServer::new().await;
    let (user, project_slug) = project_with_thresholds(&server, "capclonewarn", 1).await;
    insert_active_thresholds(&server, &project_slug, MAX_ACTIVE_THRESHOLDS + 3);
    // A start point is a version, so the branch needs a report to be cloned from.
    let (status, body) = post_report(&server, &user, &project_slug, None).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");

    // The seed and the inserted thresholds are four past the cap, and the 63 copied thresholds that
    // name a metric find none in the version 0 result.
    let skipped = Some(vec![JsonReportWarning {
        resource: ReportWarningResource::Threshold,
        action: ReportWarningAction::Skip,
        count: 67,
    }]);
    let path = format!("/v0/projects/{project_slug}/reports");
    for reset in [false, true] {
        let report = serde_json::json!({
            "branch": "feature",
            "start_point": { "branch": "ssize-branch", "clone_thresholds": true, "reset": reset },
            "testbed": "ssize-testbed",
            "start_time": "2024-01-01T00:00:00Z",
            "end_time": "2024-01-01T00:01:00Z",
            "results": ["{\"bench\": {\"latency\": {\"value\": 1.0}}}"],
        });
        let (status, body) = send_json(&server, &user, Method::POST, &path, &report).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        let report: JsonReport = serde_json::from_str(&body).expect("Failed to parse the report");
        assert_eq!(report.warnings, skipped, "reset: {reset}");
    }
}

// A start point reset clones onto a branch that already has thresholds. What the clone strips
// makes room under the cap, and a threshold it gives a model back counts toward it in UUID order.
#[tokio::test]
async fn a_start_point_reset_clone_frees_room_under_the_active_cap() {
    let server = TestServer::new().await;
    let (user, project_slug) = project_with_thresholds(&server, "capreset", 2).await;
    // A start point is a version, so the branch needs a report to be cloned from.
    let (status, body) = post_report(&server, &user, &project_slug, None).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let branches = format!("/v0/projects/{project_slug}/branches");
    let clone = serde_json::json!({
        "name": "feature",
        "start_point": { "branch": "ssize-branch", "clone_thresholds": true }
    });
    let (status, body) = send_json(&server, &user, Method::POST, &branches, &clone).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    insert_active_thresholds(&server, &project_slug, MAX_ACTIVE_THRESHOLDS + 3);

    // On the feature branch, `value` keeps a model its twin loses, `p1` loses a model its twin
    // keeps, and `orphan` has no twin.
    let thresholds = format!("/v0/projects/{project_slug}/thresholds");
    let uuid = |branch: &str, metric: &str| {
        branch_thresholds(&server, &project_slug, branch)
            .into_iter()
            .find(|(_, name, _)| name == metric)
            .map(|(uuid, ..)| uuid)
            .expect("Failed to find the threshold")
    };
    let remove = serde_json::json!({ "test": null });
    for stripped in [uuid("ssize-branch", "value"), uuid("feature", "p1")] {
        let path = format!("{thresholds}/{stripped}");
        let (status, body) = send_json(&server, &user, Method::PUT, &path, &remove).await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }
    let mut orphan = new_threshold("orphan");
    orphan["branch"] = "feature".into();
    let (status, body) = send_json(&server, &user, Method::POST, &thresholds, &orphan).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");

    let mut source = branch_thresholds(&server, &project_slug, "ssize-branch")
        .into_iter()
        .filter(|(_, _, has_model)| *has_model)
        .collect::<Vec<_>>();
    source.sort();
    let mut fits = source
        .into_iter()
        .take(MAX_ACTIVE_THRESHOLDS)
        .map(|(_, metric, _)| metric)
        .collect::<Vec<_>>();
    fits.sort();

    let reset = serde_json::json!({
        "start_point": { "branch": "ssize-branch", "clone_thresholds": true, "reset": true }
    });
    let path = format!("{branches}/feature");
    let (status, body) = send_json(&server, &user, Method::PATCH, &path, &reset).await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let mut active = branch_thresholds(&server, &project_slug, "feature")
        .into_iter()
        .filter(|(_, _, has_model)| *has_model)
        .map(|(_, metric, _)| metric)
        .collect::<Vec<_>>();
    active.sort();
    assert_eq!(active, fits);
}

// A reset that reuses the head its idempotency key holds still clones the start point thresholds.
#[tokio::test]
async fn a_start_point_reset_reusing_its_head_clones_thresholds() {
    let server = TestServer::new().await;
    let (user, project_slug) = project_with_thresholds(&server, "idemclone", 0).await;
    // A start point is a version, so the branch needs a report to be cloned from.
    let (status, body) = post_report(&server, &user, &project_slug, None).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let branches = format!("/v0/projects/{project_slug}/branches");
    let feature = serde_json::json!({ "name": "feature" });
    let (status, body) = send_json(&server, &user, Method::POST, &branches, &feature).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");

    let key = HeadIdempotencyKey::new();
    let path = format!("{branches}/feature");
    let reset = serde_json::json!({
        "start_point": { "branch": "ssize-branch", "reset": true, "idempotency_key": key }
    });
    let (status, body) = send_json(&server, &user, Method::PATCH, &path, &reset).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let head = feature_head_id(&server, &project_slug);
    assert_eq!(
        branch_thresholds(&server, &project_slug, "feature"),
        Vec::new()
    );

    let thresholds = format!("/v0/projects/{project_slug}/thresholds");
    let (status, body) = send_json(
        &server,
        &user,
        Method::POST,
        &thresholds,
        &new_threshold("p50"),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");

    let reset = serde_json::json!({
        "start_point": {
            "branch": "ssize-branch",
            "clone_thresholds": true,
            "reset": true,
            "idempotency_key": key
        }
    });
    let (status, body) = send_json(&server, &user, Method::PATCH, &path, &reset).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(feature_head_id(&server, &project_slug), head);
    let cloned = branch_thresholds(&server, &project_slug, "feature")
        .into_iter()
        .map(|(_, metric, has_model)| (metric, has_model))
        .collect::<Vec<_>>();
    assert_eq!(cloned, [("p50".to_owned(), true)]);
}

fn feature_head_id(server: &TestServer, project_slug: &str) -> Option<HeadId> {
    let project_id = project_id(server, project_slug);
    let mut conn = server.db_conn();
    schema::branch::table
        .filter(schema::branch::project_id.eq(project_id))
        .filter(schema::branch::name.eq("feature"))
        .select(schema::branch::head_id)
        .first(&mut conn)
        .expect("Failed to load the branch head")
}

// The API stays strict past the ceiling, where a report skips.
#[cfg(feature = "plus")]
#[tokio::test]
async fn threshold_ceiling_refuses_an_api_create_past_it() {
    let server = TestServer::new_with_creation_limits(4, 4).await;
    let (user, project_slug) = project_with_thresholds(&server, "api", 4).await;

    let path = format!("/v0/projects/{project_slug}/thresholds");
    let (status, body) =
        send_json(&server, &user, Method::POST, &path, &new_threshold("past")).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{body}");
    assert!(
        body.contains("for Threshold creation"),
        "the threshold ceiling fired: {body}"
    );
}

#[cfg(feature = "plus")]
#[tokio::test]
async fn threshold_ceiling_admits_a_report_that_creates_none() {
    let server = TestServer::new_with_creation_limits(4, 4).await;
    let (user, project_slug) = project_with_thresholds(&server, "none", 4).await;
    insert_threshold_past_the_ceiling(&server, &project_slug);
    assert_eq!(threshold_count(&server, &user, &project_slug, "").await, 5);

    let (status, body) = post_report(&server, &user, &project_slug, None).await;
    assert_eq!(status, StatusCode::CREATED, "no thresholds: {body}");

    let changed_model = serde_json::json!({
        "models": { "latency": { "test": "t_test", "upper_boundary": 0.99 } }
    });
    let (status, body) = post_report(&server, &user, &project_slug, Some(changed_model)).await;
    assert_eq!(status, StatusCode::CREATED, "a changed model: {body}");
}

#[cfg(feature = "plus")]
#[tokio::test]
async fn threshold_ceiling_skips_every_create_of_a_report_that_passes_it() {
    let server = TestServer::new_with_creation_limits(4, 4).await;
    let (user, project_slug) = project_with_thresholds(&server, "over", 2).await;

    let (status, body) = post_report(&server, &user, &project_slug, Some(new_thresholds(3))).await;
    assert_report_results(status, &body);
    assert_eq!(
        threshold_count(&server, &user, &project_slug, "").await,
        2,
        "the report created no threshold"
    );
}

// Over the ceiling a report still applies what creates nothing.
#[cfg(feature = "plus")]
#[tokio::test]
async fn threshold_ceiling_skips_the_creates_of_a_report_but_applies_its_update() {
    let server = TestServer::new_with_creation_limits(4, 4).await;
    let (user, project_slug) = project_with_thresholds(&server, "update", 2).await;
    let project_id = project_id(&server, &project_slug);
    let mut conn = server.db_conn();
    let bare: ThresholdId = schema::threshold::table
        .filter(schema::threshold::project_id.eq(project_id))
        .filter(schema::threshold::metric.is_null())
        .select(schema::threshold::id)
        .first(&mut conn)
        .expect("Failed to load the bare threshold");
    drop(conn);

    let mut thresholds = new_thresholds(3);
    thresholds["models"]["latency"] =
        serde_json::json!({ "test": "t_test", "upper_boundary": 0.99 });
    let (status, body) = post_report(&server, &user, &project_slug, Some(thresholds)).await;
    assert_report_results(status, &body);
    assert_eq!(
        threshold_count(&server, &user, &project_slug, "").await,
        2,
        "the report created no threshold"
    );

    let mut conn = server.db_conn();
    let models = schema::model::table
        .filter(schema::model::threshold_id.eq(bare))
        .count()
        .get_result::<i64>(&mut conn)
        .expect("Failed to count the models");
    assert_eq!(models, 2, "the report updated the model it named");
}

#[cfg(feature = "plus")]
#[tokio::test]
async fn threshold_ceiling_admits_a_report_whose_creates_reach_it() {
    let server = TestServer::new_with_creation_limits(4, 4).await;
    let (user, project_slug) = project_with_thresholds(&server, "exact", 2).await;

    let (status, body) = post_report(&server, &user, &project_slug, Some(new_thresholds(2))).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(threshold_count(&server, &user, &project_slug, "").await, 4);
}

#[cfg(feature = "plus")]
#[tokio::test]
async fn threshold_ceiling_warns_a_report_whose_start_point_clone_passes_it() {
    let server = TestServer::new_with_creation_limits(4, 4).await;
    let (user, project_slug) = project_with_thresholds(&server, "clonewarn", 3).await;
    // A start point is a version, so the branch needs a report to be cloned from.
    let (status, body) = post_report(&server, &user, &project_slug, None).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");

    let report = serde_json::json!({
        "branch": "feature",
        "start_point": { "branch": "ssize-branch", "clone_thresholds": true },
        "testbed": "ssize-testbed",
        "start_time": "2024-01-01T00:00:00Z",
        "end_time": "2024-01-01T00:01:00Z",
        "results": ["{\"bench\": {\"latency\": {\"value\": 1.0}}}"],
    });
    let path = format!("/v0/projects/{project_slug}/reports");
    let (status, body) = send_json(&server, &user, Method::POST, &path, &report).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let report: JsonReport = serde_json::from_str(&body).expect("Failed to parse the report");
    assert_eq!(
        report.warnings,
        Some(vec![JsonReportWarning {
            resource: ReportWarningResource::Threshold,
            action: ReportWarningAction::Skip,
            count: 3,
        }])
    );
}

#[cfg(feature = "plus")]
#[tokio::test]
async fn threshold_ceiling_skips_a_start_point_clone_that_passes_it() {
    let server = TestServer::new_with_creation_limits(5, 5).await;
    let (user, project_slug) = project_with_thresholds(&server, "clone", 2).await;
    // A start point is a version, so the branch needs a report to be cloned from.
    let (status, body) = post_report(&server, &user, &project_slug, None).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");

    let path = format!("/v0/projects/{project_slug}/branches");
    let clone = |name: &str| {
        serde_json::json!({
            "name": name,
            "start_point": { "branch": "ssize-branch", "clone_thresholds": true }
        })
    };

    let (status, body) = send_json(&server, &user, Method::POST, &path, &clone("fits")).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(
        threshold_count(&server, &user, &project_slug, "?branch=fits").await,
        2
    );

    let (status, body) = send_json(&server, &user, Method::POST, &path, &clone("skipped")).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(
        threshold_count(&server, &user, &project_slug, "?branch=skipped").await,
        0,
        "the clone copied no threshold"
    );
}

/// A threshold's current model and how many models it has had.
#[cfg(feature = "plus")]
fn threshold_models(server: &TestServer, threshold_id: ThresholdId) -> (Option<ModelId>, i64) {
    let mut conn = server.db_conn();
    let model_id = schema::threshold::table
        .filter(schema::threshold::id.eq(threshold_id))
        .select(schema::threshold::model_id)
        .first(&mut conn)
        .expect("Failed to load the threshold");
    let models = schema::model::table
        .filter(schema::model::threshold_id.eq(threshold_id))
        .count()
        .get_result(&mut conn)
        .expect("Failed to count the models");
    (model_id, models)
}

#[cfg(feature = "plus")]
fn threshold_id(server: &TestServer, uuid: ThresholdUuid) -> ThresholdId {
    schema::threshold::table
        .filter(schema::threshold::uuid.eq(uuid))
        .select(schema::threshold::id)
        .first(&mut server.db_conn())
        .expect("Failed to load the threshold id")
}

/// The model ceiling stops both the API and a report, so these go straight into the database:
/// `count` more models for a threshold, each a copy of its current one.
#[cfg(feature = "plus")]
fn insert_models(server: &TestServer, threshold_id: ThresholdId, count: usize) {
    let mut conn = server.db_conn();
    let model = schema::model::table
        .filter(schema::model::threshold_id.eq(threshold_id))
        .select(QueryModel::as_select())
        .first(&mut conn)
        .expect("Failed to load the model")
        .into_model();
    for _ in 0..count {
        diesel::insert_into(schema::model::table)
            .values(&InsertModel::new(threshold_id, model))
            .execute(&mut conn)
            .expect("Failed to insert a model");
    }
}

#[cfg(feature = "plus")]
fn skipped_threshold() -> Vec<JsonReportWarning> {
    vec![JsonReportWarning {
        resource: ReportWarningResource::Threshold,
        action: ReportWarningAction::Skip,
        count: 1,
    }]
}

// Past the per threshold model ceiling a report skips that threshold's update and warns of it, and
// the threshold keeps its model, even when the report resets every threshold it does not name.
#[cfg(feature = "plus")]
#[tokio::test]
async fn model_ceiling_skips_a_report_update_past_it() {
    // Three models per threshold and three reports per project.
    let server = TestServer::new_with_creation_limits(3, 3).await;
    let (user, project_slug) = project_with_thresholds(&server, "model", 1).await;
    let (bare, _, _) = branch_thresholds(&server, &project_slug, "ssize-branch")
        .into_iter()
        .next()
        .expect("the seed threshold");
    let bare = threshold_id(&server, bare);
    let models = |upper_boundary: f64| {
        serde_json::json!({
            "latency": { "test": "percentage", "upper_boundary": upper_boundary }
        })
    };

    for upper_boundary in [0.10, 0.20] {
        let thresholds = serde_json::json!({ "models": models(upper_boundary) });
        let (status, body) = post_report(&server, &user, &project_slug, Some(thresholds)).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
    }
    let before = threshold_models(&server, bare);
    assert_eq!(
        before.1, 3,
        "the seed model and two updates fill the ceiling"
    );

    let thresholds = serde_json::json!({ "models": models(0.30), "reset": true });
    let (status, body) = post_report(&server, &user, &project_slug, Some(thresholds)).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let report: JsonReport = serde_json::from_str(&body).expect("Failed to parse the report");
    assert_eq!(report.warnings, Some(skipped_threshold()));
    assert_eq!(
        threshold_models(&server, bare),
        before,
        "the threshold keeps its model"
    );
}

// A report that names both slots of a threshold at the per threshold model ceiling, or 1 below it
// so that only one more model fits, skips the threshold once, and the threshold keeps both slots.
#[cfg(feature = "plus")]
#[tokio::test]
async fn model_ceiling_skips_a_threshold_with_both_slots_once() {
    let server = TestServer::new_with_creation_limits(3, 3).await;
    for (label, more, models) in [("modelslots", 2, 3), ("modelslotsone", 1, 2)] {
        model_ceiling_skips_both_slots(&server, label, more, models).await;
    }
}

#[cfg(feature = "plus")]
async fn model_ceiling_skips_both_slots(
    server: &TestServer,
    label: &str,
    more: usize,
    models: i64,
) {
    let (user, project_slug) = project_with_thresholds(server, label, 1).await;
    let (bare, _, _) = branch_thresholds(server, &project_slug, "ssize-branch")
        .into_iter()
        .next()
        .expect("the seed threshold");
    let bare = threshold_id(server, bare);
    insert_models(server, bare, more);
    let before = threshold_models(server, bare);
    assert_eq!(before.1, models, "{label}: the seed model and {more} more");

    let report = serde_json::json!({
        "branch": "ssize-branch",
        "testbed": "ssize-testbed",
        "start_time": "2024-01-01T00:00:00Z",
        "end_time": "2024-01-01T00:01:00Z",
        "results": [serde_json::json!({
            "bench": [{ "parameters": {}, "measures": { "latency": { "value": 1.0 } } }]
        })
        .to_string()],
        "bmf_version": 1,
        "thresholds": { "models": [
            {
                "measure": "latency",
                "metric": "value",
                "model": { "test": "percentage", "upper_boundary": 0.30 },
            },
            { "measure": "latency", "metric": "value", "model": changepoint_model() },
        ] },
    });
    let (status, body) = send_json(
        server,
        &user,
        Method::POST,
        &format!("/v0/projects/{project_slug}/reports"),
        &report,
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{label}: {body}");
    let report: JsonReport = serde_json::from_str(&body).expect("Failed to parse the report");
    assert_eq!(report.warnings, Some(skipped_threshold()), "{label}");
    assert_eq!(
        threshold_models(server, bare),
        before,
        "{label}: the threshold keeps its models"
    );
}

// A reset report whose update does not fit the per threshold model ceiling skips the update once,
// and still empties the slot it does not name.
#[cfg(feature = "plus")]
#[tokio::test]
async fn model_ceiling_skip_still_resets_an_unnamed_slot() {
    let server = TestServer::new_with_creation_limits(3, 3).await;
    let (user, project_slug) = project_with_thresholds(&server, "modelreset", 1).await;
    let (bare, _, _) = branch_thresholds(&server, &project_slug, "ssize-branch")
        .into_iter()
        .next()
        .expect("the seed threshold");
    let bare = threshold_id(&server, bare);
    let report = |models: serde_json::Value, reset: bool| {
        serde_json::json!({
            "branch": "ssize-branch",
            "testbed": "ssize-testbed",
            "start_time": "2024-01-01T00:00:00Z",
            "end_time": "2024-01-01T00:01:00Z",
            "results": [serde_json::json!({
                "bench": [{ "parameters": {}, "measures": { "latency": { "value": 1.0 } } }]
            })
            .to_string()],
            "bmf_version": 1,
            "thresholds": { "models": models, "reset": reset },
        })
    };
    let metric = |upper_boundary: f64| {
        serde_json::json!({
            "measure": "latency",
            "metric": "value",
            "model": { "test": "percentage", "upper_boundary": upper_boundary },
        })
    };
    let path = format!("/v0/projects/{project_slug}/reports");

    let both = serde_json::json!([
        metric(0.20),
        { "measure": "latency", "metric": "value", "model": changepoint_model() },
    ]);
    let (status, body) = send_json(&server, &user, Method::POST, &path, &report(both, false)).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let before = threshold_models(&server, bare);
    assert_eq!(
        before.1, 3,
        "the seed model and both slots fill the ceiling"
    );
    assert!(
        changepoint_model_id(&server, bare).is_some(),
        "the report filled the changepoint slot"
    );

    let only_metric = serde_json::json!([metric(0.30)]);
    let (status, body) = send_json(
        &server,
        &user,
        Method::POST,
        &path,
        &report(only_metric, true),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let report: JsonReport = serde_json::from_str(&body).expect("Failed to parse the report");
    assert_eq!(report.warnings, Some(skipped_threshold()));
    assert_eq!(
        threshold_models(&server, bare),
        before,
        "the threshold keeps its metric model and gains no model"
    );
    assert_eq!(
        changepoint_model_id(&server, bare),
        None,
        "the reset empties the unnamed changepoint slot"
    );
}

#[cfg(feature = "plus")]
fn changepoint_model_id(server: &TestServer, threshold_id: ThresholdId) -> Option<ModelId> {
    schema::threshold::table
        .filter(schema::threshold::id.eq(threshold_id))
        .select(schema::threshold::changepoint_model_id)
        .first(&mut server.db_conn())
        .expect("Failed to load the threshold")
}

// Past the per threshold model ceiling a report's start point clone skips that threshold's update
// and warns of it on the report, and the copy keeps its model.
#[cfg(feature = "plus")]
#[tokio::test]
async fn model_ceiling_skips_a_start_point_clone_update_past_it() {
    let server = TestServer::new_with_creation_limits(4, 4).await;
    let (user, project_slug) = project_with_thresholds(&server, "modelclone", 1).await;
    // A start point is a version, so the branch needs a report to be cloned from.
    let (status, body) = post_report(&server, &user, &project_slug, None).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");

    let path = format!("/v0/projects/{project_slug}/reports");
    let onto_feature = |reset: bool| {
        serde_json::json!({
            "branch": "feature",
            "start_point": { "branch": "ssize-branch", "clone_thresholds": true, "reset": reset },
            "testbed": "ssize-testbed",
            "start_time": "2024-01-01T00:00:00Z",
            "end_time": "2024-01-01T00:01:00Z",
            "results": ["{\"bench\": {\"latency\": {\"value\": 1.0}}}"],
        })
    };
    let (status, body) = send_json(&server, &user, Method::POST, &path, &onto_feature(false)).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let (copy, _, _) = branch_thresholds(&server, &project_slug, "feature")
        .into_iter()
        .next()
        .expect("the clone copied the seed threshold");
    let copy = threshold_id(&server, copy);
    insert_models(&server, copy, 3);
    let before = threshold_models(&server, copy);
    assert_eq!(
        before.1, 4,
        "the copied model and three more fill the ceiling"
    );

    // A new model on the start point's threshold, so the next clone updates the copy.
    let (seed, _, _) = branch_thresholds(&server, &project_slug, "ssize-branch")
        .into_iter()
        .next()
        .expect("the seed threshold");
    let model = serde_json::json!({ "test": "t_test", "upper_boundary": 0.99 });
    let (status, body) = send_json(
        &server,
        &user,
        Method::PUT,
        &format!("/v0/projects/{project_slug}/thresholds/{seed}"),
        &model,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let (status, body) = send_json(&server, &user, Method::POST, &path, &onto_feature(true)).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let report: JsonReport = serde_json::from_str(&body).expect("Failed to parse the report");
    assert_eq!(report.warnings, Some(skipped_threshold()));
    assert_eq!(
        threshold_models(&server, copy),
        before,
        "the copy keeps its model"
    );
}

// POST /v0/projects/{project}/thresholds - a branch, testbed, and measure named by a name that is
// also a valid slug, though not its slug, are those rows
#[tokio::test]
async fn create_threshold_by_slug_shaped_names() {
    let server = TestServer::new().await;
    let user = server
        .signup("Test User", "thresholdslugname@example.com")
        .await;
    let org = server.create_org(&user, "Threshold Slug Name Org").await;
    let project = server
        .create_project(&user, &org, "Threshold Slug Name Project")
        .await;
    let project_slug: &str = project.slug.as_ref();
    let name = "a".repeat(bencher_json::Slug::MAX_LEN);
    let slug = "t".repeat(bencher_json::Slug::MAX_LEN);
    let mut created = Vec::new();
    for (resources, units) in [
        ("branches", None),
        ("testbeds", None),
        ("measures", Some("ns")),
    ] {
        let mut body = serde_json::json!({ "name": name, "slug": slug });
        if let (Some(units), Some(object)) = (units, body.as_object_mut()) {
            object.insert("units".to_owned(), units.into());
        }
        let path = format!("/v0/projects/{project_slug}/{resources}");
        let (status, text) = send_json(&server, &user, Method::POST, &path, &body).await;
        assert_eq!(status, StatusCode::CREATED, "{resources}: {text}");
        let resource: serde_json::Value =
            serde_json::from_str(&text).expect("Failed to parse the resource");
        created.push(resource.get("uuid").cloned());
    }

    let body = serde_json::json!({
        "branch": name,
        "testbed": name,
        "measure": name,
        "test": "percentage",
        "upper_boundary": 0.05,
    });
    let path = format!("/v0/projects/{project_slug}/thresholds");
    let (status, text) = send_json(&server, &user, Method::POST, &path, &body).await;

    assert_eq!(status, StatusCode::CREATED, "{text}");
    let threshold: serde_json::Value =
        serde_json::from_str(&text).expect("Failed to parse the threshold");
    let used = ["/branch/uuid", "/testbed/uuid", "/measure/uuid"]
        .map(|pointer| threshold.pointer(pointer).cloned());
    assert_eq!(used.to_vec(), created);
}

// Past the per threshold model ceiling a reset start point clone skips the copy's update once,
// and still empties the slot its start point leaves empty.
#[cfg(feature = "plus")]
#[tokio::test]
async fn model_ceiling_skip_still_empties_a_clone_slot() {
    let server = TestServer::new_with_creation_limits(4, 4).await;
    let (user, project_slug) = project_with_thresholds(&server, "modelcloneslot", 1).await;
    // A start point is a version, so the branch needs a report to be cloned from.
    let (status, body) = post_report(&server, &user, &project_slug, None).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let (seed, _, _) = branch_thresholds(&server, &project_slug, "ssize-branch")
        .into_iter()
        .next()
        .expect("the seed threshold");
    let seed_path = format!("/v0/projects/{project_slug}/thresholds/{seed}");
    let both = serde_json::json!({
        "test": "percentage",
        "upper_boundary": 0.05,
        "changepoint_model": changepoint_model(),
    });
    let (status, body) = send_json(&server, &user, Method::PUT, &seed_path, &both).await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let path = format!("/v0/projects/{project_slug}/reports");
    let onto_feature = |reset: bool| {
        serde_json::json!({
            "branch": "feature",
            "start_point": { "branch": "ssize-branch", "clone_thresholds": true, "reset": reset },
            "testbed": "ssize-testbed",
            "start_time": "2024-01-01T00:00:00Z",
            "end_time": "2024-01-01T00:01:00Z",
            "results": ["{\"bench\": {\"latency\": {\"value\": 1.0}}}"],
        })
    };
    let (status, body) = send_json(&server, &user, Method::POST, &path, &onto_feature(false)).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let (copy, _, _) = branch_thresholds(&server, &project_slug, "feature")
        .into_iter()
        .next()
        .expect("the clone copied the seed threshold");
    let copy = threshold_id(&server, copy);
    assert!(
        changepoint_model_id(&server, copy).is_some(),
        "the clone copied the changepoint slot"
    );
    assert_eq!(
        threshold_models(&server, copy).1,
        2,
        "the clone copied both slots"
    );
    insert_models(&server, copy, 2);
    let before = threshold_models(&server, copy);
    assert_eq!(before.1, 4, "the copy is at the ceiling");

    // The start point's threshold takes a new metric model and empties its changepoint slot.
    let only_metric = serde_json::json!({
        "test": "t_test",
        "upper_boundary": 0.99,
        "changepoint_model": null,
    });
    let (status, body) = send_json(&server, &user, Method::PUT, &seed_path, &only_metric).await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let (status, body) = send_json(&server, &user, Method::POST, &path, &onto_feature(true)).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let report: JsonReport = serde_json::from_str(&body).expect("Failed to parse the report");
    assert_eq!(report.warnings, Some(skipped_threshold()));
    assert_eq!(
        threshold_models(&server, copy),
        before,
        "the copy keeps its metric model and gains no model"
    );
    assert_eq!(
        changepoint_model_id(&server, copy),
        None,
        "the clone empties the slot its start point leaves empty"
    );
}
