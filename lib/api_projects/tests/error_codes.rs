#![expect(
    clippy::tests_outside_test_module,
    clippy::expect_used,
    reason = "integration test file"
)]
//! Each class of error status carries its code in the error body's `error_code`.

use bencher_api_tests::TestServer;
use bencher_json::{BencherResource, ErrorCode};
use http::StatusCode;

/// The status and the error body's `error_code` of a response.
async fn code_of(response: reqwest::Response) -> (StatusCode, Option<String>) {
    let status = response.status();
    let body = response
        .json::<serde_json::Value>()
        .await
        .expect("A JSON body");
    (
        status,
        body.get("error_code")
            .and_then(serde_json::Value::as_str)
            .map(ToOwned::to_owned),
    )
}

fn expected(code: ErrorCode) -> (StatusCode, Option<String>) {
    (
        StatusCode::from_u16(code.status()).expect("An error status"),
        Some(code.code()),
    )
}

// Kills a 400 with no code: a bar of an unknown version is a query the API refuses.
#[tokio::test]
async fn bad_request_carries_its_code() {
    let server = TestServer::new().await;
    let response = server
        .client
        .get(server.api_url("/v0/bar?v=99&c=1&u=5"))
        .send()
        .await
        .expect("Request failed");
    assert_eq!(code_of(response).await, expected(ErrorCode::InvalidQuery));
}

// Kills a 401 with no code: an organization's projects are listed only with a credential.
#[tokio::test]
async fn unauthorized_carries_its_code() {
    let server = TestServer::new().await;
    let user = server.signup("Code User", "codes401@example.com").await;
    let org = server.create_org(&user, "Codes Org").await;
    let response = server
        .client
        .get(server.api_url(&format!("/v0/organizations/{}/projects", org.slug)))
        .send()
        .await
        .expect("Request failed");
    assert_eq!(
        code_of(response).await,
        expected(ErrorCode::AuthenticationRequired)
    );
}

// Kills a 403 with no code: a user who is no member cannot update a public project.
#[tokio::test]
async fn forbidden_carries_its_code() {
    let server = TestServer::new().await;
    let owner = server
        .signup("Code Owner", "codes403owner@example.com")
        .await;
    let other = server
        .signup("Code Other", "codes403other@example.com")
        .await;
    let org = server.create_org(&owner, "Codes Forbidden Org").await;
    let project = server
        .create_project(&owner, &org, "Codes Forbidden Project")
        .await;
    let response = server
        .client
        .patch(server.api_url(&format!("/v0/projects/{}", project.slug)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&other.token),
        )
        .json(&serde_json::json!({ "name": "Renamed" }))
        .send()
        .await
        .expect("Request failed");
    assert_eq!(
        code_of(response).await,
        expected(ErrorCode::PermissionDenied)
    );
}

// Kills a 404 with no code, or with a code that does not name its resource.
#[tokio::test]
async fn not_found_carries_its_resource_code() {
    let server = TestServer::new().await;
    let response = server
        .client
        .get(server.api_url("/v0/projects/no-such-project"))
        .send()
        .await
        .expect("Request failed");
    assert_eq!(
        code_of(response).await,
        expected(ErrorCode::NotFound(BencherResource::Project))
    );
}

// Kills a 409 with no code: a branch cannot take the name of another.
#[tokio::test]
async fn conflict_carries_its_resource_code() {
    let server = TestServer::new().await;
    let user = server.signup("Code Conflict", "codes409@example.com").await;
    let org = server.create_org(&user, "Codes Conflict Org").await;
    let project = server
        .create_project(&user, &org, "Codes Conflict Project")
        .await;
    let create = || {
        server
            .client
            .post(server.api_url(&format!("/v0/projects/{}/branches", project.slug)))
            .header(
                bencher_json::AUTHORIZATION,
                bencher_json::bearer_header(&user.token),
            )
            .json(&serde_json::json!({ "name": "twin", "slug": "twin" }))
            .send()
    };
    let first = create().await.expect("Request failed");
    assert_eq!(first.status(), StatusCode::CREATED);
    let second = create().await.expect("Request failed");
    assert_eq!(
        code_of(second).await,
        expected(ErrorCode::Conflict(BencherResource::Branch))
    );
}
