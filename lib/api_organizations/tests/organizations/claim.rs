#![expect(clippy::tests_outside_test_module, reason = "integration test file")]
//! Integration tests for the organization claim endpoint.

use bencher_api_tests::{
    TestServer, TestUser,
    helpers::{base_timestamp, organization_roles, user_organizations},
};
use bencher_json::{
    JsonNewClaim, JsonOrganization, OrganizationUuid, organization::member::OrganizationRole,
};
use bencher_schema::{model::organization::InsertOrganization, schema};
use diesel::RunQueryDsl as _;
use http::StatusCode;

// POST /v0/organizations/{organization}/claim - a claim that leaves the user out of the organization
#[tokio::test]
async fn org_claim_unclaimed_organization() {
    let server = TestServer::new().await;
    let organization = insert_unclaimed_organization(&server);
    let user = server.signup("Claim User", "claim@example.com").await;

    let (status, body) = post_claim(&server, &user, organization).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let claimed: JsonOrganization = serde_json::from_str(&body).expect("Failed to parse response");
    assert_eq!(claimed.uuid, organization);
    assert!(claimed.claimed.is_some());
    assert!(user_organizations(&server, user.uuid).contains(&organization));
}

// POST /v0/organizations/{organization}/claim - a claim of a claimed organization is a conflict, not
// a failed credential
#[tokio::test]
async fn org_claim_claimed_organization() {
    let server = TestServer::new().await;
    let leader = server.signup("Leader", "leader@example.com").await;
    let organization = server.create_org(&leader, "Claimed").await;
    let user = server.signup("Claim User", "claim@example.com").await;

    let (status, body) = post_claim(&server, &user, organization.uuid).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(
        user_organizations(&server, user.uuid),
        [OrganizationUuid::from(user.uuid)]
    );
}

// POST /v0/organizations/{organization}/claim - a claim by the Leader of an organization it claimed
// is a conflict, as any claim of a claimed organization is
#[tokio::test]
async fn org_claim_again_by_its_leader() {
    let server = TestServer::new().await;
    let organization = insert_unclaimed_organization(&server);
    let user = server.signup("Claim User", "claim@example.com").await;
    let (status, body) = post_claim(&server, &user, organization).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");

    let (status, body) = post_claim(&server, &user, organization).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(
        organization_roles(&server, organization),
        [(user.uuid, OrganizationRole::Leader)]
    );
}

// POST /v0/organizations/{organization}/claim - a claim of an organization that another request
// deleted for good after the claim read it finds it gone
#[tokio::test]
async fn org_claim_organization_deleted_since_its_read() {
    let server = TestServer::new().await;
    // First signup is admin
    let admin = server.signup("Admin", "admin@example.com").await;
    let user = server.signup("Claim User", "claim@example.com").await;
    let organization = insert_unclaimed_organization(&server);
    let delete = server
        .client
        .delete(server.api_url(&format!("/v0/organizations/{organization}?hard=true")))
        .headers(server.fresh_session(&admin));

    let responses = server
        .send_behind_the_writer(vec![
            vec![delete],
            vec![claim_request(&server, &user, organization)],
        ])
        .await;

    let statuses: Vec<_> = responses.iter().map(|(status, _)| *status).collect();
    assert_eq!(
        statuses,
        [StatusCode::NO_CONTENT, StatusCode::NOT_FOUND],
        "{responses:?}"
    );
}

#[expect(clippy::expect_used, reason = "test helper inserting an organization")]
fn insert_unclaimed_organization(server: &TestServer) -> OrganizationUuid {
    let timestamp = base_timestamp();
    let organization = InsertOrganization {
        uuid: OrganizationUuid::new(),
        name: "Unclaimed".parse().expect("Invalid organization name"),
        slug: "unclaimed".parse().expect("Invalid organization slug"),
        created: timestamp,
        modified: timestamp,
    };
    diesel::insert_into(schema::organization::table)
        .values(&organization)
        .execute(&mut server.db_conn())
        .expect("Failed to insert organization");
    organization.uuid
}

#[expect(clippy::expect_used, reason = "test helper posting a claim")]
async fn post_claim(
    server: &TestServer,
    user: &TestUser,
    organization: OrganizationUuid,
) -> (StatusCode, String) {
    let resp = claim_request(server, user, organization)
        .send()
        .await
        .expect("Request failed");
    let status = resp.status();
    (status, resp.text().await.expect("Failed to read response"))
}

fn claim_request(
    server: &TestServer,
    user: &TestUser,
    organization: OrganizationUuid,
) -> reqwest::RequestBuilder {
    server
        .client
        .post(server.api_url(&format!("/v0/organizations/{organization}/claim")))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&JsonNewClaim { empty: None })
}
