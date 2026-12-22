#![expect(clippy::tests_outside_test_module, reason = "integration test file")]
//! Integration tests for server `OpenAPI` spec endpoint.

use bencher_api_tests::TestServer;
use bencher_json::JsonOpenApiSpec;
use http::StatusCode;

// GET /v0/server/spec - public, no auth required, an OpenAPI 3 document with its info and paths.
// The OCI distribution spec is the contract of the registry's routes, so the document names none
// of them.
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
    let spec: JsonOpenApiSpec = resp.json().await.expect("Failed to parse response");
    let openapi = spec.0.get("openapi").and_then(|v| v.as_str());
    assert!(
        openapi.is_some_and(|v| v.starts_with("3.")),
        "Should be OpenAPI 3.x: {openapi:?}"
    );
    assert!(spec.version().is_some(), "Spec should have a version");
    let paths = spec
        .0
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
