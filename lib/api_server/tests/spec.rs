#![expect(
    unused_crate_dependencies,
    clippy::tests_outside_test_module,
    reason = "integration test file"
)]
//! Integration tests for server `OpenAPI` spec endpoint.

use bencher_api_tests::TestServer;
use bencher_json::JsonOpenApiSpec;
use http::StatusCode;

// GET /v0/server/spec - public, no auth required
#[tokio::test]
async fn spec_get() {
    let server = TestServer::new().await;

    let resp = server
        .client
        .get(server.api_url("/v0/server/spec"))
        .send()
        .await
        .expect("Request failed");

    assert_eq!(resp.status(), StatusCode::OK);
    let body: JsonOpenApiSpec = resp.json().await.expect("Failed to parse response");
    assert!(body.version().is_some());
}

// Verify spec contains expected paths
#[tokio::test]
async fn spec_contains_paths() {
    let server = TestServer::new().await;

    let resp = server
        .client
        .get(server.api_url("/v0/server/spec"))
        .send()
        .await
        .expect("Request failed");

    assert_eq!(resp.status(), StatusCode::OK);
    let body: serde_json::Value = resp.json().await.expect("Failed to parse response");

    // Verify it's a valid OpenAPI spec with paths
    assert!(body.get("paths").is_some(), "Spec should have paths");
    assert!(body.get("info").is_some(), "Spec should have info");
}

// The OCI distribution spec is the contract of the registry's routes, so the spec names none of them
#[tokio::test]
async fn spec_has_no_registry_paths() {
    let server = TestServer::new().await;

    let resp = server
        .client
        .get(server.api_url("/v0/server/spec"))
        .send()
        .await
        .expect("Request failed");

    assert_eq!(resp.status(), StatusCode::OK);
    let body: serde_json::Value = resp.json().await.expect("Failed to parse response");
    let paths = body
        .get("paths")
        .and_then(serde_json::Value::as_object)
        .expect("Spec should have paths");
    let registry: Vec<&String> = paths
        .keys()
        .filter(|path| {
            *path == "/v2" || path.starts_with("/v2/") || path.starts_with("/v0/auth/oci/")
        })
        .collect();
    assert!(registry.is_empty(), "{registry:?}");
}

// Verify spec has correct OpenAPI version
#[tokio::test]
async fn spec_openapi_version() {
    let server = TestServer::new().await;

    let resp = server
        .client
        .get(server.api_url("/v0/server/spec"))
        .send()
        .await
        .expect("Request failed");

    assert_eq!(resp.status(), StatusCode::OK);
    let body: serde_json::Value = resp.json().await.expect("Failed to parse response");

    // Should be OpenAPI 3.x
    let openapi = body.get("openapi").and_then(|v| v.as_str());
    assert!(
        openapi.is_some_and(|v| v.starts_with("3.")),
        "Should be OpenAPI 3.x"
    );
}
