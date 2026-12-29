#![expect(
    clippy::tests_outside_test_module,
    clippy::uninlined_format_args,
    reason = "integration test file"
)]
//! Integration tests for organization CRUD endpoints.

use bencher_api_tests::TestServer;
use bencher_json::{JsonNewOrganization, JsonOrganization, JsonOrganizations, OrganizationUuid};
use bencher_schema::schema;
use diesel::{ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _};
use http::StatusCode;

// GET /v0/organizations - requires auth
#[tokio::test]
async fn organizations_list_requires_auth() {
    let server = TestServer::new().await;

    let resp = server
        .client
        .get(server.api_url("/v0/organizations"))
        .send()
        .await
        .expect("Request failed");

    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
}

// GET /v0/organizations - authenticated user sees their orgs
#[tokio::test]
async fn organizations_list() {
    let server = TestServer::new().await;
    let user = server.signup("Test User", "orglist@example.com").await;

    let resp = server
        .client
        .get(server.api_url("/v0/organizations"))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .send()
        .await
        .expect("Request failed");

    assert_eq!(resp.status(), StatusCode::OK);
    let orgs: JsonOrganizations = resp.json().await.expect("Failed to parse response");
    // User should have their personal org created during signup
    assert!(!orgs.0.is_empty());
}

// POST /v0/organizations - create new org
#[tokio::test]
async fn organizations_create() {
    let server = TestServer::new().await;
    let user = server.signup("Test User", "orgcreate@example.com").await;

    let body = JsonNewOrganization {
        name: "Test Organization".parse().unwrap(),
        slug: Some("test-organization".parse().unwrap()),
    };

    let resp = server
        .client
        .post(server.api_url("/v0/organizations"))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&body)
        .send()
        .await
        .expect("Request failed");

    assert_eq!(resp.status(), StatusCode::CREATED);
    let org: JsonOrganization = resp.json().await.expect("Failed to parse response");
    assert_eq!(org.name.as_ref(), "Test Organization");
}

// POST /v0/organizations - create with auto-generated slug
#[tokio::test]
async fn organizations_create_auto_slug() {
    let server = TestServer::new().await;
    let user = server.signup("Test User", "orgautoslug@example.com").await;

    let body = JsonNewOrganization {
        name: "Auto Slug Org".parse().unwrap(),
        slug: None,
    };

    let resp = server
        .client
        .post(server.api_url("/v0/organizations"))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&body)
        .send()
        .await
        .expect("Request failed");

    assert_eq!(resp.status(), StatusCode::CREATED);
    let org: JsonOrganization = resp.json().await.expect("Failed to parse response");
    // Slug should be auto-generated
    let slug: &str = org.slug.as_ref();
    assert_ne!(slug, "");
}

// GET /v0/organizations/{organization} - view org
#[tokio::test]
async fn organizations_get() {
    let server = TestServer::new().await;
    let user = server.signup("Test User", "orgget@example.com").await;
    let org = server.create_org(&user, "View Org").await;

    let org_slug: &str = org.slug.as_ref();
    let resp = server
        .client
        .get(server.api_url(&format!("/v0/organizations/{}", org_slug)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .send()
        .await
        .expect("Request failed");

    assert_eq!(resp.status(), StatusCode::OK);
    let fetched: JsonOrganization = resp.json().await.expect("Failed to parse response");
    assert_eq!(fetched.uuid, org.uuid);
}

// GET /v0/organizations/{organization} - not found
#[tokio::test]
async fn organizations_get_not_found() {
    let server = TestServer::new().await;
    let user = server.signup("Test User", "orgnotfound@example.com").await;

    let resp = server
        .client
        .get(server.api_url("/v0/organizations/nonexistent-org"))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .send()
        .await
        .expect("Request failed");

    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
}

// PATCH /v0/organizations/{organization} - update org
#[tokio::test]
async fn organizations_update() {
    let server = TestServer::new().await;
    let user = server.signup("Test User", "orgupdate@example.com").await;
    let org = server.create_org(&user, "Update Org").await;

    let body = serde_json::json!({
        "name": "Updated Org Name"
    });

    let org_slug: &str = org.slug.as_ref();
    let resp = server
        .client
        .patch(server.api_url(&format!("/v0/organizations/{}", org_slug)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&body)
        .send()
        .await
        .expect("Request failed");

    assert_eq!(resp.status(), StatusCode::OK);
    let updated: JsonOrganization = resp.json().await.expect("Failed to parse response");
    assert_eq!(updated.name.as_ref(), "Updated Org Name");
}

// PATCH /v0/organizations/{organization} - a key saved though it is not this organization's license
#[cfg(feature = "plus")]
#[tokio::test]
async fn organizations_update_invalid_license() {
    let server = TestServer::new().await;
    let user = server.signup("Test User", "orglicense@example.com").await;
    let licensed = server.create_org(&user, "Licensed Org").await;
    server.license_org(&user, &licensed).await;
    let other_license = view_org(&server, &user, licensed.uuid)
        .await
        .license
        .expect("No license");
    // Free the key, so only the license check stands between it and another organization.
    let (status, body) =
        patch_license(&server, &user, licensed.uuid, serde_json::Value::Null).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let org = server.create_org(&user, "Unlicensed Org").await;

    let (status, body) =
        patch_license(&server, &user, org.uuid, serde_json::json!(other_license)).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert!(view_org(&server, &user, org.uuid).await.license.is_none());
}

// PATCH /v0/organizations/{organization} - a license is saved only when it is valid now
// for this organization: an expired one, one signed by another key, and one in the earlier
// per-metric format are refused and leave the saved license as it was.
#[cfg(feature = "plus")]
#[tokio::test]
async fn organizations_update_refuses_an_invalid_license() {
    use bencher_api_tests::license::{
        DAY, TEST_LICENSE_SERIES, after, sign_earlier_license, sign_foreign_license, sign_license,
    };

    let server = TestServer::new().await;
    let user = server
        .signup("Test User", "orgbadlicense@example.com")
        .await;
    let org = server.create_org(&user, "Bad License Org").await;
    let now = server.now();
    // In its grace, a license is still valid.
    let in_grace = sign_license(
        org.uuid,
        TEST_LICENSE_SERIES,
        after(now, -40 * DAY),
        after(now, -DAY),
    );
    let (status, body) = server.patch_license(&user, &org, &in_grace).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let valid = server.sign_license(&org);
    server.license_org_with(&user, &org, &valid).await;
    assert_eq!(
        view_org(&server, &user, org.uuid).await.license,
        Some(valid.clone())
    );

    let expired = sign_license(
        org.uuid,
        TEST_LICENSE_SERIES,
        after(now, -400 * DAY),
        after(now, -31 * DAY),
    );
    let foreign = sign_foreign_license(org.uuid, TEST_LICENSE_SERIES, now, after(now, 365 * DAY));
    let earlier = sign_earlier_license(org.uuid, now, after(now, 365 * DAY));
    for (license, what) in [
        (expired, "an expired license"),
        (foreign, "a license signed by another key"),
        (earlier, "a license in the earlier format"),
    ] {
        let (status, body) = server.patch_license(&user, &org, &license).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{what}: {body}");
        assert_eq!(
            view_org(&server, &user, org.uuid).await.license,
            Some(valid.clone()),
            "{what}"
        );
    }
}

// DELETE /v0/organizations/{organization} - delete org
#[tokio::test]
async fn organizations_delete() {
    let server = TestServer::new().await;
    let user = server.signup("Test User", "orgdelete@example.com").await;
    let org = server.create_org(&user, "Delete Org").await;

    let org_slug: &str = org.slug.as_ref();
    let resp = server
        .client
        .delete(server.api_url(&format!("/v0/organizations/{}", org_slug)))
        .headers(server.fresh_session(&user))
        .send()
        .await
        .expect("Request failed");

    assert_eq!(resp.status(), StatusCode::NO_CONTENT);

    // Verify org is deleted
    let get_resp = server
        .client
        .get(server.api_url(&format!("/v0/organizations/{}", org_slug)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .send()
        .await
        .expect("Request failed");

    assert_eq!(get_resp.status(), StatusCode::NOT_FOUND);
}

// Soft-delete removes org from list
#[tokio::test]
async fn organizations_soft_delete_not_in_list() {
    let server = TestServer::new().await;
    let user = server.signup("Test User", "orgsoftdel@example.com").await;
    let org = server.create_org(&user, "Soft Delete Org").await;

    // Soft-delete (default)
    let org_slug: &str = org.slug.as_ref();
    let resp = server
        .client
        .delete(server.api_url(&format!("/v0/organizations/{org_slug}")))
        .headers(server.fresh_session(&user))
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);

    // Verify absent from list
    let list_resp = server
        .client
        .get(server.api_url("/v0/organizations"))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .send()
        .await
        .expect("Request failed");
    assert_eq!(list_resp.status(), StatusCode::OK);
    let orgs: JsonOrganizations = list_resp.json().await.expect("Failed to parse response");
    assert!(
        !orgs.0.iter().any(|o| o.uuid == org.uuid),
        "Soft-deleted org should not appear in list"
    );
}

// Soft-delete org cascades to child projects
#[tokio::test]
async fn organizations_soft_delete_cascades_to_projects() {
    let server = TestServer::new().await;
    let user = server.signup("Test User", "orgcascade@example.com").await;
    let org = server.create_org(&user, "Cascade Org").await;
    let project = server.create_project(&user, &org, "Cascade Project").await;

    // Soft-delete the org
    let org_slug: &str = org.slug.as_ref();
    let resp = server
        .client
        .delete(server.api_url(&format!("/v0/organizations/{org_slug}")))
        .headers(server.fresh_session(&user))
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);

    // Verify child project returns 404
    let project_slug: &str = project.slug.as_ref();
    let get_resp = server
        .client
        .get(server.api_url(&format!("/v0/projects/{project_slug}")))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .send()
        .await
        .expect("Request failed");
    assert_eq!(get_resp.status(), StatusCode::NOT_FOUND);
}

// Soft-delete frees slug for reuse
#[tokio::test]
async fn organizations_soft_delete_slug_reuse() {
    let server = TestServer::new().await;
    let user = server.signup("Test User", "orgslugreuse@example.com").await;
    let org = server.create_org(&user, "Slug Reuse Org").await;

    // Soft-delete
    let org_slug: &str = org.slug.as_ref();
    let resp = server
        .client
        .delete(server.api_url(&format!("/v0/organizations/{org_slug}")))
        .headers(server.fresh_session(&user))
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);

    // Create new org with the same slug
    let body = JsonNewOrganization {
        name: "Slug Reuse Org".parse().unwrap(),
        slug: Some(org.slug.clone()),
    };
    let create_resp = server
        .client
        .post(server.api_url("/v0/organizations"))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&body)
        .send()
        .await
        .expect("Request failed");
    assert_eq!(create_resp.status(), StatusCode::CREATED);
}

// Hard delete requires server admin
#[tokio::test]
async fn organizations_hard_delete_requires_admin() {
    let server = TestServer::new().await;
    // First signup is admin
    let _admin = server.signup("Admin", "orghardadm@example.com").await;
    // Second signup is NOT admin
    let user = server
        .signup("Regular User", "orgharduser@example.com")
        .await;
    let org = server.create_org(&user, "Hard Delete Org").await;

    let org_slug: &str = org.slug.as_ref();
    let resp = server
        .client
        .delete(server.api_url(&format!("/v0/organizations/{org_slug}?hard=true")))
        .headers(server.fresh_session(&user))
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);
}

// Admin can hard-delete
#[tokio::test]
async fn organizations_hard_delete_as_admin() {
    let server = TestServer::new().await;
    // First signup is admin
    let admin = server.signup("Admin User", "orghardok@example.com").await;
    let org = server.create_org(&admin, "Admin Hard Del Org").await;

    let org_slug: &str = org.slug.as_ref();
    let resp = server
        .client
        .delete(server.api_url(&format!("/v0/organizations/{org_slug}?hard=true")))
        .headers(server.fresh_session(&admin))
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);

    // Verify truly gone
    let get_resp = server
        .client
        .get(server.api_url(&format!("/v0/organizations/{org_slug}")))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&admin.token),
        )
        .send()
        .await
        .expect("Request failed");
    assert_eq!(get_resp.status(), StatusCode::NOT_FOUND);
}

// GET by UUID returns 404 after soft-delete
#[tokio::test]
async fn organizations_soft_delete_get_by_uuid() {
    let server = TestServer::new().await;
    let user = server.signup("Test User", "orgsduuid@example.com").await;
    let org = server.create_org(&user, "UUID Delete Org").await;

    // Soft-delete
    let org_slug: &str = org.slug.as_ref();
    let resp = server
        .client
        .delete(server.api_url(&format!("/v0/organizations/{org_slug}")))
        .headers(server.fresh_session(&user))
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);

    // GET by UUID should return 404
    let get_resp = server
        .client
        .get(server.api_url(&format!("/v0/organizations/{}", org.uuid)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .send()
        .await
        .expect("Request failed");
    assert_eq!(get_resp.status(), StatusCode::NOT_FOUND);
}

// A soft delete renames the organization and its projects, and it works too when others have the
// slugs that they would take.
#[tokio::test]
async fn organizations_soft_delete_past_taken_slugs() {
    let server = TestServer::new().await;
    let user = server.signup("Test User", "orgsdtaken@example.com").await;
    let other = server.signup("Other User", "orgsdtaker@example.com").await;

    for is_taken in [false, true] {
        let org = server.create_org(&user, "Taken Delete Org").await;
        // The last delete let go of it.
        assert_eq!(org.slug.to_string(), "taken-delete-org");
        let project = server
            .create_project(&user, &org, "Taken Delete Project")
            .await;
        let deleted = format!("deleted-{}", org.uuid);
        if is_taken {
            let taker = server
                .create_org(&other, &deleted.replacen('-', " ", 1))
                .await;
            assert_eq!(taker.slug.to_string(), deleted);
            server
                .create_project(&other, &taker, &format!("deleted {}", project.uuid))
                .await;
        }

        let resp = server
            .client
            .delete(server.api_url(&format!("/v0/organizations/{}", org.slug)))
            .headers(server.fresh_session(&user))
            .send()
            .await
            .expect("Request failed");
        assert_eq!(resp.status(), StatusCode::NO_CONTENT, "taken: {is_taken}");

        let slug = schema::organization::table
            .filter(schema::organization::uuid.eq(org.uuid))
            .select(schema::organization::slug)
            .first::<String>(&mut server.db_conn())
            .expect("Failed to find the deleted organization");
        assert_eq!(slug != deleted, is_taken, "{slug}");
        assert!(slug.starts_with(&deleted), "{slug}");
    }
}

// Second soft-delete returns 404 (idempotent)
#[tokio::test]
async fn organizations_soft_delete_idempotent() {
    let server = TestServer::new().await;
    let user = server
        .signup("Test User", "orgsdidempotent@example.com")
        .await;
    let org = server.create_org(&user, "Idempotent Del Org").await;

    let org_slug: &str = org.slug.as_ref();
    // First delete succeeds
    let resp = server
        .client
        .delete(server.api_url(&format!("/v0/organizations/{org_slug}")))
        .headers(server.fresh_session(&user))
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);

    // Second delete returns 404 (org no longer visible)
    let resp2 = server
        .client
        .delete(server.api_url(&format!("/v0/organizations/{org_slug}")))
        .headers(server.fresh_session(&user))
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp2.status(), StatusCode::NOT_FOUND);
}

// Admin can hard-delete an already soft-deleted org
#[tokio::test]
async fn organizations_hard_delete_soft_deleted_org() {
    let server = TestServer::new().await;
    let admin = server
        .signup("Admin User", "orghardsoftdel@example.com")
        .await;
    let org = server.create_org(&admin, "Hard Soft Del Org").await;

    // Soft-delete first
    let org_slug: &str = org.slug.as_ref();
    let resp = server
        .client
        .delete(server.api_url(&format!("/v0/organizations/{org_slug}")))
        .headers(server.fresh_session(&admin))
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);

    // Hard-delete by UUID (slug is mangled)
    let resp2 = server
        .client
        .delete(server.api_url(&format!("/v0/organizations/{}?hard=true", org.uuid)))
        .headers(server.fresh_session(&admin))
        .send()
        .await
        .expect("Request failed");
    // Hard delete can find soft-deleted entities
    assert_eq!(resp2.status(), StatusCode::NO_CONTENT);
}

// PATCH by UUID returns 404 after soft-delete
#[tokio::test]
async fn organizations_patch_after_soft_delete() {
    let server = TestServer::new().await;
    let user = server.signup("Test User", "orgpatchsd@example.com").await;
    let org = server.create_org(&user, "Patch After SD Org").await;

    // Soft-delete
    let org_slug: &str = org.slug.as_ref();
    let resp = server
        .client
        .delete(server.api_url(&format!("/v0/organizations/{org_slug}")))
        .headers(server.fresh_session(&user))
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);

    // PATCH by UUID should return 404
    let body = serde_json::json!({ "name": "Should Fail" });
    let patch_resp = server
        .client
        .patch(server.api_url(&format!("/v0/organizations/{}", org.uuid)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&body)
        .send()
        .await
        .expect("Request failed");
    assert_eq!(patch_resp.status(), StatusCode::NOT_FOUND);
}

// Admin hard-delete of nonexistent UUID returns 404
#[tokio::test]
async fn organizations_hard_delete_nonexistent() {
    let server = TestServer::new().await;
    let admin = server.signup("Admin User", "orghardne@example.com").await;

    let fake_uuid = OrganizationUuid::new();
    let resp = server
        .client
        .delete(server.api_url(&format!("/v0/organizations/{fake_uuid}?hard=true")))
        .headers(server.fresh_session(&admin))
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
}

// Soft-delete org, verify child resource list endpoints return 404
#[tokio::test]
async fn organizations_soft_delete_cascades_child_resources() {
    let server = TestServer::new().await;
    let user = server.signup("Test User", "orgsdchild@example.com").await;
    let org = server.create_org(&user, "Child Res Org").await;
    let project = server
        .create_project(&user, &org, "Child Res Project")
        .await;
    let project_slug: &str = project.slug.as_ref();

    // Verify project is accessible before delete
    let pre_resp = server
        .client
        .get(server.api_url(&format!("/v0/projects/{project_slug}")))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .send()
        .await
        .expect("Request failed");
    assert_eq!(pre_resp.status(), StatusCode::OK);

    // Soft-delete the org
    let org_slug: &str = org.slug.as_ref();
    let resp = server
        .client
        .delete(server.api_url(&format!("/v0/organizations/{org_slug}")))
        .headers(server.fresh_session(&user))
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);

    // All child resource endpoints under the project should return 404
    let child_endpoints = [
        "branches",
        "testbeds",
        "measures",
        "benchmarks",
        "reports",
        "thresholds",
        "alerts",
        "plots",
    ];
    for endpoint in &child_endpoints {
        let child_resp = server
            .client
            .get(server.api_url(&format!("/v0/projects/{project_slug}/{endpoint}")))
            .header(
                bencher_json::AUTHORIZATION,
                bencher_json::bearer_header(&user.token),
            )
            .send()
            .await
            .expect("Request failed");
        assert_eq!(
            child_resp.status(),
            StatusCode::NOT_FOUND,
            "{endpoint} should return 404 after org soft-delete"
        );
    }
}

#[cfg(feature = "plus")]
#[expect(clippy::expect_used, reason = "test helper patching a license")]
async fn patch_license(
    server: &TestServer,
    user: &bencher_api_tests::TestUser,
    organization: OrganizationUuid,
    license: serde_json::Value,
) -> (StatusCode, String) {
    let resp = server
        .client
        .patch(server.api_url(&format!("/v0/organizations/{organization}")))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&serde_json::json!({ "license": license }))
        .send()
        .await
        .expect("Request failed");
    let status = resp.status();
    (
        status,
        resp.text().await.expect("Failed to read response body"),
    )
}

#[cfg(feature = "plus")]
#[expect(clippy::expect_used, reason = "test helper viewing an organization")]
async fn view_org(
    server: &TestServer,
    user: &bencher_api_tests::TestUser,
    organization: OrganizationUuid,
) -> JsonOrganization {
    let resp = server
        .client
        .get(server.api_url(&format!("/v0/organizations/{organization}")))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::OK, "Failed to view organization");
    resp.json().await.expect("Failed to parse response")
}

// A delete and an update that read an organization before another request deleted it for good find
// it gone.
// Kills a write that touches no row and answers a success or a server error.
#[tokio::test]
async fn organizations_deleted_since_their_read_are_not_found() {
    let server = TestServer::new().await;
    // First signup is admin
    let admin = server.signup("Admin User", "orggone@example.com").await;
    let org = server.create_org(&admin, "Gone Org").await;
    let url = server.api_url(&format!("/v0/organizations/{}", org.uuid));
    let request = |method, url: &str| {
        server
            .client
            .request(method, url)
            .headers(server.fresh_session(&admin))
    };
    let hard = format!("{url}?hard=true");

    let responses = server
        .send_behind_the_writer(vec![
            vec![request(http::Method::DELETE, &hard)],
            vec![
                request(http::Method::DELETE, &hard),
                request(http::Method::DELETE, &url),
                request(http::Method::PATCH, &url).json(&serde_json::json!({ "name": "Renamed" })),
            ],
        ])
        .await;

    let statuses: Vec<_> = responses.iter().map(|(status, _)| *status).collect();
    assert_eq!(
        statuses,
        [
            StatusCode::NO_CONTENT,
            StatusCode::NOT_FOUND,
            StatusCode::NOT_FOUND,
            StatusCode::NOT_FOUND
        ],
        "{responses:?}"
    );
}

// An organization's soft delete goes on past a project that another request deleted for good after
// the soft delete read it.
// Kills a soft delete that stops at a project that is already gone, and keeps the organization.
#[tokio::test]
async fn an_organizations_soft_delete_passes_a_project_deleted_since_its_read() {
    let server = TestServer::new().await;
    // First signup is admin
    let admin = server
        .signup("Admin User", "orgprojectgone@example.com")
        .await;
    let org = server.create_org(&admin, "Project Gone Org").await;
    let project = server.create_project(&admin, &org, "Gone Project").await;
    let delete = |url: String| {
        server
            .client
            .delete(url)
            .headers(server.fresh_session(&admin))
    };

    let responses = server
        .send_behind_the_writer(vec![
            vec![delete(server.api_url(&format!(
                "/v0/projects/{}?hard=true",
                project.uuid
            )))],
            vec![delete(
                server.api_url(&format!("/v0/organizations/{}", org.uuid)),
            )],
        ])
        .await;

    let statuses: Vec<_> = responses.iter().map(|(status, _)| *status).collect();
    assert_eq!(
        statuses,
        [StatusCode::NO_CONTENT, StatusCode::NO_CONTENT],
        "{responses:?}"
    );
}
