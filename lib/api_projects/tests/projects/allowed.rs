#![expect(clippy::tests_outside_test_module, reason = "integration test file")]
//! Integration tests for project permission endpoints.

use bencher_api_tests::{
    TestServer, TestUser,
    helpers::{grant_project_role, set_visibility},
};
use bencher_json::{JsonAllowed, project::Visibility};
use bencher_rbac::project::Role;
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

// GET /v0/projects/{project}/allowed/{permission} - each permission by the user's role
#[tokio::test]
async fn allowed_answers_by_role() {
    let server = TestServer::new().await;
    // The first user is the server admin, who is allowed everything.
    let _admin = server.signup("Admin", "projallowedadmin@example.com").await;
    let owner = server.signup("Owner", "projallowedowner@example.com").await;
    let org = server.create_org(&owner, "Allowed Org").await;
    let project = server.create_project(&owner, &org, "Allowed Project").await;
    set_visibility(&server, &project, Visibility::Private);
    let viewer = server
        .signup("Viewer", "projallowedviewer@example.com")
        .await;
    grant_project_role(&server, &viewer, project.slug.as_ref(), Role::Viewer);
    let developer = server
        .signup("Developer", "projalloweddeveloper@example.com")
        .await;
    grant_project_role(&server, &developer, project.slug.as_ref(), Role::Developer);
    let maintainer = server
        .signup("Maintainer", "projallowedmaintainer@example.com")
        .await;
    grant_project_role(
        &server,
        &maintainer,
        project.slug.as_ref(),
        Role::Maintainer,
    );
    let outsider = server
        .signup("Outsider", "projallowedoutsider@example.com")
        .await;

    let rows: [(&str, &TestUser, &[&str]); 4] = [
        ("viewer", &viewer, &["view", "view_role"]),
        (
            "developer",
            &developer,
            &["view", "view_role", "create", "edit", "delete"],
        ),
        ("maintainer", &maintainer, &PERMISSIONS),
        ("outsider", &outsider, &[]),
    ];
    let mut failures = Vec::new();
    for (role, user, allowed) in rows {
        for permission in PERMISSIONS {
            let resp = server
                .client
                .get(server.api_url(&format!(
                    "/v0/projects/{}/allowed/{permission}",
                    project.slug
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
            let answer = serde_json::from_str::<JsonAllowed>(&body)
                .ok()
                .map(|json| json.allowed);
            if status != StatusCode::OK || answer != Some(allowed.contains(&permission)) {
                failures.push(format!("{role} {permission}: {status} {body}"));
            }
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
}
