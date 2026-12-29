#![expect(
    clippy::tests_outside_test_module,
    clippy::uninlined_format_args,
    reason = "integration test file"
)]
//! Integration tests for project benchmark endpoints.

use bencher_api_tests::{TestServer, helpers::create_empty_variant};
use bencher_json::{JsonBenchmark, JsonBenchmarks, ParameterSet};
use bencher_schema::schema;
use diesel::{
    ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _, connection::SimpleConnection as _,
};
use http::StatusCode;

// GET and DELETE /v0/projects/{project}/benchmarks - an empty list, a search, and a benchmark
// that does not exist, on one project
#[tokio::test]
async fn benchmarks_list_and_not_found() {
    let server = TestServer::new().await;
    let user = server
        .signup("Test User", "benchmarklist@example.com")
        .await;
    let org = server.create_org(&user, "Benchmark Org").await;
    let project = server
        .create_project(&user, &org, "Benchmark Project")
        .await;
    let path = format!("/v0/projects/{}/benchmarks", project.slug);
    let send = |method: http::Method, path: String| {
        server
            .client
            .request(method, server.api_url(&path))
            .header(
                bencher_json::AUTHORIZATION,
                bencher_json::bearer_header(&user.token),
            )
            .send()
    };

    let resp = send(http::Method::GET, path.clone())
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::OK);
    let benchmarks: JsonBenchmarks = resp.json().await.expect("Failed to parse response");
    // New project should have no benchmarks
    assert!(benchmarks.0.is_empty());

    let resp = send(http::Method::GET, format!("{path}?search=foo"))
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::OK);

    for method in [http::Method::GET, http::Method::DELETE] {
        let resp = send(method.clone(), format!("{path}/nonexistent-benchmark"))
            .await
            .expect("Request failed");
        assert_eq!(resp.status(), StatusCode::NOT_FOUND, "{method}");
    }
}

// GET /v0/projects/{project}/benchmarks and its console page - a search for a whole name, however
// long and in either case, finds its benchmark alone, with the total of what the search finds
// Kills: a limit on a search under the longest name, or a total that the search does not narrow.
#[tokio::test]
async fn benchmarks_search_finds_a_whole_name() {
    let server = TestServer::new().await;
    let user = server
        .signup("Test User", "benchmarksearch@example.com")
        .await;
    let org = server.create_org(&user, "Benchmark Org").await;
    let project = server
        .create_project(&user, &org, "Benchmark Project")
        .await;
    let path = format!("projects/{}/benchmarks", project.slug);
    let get = async |path: &str, search: &str| -> (Option<String>, serde_json::Value) {
        let resp = server
            .client
            .get(server.api_url(&format!("/v0/{path}")))
            .query(&[("search", search)])
            .header(
                bencher_json::AUTHORIZATION,
                bencher_json::bearer_header(&user.token),
            )
            .send()
            .await
            .expect("Request failed");
        assert_eq!(resp.status(), StatusCode::OK, "{search}");
        let total = resp
            .headers()
            .get("X-Total-Count")
            .and_then(|total| total.to_str().ok())
            .map(ToOwned::to_owned);
        (total, resp.json().await.expect("Failed to parse response"))
    };
    let shared = "Suite::Case_".repeat(85);
    let names = ["::a", "::b"].map(|case| format!("{shared}{case}"));
    for name in &names {
        let resp = server
            .client
            .post(server.api_url(&format!("/v0/{path}")))
            .header(
                bencher_json::AUTHORIZATION,
                bencher_json::bearer_header(&user.token),
            )
            .json(&serde_json::json!({ "name": name }))
            .send()
            .await
            .expect("Request failed");
        assert_eq!(resp.status(), StatusCode::CREATED);
    }

    for name in &names {
        for search in [name.clone(), name.to_lowercase(), name.to_uppercase()] {
            let (total, benchmarks) = get(&path, &search).await;
            assert_eq!(total.as_deref(), Some("1"), "{search}");
            assert_eq!(benchmarks[0]["name"], **name, "{search}");
            let (_, page) = get(&format!("console/{path}"), &search).await;
            assert_eq!(page["total"], 1, "{search}");
            assert_eq!(page["active"], 2, "{search}");
            assert_eq!(page["benchmarks"][0]["name"], **name, "{search}");
        }
    }
    let (total, _) = get(&path, "suite::case").await;
    assert_eq!(total.as_deref(), Some("2"));
}

// Every benchmark is born with exactly one empty variant, so no benchmark
// row may exist without one.
#[expect(clippy::expect_used, reason = "test assertion")]
fn assert_benchmark_birth_invariant(server: &TestServer) {
    let mut conn = server.db_conn();
    let benchmark_ids: Vec<i32> = schema::benchmark::table
        .select(schema::benchmark::id)
        .load(&mut conn)
        .expect("Failed to load benchmarks");
    assert!(
        !benchmark_ids.is_empty(),
        "expected at least one benchmark to check"
    );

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
}

// POST /v0/projects/{project}/benchmarks - create with the empty variant
#[tokio::test]
async fn benchmarks_create_empty_variant() {
    let server = TestServer::new().await;
    let user = server
        .signup("Test User", "benchmarkvariant@example.com")
        .await;
    let org = server.create_org(&user, "Benchmark Variant Org").await;
    let project = server
        .create_project(&user, &org, "Benchmark Variant Project")
        .await;

    let project_slug: &str = project.slug.as_ref();
    let resp = server
        .client
        .post(server.api_url(&format!("/v0/projects/{}/benchmarks", project_slug)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&serde_json::json!({ "name": "bench one" }))
        .send()
        .await
        .expect("Request failed");

    assert_eq!(resp.status(), StatusCode::CREATED);
    let benchmark: JsonBenchmark = resp.json().await.expect("Failed to parse response");

    let mut conn = server.db_conn();
    let benchmark_id: i32 = schema::benchmark::table
        .filter(schema::benchmark::uuid.eq(benchmark.uuid))
        .select(schema::benchmark::id)
        .first(&mut conn)
        .expect("Failed to get benchmark ID");
    let parameters: Vec<ParameterSet> = schema::variant::table
        .filter(schema::variant::benchmark_id.eq(benchmark_id))
        .select(schema::variant::parameters)
        .load(&mut conn)
        .expect("Failed to load parameters");
    assert_eq!(parameters, vec![ParameterSet::default()]);

    assert_benchmark_birth_invariant(&server);
}

// POST /v0/projects/{project}/benchmarks - the benchmark insert rolls back with
// the empty variant insert
#[tokio::test]
async fn benchmarks_create_rolls_back_with_variant() {
    let server = TestServer::new().await;
    let user = server
        .signup("Test User", "benchmarkrollback@example.com")
        .await;
    let org = server.create_org(&user, "Benchmark Rollback Org").await;
    let project = server
        .create_project(&user, &org, "Benchmark Rollback Project")
        .await;

    // Poison the empty variant that the next benchmark will be born with.
    // No benchmark was ever deleted, so SQLite hands the next one the ID after the
    // largest in use, and the row below collides on `UNIQUE(benchmark_id, parameters)`
    // with the variant created inside the benchmark's own transaction. Foreign keys are
    // off on this connection, so it may point at a benchmark that does not exist yet.
    let mut conn = server.db_conn();
    let largest_benchmark_id: Option<i32> = schema::benchmark::table
        .select(diesel::dsl::max(schema::benchmark::id))
        .first(&mut conn)
        .expect("Failed to get the largest benchmark ID");
    let next_benchmark_id = largest_benchmark_id.unwrap_or_default() + 1;
    conn.batch_execute("PRAGMA foreign_keys = OFF")
        .expect("Failed to disable foreign keys");
    create_empty_variant(&mut conn, next_benchmark_id);
    conn.batch_execute("PRAGMA foreign_keys = ON")
        .expect("Failed to enable foreign keys");

    let project_slug: &str = project.slug.as_ref();
    let resp = server
        .client
        .post(server.api_url(&format!("/v0/projects/{}/benchmarks", project_slug)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&serde_json::json!({ "name": "bench one" }))
        .send()
        .await
        .expect("Request failed");
    assert!(
        !resp.status().is_success(),
        "creating a benchmark whose variant collides must fail"
    );

    let benchmarks: i64 = schema::benchmark::table
        .filter(schema::benchmark::name.eq("bench one"))
        .count()
        .get_result(&mut conn)
        .expect("Failed to count benchmarks");
    assert_eq!(
        benchmarks, 0,
        "the benchmark insert must roll back with its variant insert"
    );
}
