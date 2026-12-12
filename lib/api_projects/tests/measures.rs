#![expect(clippy::tests_outside_test_module, reason = "integration test file")]
//! Integration tests for project measure endpoints.

use bencher_api_tests::TestServer;
use bencher_json::{JsonMeasure, JsonMeasures};
use http::{Method, StatusCode};

// GET, POST, and DELETE /v0/projects/{project}/measures - list, create with a slug and without
// one, and delete, on one project
#[tokio::test]
async fn measures_crud() {
    let server = TestServer::new().await;
    let user = server.signup("Test User", "measurecrud@example.com").await;
    let org = server.create_org(&user, "Measure Org").await;
    let project = server.create_project(&user, &org, "Measure Project").await;
    let path = format!("/v0/projects/{}/measures", project.slug);
    let send = |method: Method, path: String, body: Option<serde_json::Value>| {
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

    let body = serde_json::json!({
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
    let body = serde_json::json!({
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
