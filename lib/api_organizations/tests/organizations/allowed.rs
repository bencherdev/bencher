#![expect(clippy::tests_outside_test_module, reason = "integration test file")]
//! Integration tests for organization permission endpoints.

use bencher_api_tests::{TestServer, TestUser, helpers::grant_organization_role};
use bencher_json::JsonAllowed;
use bencher_rbac::organization::Role;
use http::StatusCode;

const PERMISSIONS: [&str; 9] = [
    "view",
    "create",
    "edit",
    "delete",
    "manage",
    "view_role",
    "create_role",
    "edit_role",
    "delete_role",
];

// GET /v0/organizations/{organization}/allowed/{permission} - each permission by the user's role
#[tokio::test]
async fn allowed_answers_by_role() {
    let server = TestServer::new().await;
    // The first user is the server admin, who is allowed everything.
    let _admin = server.signup("Admin", "allowedadmin@example.com").await;
    let leader = server.signup("Leader", "allowedleader@example.com").await;
    let org = server.create_org(&leader, "Allowed Org").await;
    let member = server.signup("Member", "allowedmember@example.com").await;
    grant_organization_role(&server, &member, &org, Role::Member);
    let outsider = server
        .signup("Outsider", "allowedoutsider@example.com")
        .await;

    let rows: [(&str, &TestUser, &[&str]); 3] = [
        ("leader", &leader, &PERMISSIONS),
        ("member", &member, &["view", "view_role"]),
        ("outsider", &outsider, &[]),
    ];
    let mut failures = Vec::new();
    for (role, user, allowed) in rows {
        for permission in PERMISSIONS {
            let (status, body) = get_allowed(&server, user, org.slug.as_ref(), permission).await;
            let answer = serde_json::from_str::<JsonAllowed>(&body)
                .ok()
                .map(|json| json.allowed);
            if status != StatusCode::OK || answer != Some(allowed.contains(&permission)) {
                failures.push(format!("{role} {permission}: {status} {body}"));
            }
        }
    }
    let (status, body) = get_allowed(&server, &leader, org.slug.as_ref(), "unknown").await;
    if status != StatusCode::BAD_REQUEST {
        failures.push(format!("an unknown permission: {status} {body}"));
    }
    assert!(failures.is_empty(), "{failures:#?}");
}

#[expect(clippy::expect_used, reason = "test helper reading a permission")]
async fn get_allowed(
    server: &TestServer,
    user: &TestUser,
    org_slug: &str,
    permission: &str,
) -> (StatusCode, String) {
    let resp = server
        .client
        .get(server.api_url(&format!(
            "/v0/organizations/{org_slug}/allowed/{permission}"
        )))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .send()
        .await
        .expect("Request failed");
    let status = resp.status();
    let body = resp.text().await.expect("Failed to read the response");
    (status, body)
}
