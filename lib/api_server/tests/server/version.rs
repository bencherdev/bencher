#![expect(clippy::tests_outside_test_module, reason = "integration test file")]
//! Integration tests for server version endpoint.

use bencher_api_tests::TestServer;
use bencher_json::JsonApiVersion;
use http::StatusCode;

// GET /v0/server/version - public, no auth required, and a semver-like version
#[tokio::test]
async fn version_get() {
    let server = TestServer::new().await;

    let resp = server
        .client
        .get(server.api_url("/v0/server/version"))
        .send()
        .await
        .expect("Request failed");

    assert_eq!(resp.status(), StatusCode::OK);
    let body: JsonApiVersion = resp.json().await.expect("Failed to parse response");
    assert!(body.run_parameters);
    assert_ne!(body.version, "");
    assert!(
        body.version.contains('.'),
        "Version should be semver format: {}",
        body.version
    );
}
