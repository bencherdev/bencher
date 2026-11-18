#![expect(
    unused_crate_dependencies,
    clippy::decimal_literal_representation,
    clippy::expect_used,
    clippy::similar_names,
    clippy::tests_outside_test_module,
    clippy::too_many_lines,
    clippy::uninlined_format_args,
    reason = "integration test file"
)]
//! Integration tests for project testbed endpoints.

use bencher_api_tests::TestServer;
#[cfg(feature = "plus")]
use bencher_json::{JsonSpec, SpecUuid};
use bencher_json::{JsonTestbed, JsonTestbeds};
use http::StatusCode;

// GET /v0/projects/{project}/testbeds - list testbeds
#[tokio::test]
async fn testbeds_list() {
    let server = TestServer::new().await;
    let user = server.signup("Test User", "testbedlist@example.com").await;
    let org = server.create_org(&user, "Testbed Org").await;
    let project = server.create_project(&user, &org, "Testbed Project").await;

    let project_slug: &str = project.slug.as_ref();
    let resp = server
        .client
        .get(server.api_url(&format!("/v0/projects/{}/testbeds", project_slug)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .send()
        .await
        .expect("Request failed");

    assert_eq!(resp.status(), StatusCode::OK);
    let _testbeds: JsonTestbeds = resp.json().await.expect("Failed to parse response");
}

// POST /v0/projects/{project}/testbeds - create testbed
#[tokio::test]
async fn testbeds_create() {
    let server = TestServer::new().await;
    let user = server
        .signup("Test User", "testbedcreate@example.com")
        .await;
    let org = server.create_org(&user, "Testbed Create Org").await;
    let project = server
        .create_project(&user, &org, "Testbed Create Project")
        .await;

    let body = serde_json::json!({
        "name": "linux-server",
        "slug": "linux-server"
    });

    let project_slug: &str = project.slug.as_ref();
    let resp = server
        .client
        .post(server.api_url(&format!("/v0/projects/{}/testbeds", project_slug)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&body)
        .send()
        .await
        .expect("Request failed");

    assert_eq!(resp.status(), StatusCode::CREATED);
    let testbed: JsonTestbed = resp.json().await.expect("Failed to parse response");
    assert_eq!(testbed.name.as_ref(), "linux-server");
}

// POST /v0/projects/{project}/testbeds - duplicate slug fails
#[tokio::test]
async fn testbeds_create_duplicate() {
    let server = TestServer::new().await;
    let user = server.signup("Test User", "testbeddup@example.com").await;
    let org = server.create_org(&user, "Testbed Dup Org").await;
    let project = server
        .create_project(&user, &org, "Testbed Dup Project")
        .await;

    let body = serde_json::json!({
        "name": "dup-testbed",
        "slug": "dup-testbed"
    });

    let project_slug: &str = project.slug.as_ref();

    // First creation
    let resp = server
        .client
        .post(server.api_url(&format!("/v0/projects/{}/testbeds", project_slug)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&body)
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::CREATED);

    // Second creation should fail
    let resp = server
        .client
        .post(server.api_url(&format!("/v0/projects/{}/testbeds", project_slug)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&body)
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::CONFLICT);
}

// DELETE /v0/projects/{project}/testbeds/{testbed} - delete testbed
#[tokio::test]
async fn testbeds_delete() {
    let server = TestServer::new().await;
    let user = server
        .signup("Test User", "testbeddelete@example.com")
        .await;
    let org = server.create_org(&user, "Testbed Delete Org").await;
    let project = server
        .create_project(&user, &org, "Testbed Delete Project")
        .await;

    let body = serde_json::json!({
        "name": "delete-testbed",
        "slug": "delete-testbed"
    });

    let project_slug: &str = project.slug.as_ref();
    let create_resp = server
        .client
        .post(server.api_url(&format!("/v0/projects/{}/testbeds", project_slug)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&body)
        .send()
        .await
        .expect("Request failed");
    assert_eq!(create_resp.status(), StatusCode::CREATED);

    let resp = server
        .client
        .delete(server.api_url(&format!(
            "/v0/projects/{}/testbeds/delete-testbed",
            project_slug
        )))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .send()
        .await
        .expect("Request failed");

    assert_eq!(resp.status(), StatusCode::NO_CONTENT);
}

// GET /v0/projects/{project}/testbeds/{testbed}?spec= - view testbed with specific spec
#[cfg(feature = "plus")]
#[tokio::test]
async fn testbeds_get_with_spec_query() {
    let server = TestServer::new().await;
    let user = server.signup("Test User", "testbedspec@example.com").await;
    let org = server.create_org(&user, "Testbed Spec Org").await;
    let project = server
        .create_project(&user, &org, "Testbed Spec Project")
        .await;
    let project_slug: &str = project.slug.as_ref();

    // Create two specs
    let spec_a_body = serde_json::json!({
        "name": "Spec A",
        "os": "linux",
        "architecture": "x86_64",
        "cpu": 2,
        "memory": 4_294_967_296i64,
        "disk": 10_737_418_240i64,
        "network": false
    });
    let resp = server
        .client
        .post(server.api_url("/v0/specs"))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&spec_a_body)
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::CREATED);
    let spec_a: JsonSpec = resp.json().await.expect("Failed to parse spec A");

    let spec_b_body = serde_json::json!({
        "name": "Spec B",
        "os": "linux",
        "architecture": "aarch64",
        "cpu": 4,
        "memory": 8_589_934_592i64,
        "disk": 21_474_836_480i64,
        "network": true
    });
    let resp = server
        .client
        .post(server.api_url("/v0/specs"))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&spec_b_body)
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::CREATED);
    let spec_b: JsonSpec = resp.json().await.expect("Failed to parse spec B");

    // Create a testbed
    let testbed_body = serde_json::json!({
        "name": "spec-testbed",
        "slug": "spec-testbed"
    });
    let resp = server
        .client
        .post(server.api_url(&format!("/v0/projects/{}/testbeds", project_slug)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&testbed_body)
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::CREATED);
    let testbed: JsonTestbed = resp.json().await.expect("Failed to parse testbed");
    // Newly created testbed should have no spec
    assert!(testbed.spec.is_none());

    // Set spec A on the testbed
    let patch_body = serde_json::json!({"spec": spec_a.uuid.to_string()});
    let resp = server
        .client
        .patch(server.api_url(&format!(
            "/v0/projects/{}/testbeds/spec-testbed",
            project_slug
        )))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&patch_body)
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::OK);
    let testbed: JsonTestbed = resp.json().await.expect("Failed to parse testbed");
    assert_eq!(
        testbed.spec.as_ref().expect("spec should be set").uuid,
        spec_a.uuid
    );

    // Update testbed to spec B
    let patch_body = serde_json::json!({"spec": spec_b.uuid.to_string()});
    let resp = server
        .client
        .patch(server.api_url(&format!(
            "/v0/projects/{}/testbeds/spec-testbed",
            project_slug
        )))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&patch_body)
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::OK);
    let testbed: JsonTestbed = resp.json().await.expect("Failed to parse testbed");
    assert_eq!(
        testbed.spec.as_ref().expect("spec should be set").uuid,
        spec_b.uuid
    );

    // GET without ?spec= returns current spec (spec B)
    let resp = server
        .client
        .get(server.api_url(&format!(
            "/v0/projects/{}/testbeds/spec-testbed",
            project_slug
        )))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::OK);
    let testbed: JsonTestbed = resp.json().await.expect("Failed to parse testbed");
    assert_eq!(
        testbed.spec.as_ref().expect("spec should be set").uuid,
        spec_b.uuid
    );

    // GET with ?spec=<spec_a_uuid> returns historical spec A
    let resp = server
        .client
        .get(server.api_url(&format!(
            "/v0/projects/{}/testbeds/spec-testbed?spec={}",
            project_slug, spec_a.uuid
        )))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::OK);
    let testbed: JsonTestbed = resp.json().await.expect("Failed to parse testbed");
    assert_eq!(
        testbed.spec.as_ref().expect("spec should be set").uuid,
        spec_a.uuid
    );

    // GET with ?spec=<spec_b_uuid> returns current spec B explicitly
    let resp = server
        .client
        .get(server.api_url(&format!(
            "/v0/projects/{}/testbeds/spec-testbed?spec={}",
            project_slug, spec_b.uuid
        )))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::OK);
    let testbed: JsonTestbed = resp.json().await.expect("Failed to parse testbed");
    assert_eq!(
        testbed.spec.as_ref().expect("spec should be set").uuid,
        spec_b.uuid
    );
}

// GET /v0/projects/{project}/testbeds/{testbed}?spec=<nonexistent> - returns 404
#[cfg(feature = "plus")]
#[tokio::test]
async fn testbeds_get_with_nonexistent_spec() {
    let server = TestServer::new().await;
    let user = server
        .signup("Test User", "testbedspecnf@example.com")
        .await;
    let org = server.create_org(&user, "Testbed SpecNF Org").await;
    let project = server
        .create_project(&user, &org, "Testbed SpecNF Project")
        .await;
    let project_slug: &str = project.slug.as_ref();

    // Create a testbed
    let testbed_body = serde_json::json!({
        "name": "specnf-testbed",
        "slug": "specnf-testbed"
    });
    let resp = server
        .client
        .post(server.api_url(&format!("/v0/projects/{}/testbeds", project_slug)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&testbed_body)
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::CREATED);

    // GET with a nonexistent spec UUID should return 404
    let bogus_uuid = SpecUuid::new();
    let resp = server
        .client
        .get(server.api_url(&format!(
            "/v0/projects/{}/testbeds/specnf-testbed?spec={}",
            project_slug, bogus_uuid
        )))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
}

// POST /v0/projects/{project}/testbeds - create testbed with spec in body
#[cfg(feature = "plus")]
#[tokio::test]
async fn testbeds_create_with_spec() {
    let server = TestServer::new().await;
    let user = server
        .signup("Test User", "testbedcreatespec@example.com")
        .await;
    let org = server.create_org(&user, "Testbed CreateSpec Org").await;
    let project = server
        .create_project(&user, &org, "Testbed CreateSpec Project")
        .await;
    let project_slug: &str = project.slug.as_ref();

    // Create a spec
    let spec_body = serde_json::json!({
        "name": "Create Spec",
        "os": "linux",
        "architecture": "x86_64",
        "cpu": 2,
        "memory": 4_294_967_296i64,
        "disk": 10_737_418_240i64,
        "network": false
    });
    let resp = server
        .client
        .post(server.api_url("/v0/specs"))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&spec_body)
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::CREATED);
    let spec: JsonSpec = resp.json().await.expect("Failed to parse spec");

    // Create a testbed with spec in the body
    let testbed_body = serde_json::json!({
        "name": "testbed-with-spec",
        "slug": "testbed-with-spec",
        "spec": spec.uuid.to_string()
    });
    let resp = server
        .client
        .post(server.api_url(&format!("/v0/projects/{}/testbeds", project_slug)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&testbed_body)
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::CREATED);
    let testbed: JsonTestbed = resp.json().await.expect("Failed to parse testbed");
    assert_eq!(
        testbed.spec.as_ref().expect("spec should be set").uuid,
        spec.uuid
    );
}

// PATCH /v0/projects/{project}/testbeds/{testbed} - patch with null spec removes it
#[cfg(feature = "plus")]
#[tokio::test]
async fn testbeds_patch_spec_null() {
    let server = TestServer::new().await;
    let user = server
        .signup("Test User", "testbedpatchnull@example.com")
        .await;
    let org = server.create_org(&user, "Testbed PatchNull Org").await;
    let project = server
        .create_project(&user, &org, "Testbed PatchNull Project")
        .await;
    let project_slug: &str = project.slug.as_ref();

    // Create a spec
    let spec_body = serde_json::json!({
        "name": "Null Spec",
        "os": "linux",
        "architecture": "aarch64",
        "cpu": 4,
        "memory": 8_589_934_592i64,
        "disk": 21_474_836_480i64,
        "network": true
    });
    let resp = server
        .client
        .post(server.api_url("/v0/specs"))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&spec_body)
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::CREATED);
    let spec: JsonSpec = resp.json().await.expect("Failed to parse spec");

    // Create a testbed
    let testbed_body = serde_json::json!({
        "name": "null-spec-testbed",
        "slug": "null-spec-testbed"
    });
    let resp = server
        .client
        .post(server.api_url(&format!("/v0/projects/{}/testbeds", project_slug)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&testbed_body)
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::CREATED);

    // Set spec on testbed
    let patch_body = serde_json::json!({"spec": spec.uuid.to_string()});
    let resp = server
        .client
        .patch(server.api_url(&format!(
            "/v0/projects/{}/testbeds/null-spec-testbed",
            project_slug
        )))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&patch_body)
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::OK);
    let testbed: JsonTestbed = resp.json().await.expect("Failed to parse testbed");
    assert_eq!(
        testbed.spec.as_ref().expect("spec should be set").uuid,
        spec.uuid
    );

    // Patch with null to remove spec
    let patch_body = serde_json::json!({"spec": null});
    let resp = server
        .client
        .patch(server.api_url(&format!(
            "/v0/projects/{}/testbeds/null-spec-testbed",
            project_slug
        )))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&patch_body)
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::OK);
    let testbed: JsonTestbed = resp.json().await.expect("Failed to parse testbed");
    assert!(testbed.spec.is_none());
}

// POST testbeds with no auth on a public project: honest 401 (auth required).
// Exercises `is_allowed_actor_auth` anonymous + public-project path.
#[tokio::test]
async fn anonymous_create_testbed_on_public_project_returns_401() {
    let server = TestServer::new().await;
    let owner = server.signup("Owner", "tbanonpubowner@example.com").await;
    let org = server.create_org(&owner, "Testbed Anon Pub Org").await;
    let project = server
        .create_project(&owner, &org, "Testbed Anon Pub Project")
        .await;

    let project_slug: &str = project.slug.as_ref();
    let body = serde_json::json!({ "name": "linux-server", "slug": "linux-server" });
    let resp = server
        .client
        .post(server.api_url(&format!("/v0/projects/{project_slug}/testbeds")))
        .json(&body)
        .send()
        .await
        .expect("Request failed");

    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    let resp_body = resp.text().await.expect("Failed to read response body");
    assert!(
        resp_body.contains("Authentication required"),
        "Expected 'Authentication required' in body, got: {}",
        resp_body
    );
}

// POST testbeds with no auth on a private project: info-hiding 404
// (must not distinguish "private exists" from "nonexistent").
// Exercises `is_allowed_actor_auth` anonymous + private-project path.
#[cfg(feature = "plus")]
#[tokio::test]
async fn anonymous_create_testbed_on_private_project_returns_404() {
    use bencher_json::project::Visibility;
    use bencher_schema::schema;
    use diesel::{ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _};

    let server = TestServer::new().await;
    let owner = server.signup("Owner", "tbanonprivowner@example.com").await;
    let org = server.create_org(&owner, "Testbed Anon Priv Org").await;
    let project = server
        .create_project(&owner, &org, "Testbed Anon Priv Project")
        .await;

    {
        let mut conn = server.db_conn();
        diesel::update(schema::project::table.filter(schema::project::uuid.eq(project.uuid)))
            .set(schema::project::visibility.eq(Visibility::Private))
            .execute(&mut conn)
            .expect("Failed to update project visibility");
    }

    let project_slug: &str = project.slug.as_ref();
    let body = serde_json::json!({ "name": "linux-server", "slug": "linux-server" });
    let resp = server
        .client
        .post(server.api_url(&format!("/v0/projects/{project_slug}/testbeds")))
        .json(&body)
        .send()
        .await
        .expect("Request failed");

    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    let resp_body = resp.text().await.expect("Failed to read response body");
    assert!(
        resp_body.contains("may be private"),
        "Expected info-hiding wording in body, got: {}",
        resp_body
    );
}

// POST testbeds as an authenticated non-member on a public project: 403 "access denied".
// Exercises `is_allowed_actor_auth` Public(Auth) arm + RBAC failure on a public project.
#[tokio::test]
async fn non_member_create_testbed_on_public_project_returns_403() {
    let server = TestServer::new().await;
    let owner = server.signup("Owner", "tbnonmempubowner@example.com").await;
    let outsider = server
        .signup("Outsider", "tbnonmempubother@example.com")
        .await;
    let org = server.create_org(&owner, "Testbed NonMem Pub Org").await;
    let project = server
        .create_project(&owner, &org, "Testbed NonMem Pub Project")
        .await;

    let project_slug: &str = project.slug.as_ref();
    let body = serde_json::json!({ "name": "linux-server", "slug": "linux-server" });
    let resp = server
        .client
        .post(server.api_url(&format!("/v0/projects/{project_slug}/testbeds")))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&outsider.token),
        )
        .json(&body)
        .send()
        .await
        .expect("Request failed");

    assert_eq!(resp.status(), StatusCode::FORBIDDEN);
    let resp_body = resp.text().await.expect("Failed to read response body");
    assert!(
        resp_body.contains("access denied"),
        "Expected 'access denied' in body, got: {}",
        resp_body
    );
}

// POST testbeds as an authenticated non-member on a private project: info-hiding 404.
// Exercises `is_allowed_actor_auth` Public(Auth) arm + RBAC failure on a private project.
#[cfg(feature = "plus")]
#[tokio::test]
async fn non_member_create_testbed_on_private_project_returns_404() {
    use bencher_json::project::Visibility;
    use bencher_schema::schema;
    use diesel::{ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _};

    let server = TestServer::new().await;
    let owner = server
        .signup("Owner", "tbnonmemprivowner@example.com")
        .await;
    let outsider = server
        .signup("Outsider", "tbnonmemprivother@example.com")
        .await;
    let org = server.create_org(&owner, "Testbed NonMem Priv Org").await;
    let project = server
        .create_project(&owner, &org, "Testbed NonMem Priv Project")
        .await;

    {
        let mut conn = server.db_conn();
        diesel::update(schema::project::table.filter(schema::project::uuid.eq(project.uuid)))
            .set(schema::project::visibility.eq(Visibility::Private))
            .execute(&mut conn)
            .expect("Failed to update project visibility");
    }

    let project_slug: &str = project.slug.as_ref();
    let body = serde_json::json!({ "name": "linux-server", "slug": "linux-server" });
    let resp = server
        .client
        .post(server.api_url(&format!("/v0/projects/{project_slug}/testbeds")))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&outsider.token),
        )
        .json(&body)
        .send()
        .await
        .expect("Request failed");

    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    let resp_body = resp.text().await.expect("Failed to read response body");
    assert!(
        resp_body.contains("may be private"),
        "Expected info-hiding wording in body, got: {}",
        resp_body
    );
}

// GET /v0/projects/{project}/testbeds/{testbed} - a path is a UUID or a slug, never a name, even
// a name that is also a valid slug
#[tokio::test]
async fn testbeds_get_by_slug_shaped_name_is_not_found() {
    let server = TestServer::new().await;
    let user = server
        .signup("Test User", "testbedslugname@example.com")
        .await;
    let org = server.create_org(&user, "Testbed Slug Name Org").await;
    let project = server
        .create_project(&user, &org, "Testbed Slug Name Project")
        .await;
    let project_slug: &str = project.slug.as_ref();
    let name = "a".repeat(bencher_json::Slug::MAX_LEN);
    let slug = "t".repeat(bencher_json::Slug::MAX_LEN);
    create_testbed(&server, &user.token, project_slug, &name, &slug).await;

    let resp = server
        .client
        .get(server.api_url(&format!("/v0/projects/{project_slug}/testbeds/{name}")))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .send()
        .await
        .expect("Request failed");

    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
}

// A slug names the testbed with that slug over another testbed with that name, wherever a testbed
// is named: its own path, a report, and the filters of the reports, thresholds, and runs
#[tokio::test]
async fn testbeds_slug_wins_over_name() {
    let server = TestServer::new().await;
    let user = server
        .signup("Test User", "testbedslugwins@example.com")
        .await;
    let org = server.create_org(&user, "Testbed Slug Wins Org").await;
    let project = server
        .create_project(&user, &org, "Testbed Slug Wins Project")
        .await;
    let project_slug: &str = project.slug.as_ref();
    create_testbed(&server, &user.token, project_slug, "shared", "named").await;
    let by_slug = create_testbed(&server, &user.token, project_slug, "Slugged", "shared").await;
    post_report_on(&server, &user.token, project_slug, "named", 0).await;

    let found = get_testbed(&server, &user.token, project_slug, "shared").await;
    assert_eq!(found.uuid, by_slug.uuid, "GET");
    let report = post_report_on(&server, &user.token, project_slug, "shared", 1).await;
    assert_eq!(report.testbed.uuid, by_slug.uuid, "POST report");
    for path in ["reports", "thresholds", "runs"] {
        let listed =
            listed_testbeds(&server, &user.token, project_slug, path, "testbed=shared").await;
        assert_eq!(listed, ["Slugged"], "{path}");
    }
}

// GET /v0/projects/{project}/reports, thresholds, and console runs - a testbed of another project
// that holds the slug does not stop the filter from finding this project's testbed by that name
#[tokio::test]
async fn testbeds_filter_by_name_ignores_another_projects_slug() {
    let server = TestServer::new().await;
    let user = server
        .signup("Test User", "testbedslugproject@example.com")
        .await;
    let org = server.create_org(&user, "Testbed Slug Project Org").await;
    let ours = server
        .create_project(&user, &org, "Testbed Slug Ours Project")
        .await;
    let theirs = server
        .create_project(&user, &org, "Testbed Slug Theirs Project")
        .await;
    let ours_slug: &str = ours.slug.as_ref();
    create_testbed(&server, &user.token, ours_slug, "shared", "named").await;
    create_testbed(
        &server,
        &user.token,
        theirs.slug.as_ref(),
        "Theirs",
        "shared",
    )
    .await;
    post_report_on(&server, &user.token, ours_slug, "named", 0).await;

    for path in ["reports", "thresholds", "runs"] {
        let listed = listed_testbeds(&server, &user.token, ours_slug, path, "testbed=shared").await;
        assert_eq!(listed, ["shared"], "{path}");
    }
}

// An archived testbed that holds the slug still wins over a live testbed with that name: the lists
// filtered by the slug hide both, the archived lists show the slug owner's rows, and a report on
// the slug brings the slug owner back
#[tokio::test]
async fn testbeds_archived_slug_wins_over_name() {
    let server = TestServer::new().await;
    let user = server
        .signup("Test User", "testbedarchivedslug@example.com")
        .await;
    let org = server.create_org(&user, "Testbed Archived Slug Org").await;
    let project = server
        .create_project(&user, &org, "Testbed Archived Slug Project")
        .await;
    let project_slug: &str = project.slug.as_ref();
    create_testbed(&server, &user.token, project_slug, "shared", "named").await;
    let by_slug = create_testbed(&server, &user.token, project_slug, "Slugged", "shared").await;
    post_report_on(&server, &user.token, project_slug, "named", 0).await;
    post_report_on(&server, &user.token, project_slug, "shared", 1).await;
    let resp = server
        .client
        .patch(server.api_url(&format!("/v0/projects/{project_slug}/testbeds/shared")))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&serde_json::json!({ "archived": true }))
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::OK, "PATCH archived");

    for path in ["reports", "thresholds", "runs"] {
        let listed =
            listed_testbeds(&server, &user.token, project_slug, path, "testbed=shared").await;
        assert!(listed.is_empty(), "{path}: {listed:?}");
    }
    for path in ["reports", "thresholds"] {
        let query = "testbed=shared&archived=true";
        let listed = listed_testbeds(&server, &user.token, project_slug, path, query).await;
        assert_eq!(listed, ["Slugged"], "{path}?archived=true");
    }

    let report = post_report_on(&server, &user.token, project_slug, "shared", 2).await;
    assert_eq!(report.testbed.uuid, by_slug.uuid, "POST report");
    assert_eq!(report.testbed.archived, None, "POST report");
}

// An archived testbed found by its name stays hidden: the lists filtered by the name are empty, the
// archived lists show it, and a report on the name brings it back
#[tokio::test]
async fn testbeds_archived_name_owner_is_hidden_then_found() {
    let server = TestServer::new().await;
    let user = server
        .signup("Test User", "testbedarchivedname@example.com")
        .await;
    let org = server.create_org(&user, "Testbed Archived Name Org").await;
    let project = server
        .create_project(&user, &org, "Testbed Archived Name Project")
        .await;
    let project_slug: &str = project.slug.as_ref();
    let by_name = create_testbed(&server, &user.token, project_slug, "shared", "named").await;
    post_report_on(&server, &user.token, project_slug, "named", 0).await;
    let resp = server
        .client
        .patch(server.api_url(&format!("/v0/projects/{project_slug}/testbeds/named")))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&serde_json::json!({ "archived": true }))
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::OK, "PATCH archived");

    for path in ["reports", "thresholds"] {
        let listed =
            listed_testbeds(&server, &user.token, project_slug, path, "testbed=shared").await;
        assert!(listed.is_empty(), "{path}: {listed:?}");
        let query = "testbed=shared&archived=true";
        let listed = listed_testbeds(&server, &user.token, project_slug, path, query).await;
        assert_eq!(listed, ["shared"], "{path}?archived=true");
    }

    let report = post_report_on(&server, &user.token, project_slug, "shared", 1).await;
    assert_eq!(report.testbed.uuid, by_name.uuid, "POST report");
    assert_eq!(report.testbed.archived, None, "POST report");
}

async fn create_testbed(
    server: &TestServer,
    token: &str,
    project_slug: &str,
    name: &str,
    slug: &str,
) -> JsonTestbed {
    let resp = server
        .client
        .post(server.api_url(&format!("/v0/projects/{project_slug}/testbeds")))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(token),
        )
        .json(&serde_json::json!({ "name": name, "slug": slug }))
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::CREATED, "POST testbed {name}");
    resp.json().await.expect("Failed to parse response")
}

/// The testbed at `testbed`, which must be found.
async fn get_testbed(
    server: &TestServer,
    token: &str,
    project_slug: &str,
    testbed: &str,
) -> JsonTestbed {
    let resp = server
        .client
        .get(server.api_url(&format!("/v0/projects/{project_slug}/testbeds/{testbed}")))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(token),
        )
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::OK, "GET testbed {testbed}");
    resp.json().await.expect("Failed to parse response")
}

/// A report on `testbed` that starts `minute` minutes into the day, with a threshold on its measure.
async fn post_report_on(
    server: &TestServer,
    token: &str,
    project_slug: &str,
    testbed: &str,
    minute: u32,
) -> bencher_json::JsonReport {
    let resp = server
        .client
        .post(server.api_url(&format!("/v0/projects/{project_slug}/reports")))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(token),
        )
        .json(&serde_json::json!({
            "branch": "main",
            "testbed": testbed,
            "start_time": format!("2024-01-01T00:{minute:02}:00Z"),
            "end_time": format!("2024-01-01T00:{minute:02}:30Z"),
            "results": ["{\"bench\": {\"latency\": {\"value\": 1.0}}}"],
            "bmf_version": 0,
            "thresholds": {
                "models": { "latency": { "test": "t_test", "upper_boundary": 0.99 } },
            },
        }))
        .send()
        .await
        .expect("Request failed");
    let status = resp.status();
    let text = resp.text().await.expect("Failed to read the response");
    assert_eq!(
        status,
        StatusCode::CREATED,
        "POST report on {testbed}: {text}"
    );
    serde_json::from_str(&text).expect("Failed to parse the report")
}

/// The testbed names of what a project's list at `path` holds with `query`: the testbed of each
/// report, threshold, or run.
async fn listed_testbeds(
    server: &TestServer,
    token: &str,
    project_slug: &str,
    path: &str,
    query: &str,
) -> Vec<String> {
    let (list, pointer) = match path {
        "reports" | "thresholds" => (
            format!("/v0/projects/{project_slug}/{path}"),
            "/testbed/name",
        ),
        _ => (
            format!("/v0/console/projects/{project_slug}/{path}"),
            "/testbeds/0",
        ),
    };
    let resp = server
        .client
        .get(server.api_url(&format!("{list}?{query}")))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(token),
        )
        .send()
        .await
        .expect("Request failed");
    let status = resp.status();
    let text = resp.text().await.expect("Failed to read the response");
    assert_eq!(status, StatusCode::OK, "GET {path}?{query}: {text}");
    let listed: serde_json::Value = serde_json::from_str(&text).expect("Failed to parse the list");
    let items = listed
        .as_array()
        .or_else(|| listed.get("runs").and_then(serde_json::Value::as_array))
        .expect("Not a list");
    items
        .iter()
        .map(|item| {
            item.pointer(pointer)
                .and_then(serde_json::Value::as_str)
                .expect("No testbed")
                .to_owned()
        })
        .collect()
}
