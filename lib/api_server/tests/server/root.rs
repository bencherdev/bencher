#![expect(clippy::tests_outside_test_module, reason = "integration test file")]
//! Integration tests for server root endpoint.

use bencher_api_tests::TestServer;

// GET / - root path is accessible
#[tokio::test]
async fn root_get() {
    let server = TestServer::new().await;

    let resp = server
        .client
        .get(server.api_url("/"))
        .send()
        .await
        .expect("Request failed");

    assert_eq!(resp.status(), http::StatusCode::OK);
}

// Only Bencher Cloud takes a POST at the root
#[tokio::test]
async fn root_post() {
    let server = TestServer::new().await;

    let resp = server
        .client
        .post(server.api_url("/"))
        .send()
        .await
        .expect("Request failed");

    assert_eq!(resp.status(), http::StatusCode::METHOD_NOT_ALLOWED);
}

// GET / - with auth header still works
#[tokio::test]
async fn root_get_with_auth() {
    let server = TestServer::new().await;
    let user = server.signup("Test User", "rootauth@example.com").await;

    let resp = server
        .client
        .get(server.api_url("/"))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .send()
        .await
        .expect("Request failed");

    assert_eq!(resp.status(), http::StatusCode::OK);
}
