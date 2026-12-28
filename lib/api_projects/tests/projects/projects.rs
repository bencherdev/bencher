#![expect(
    clippy::tests_outside_test_module,
    clippy::uninlined_format_args,
    reason = "integration test file"
)]
//! Integration tests for project CRUD endpoints.

use bencher_api_tests::{TestServer, TestUser, helpers::grant_project_role};
use bencher_json::{JsonNewProject, JsonProject, JsonProjects, ParameterFilter, ProjectUuid, Url};
use bencher_rbac::project::Role;
use bencher_schema::schema;
use diesel::{ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _};
use http::StatusCode;

// GET /v0/projects - the list of every project is gone, signed in or not;
// an organization lists its own projects instead
#[tokio::test]
async fn projects_list_is_gone() {
    let server = TestServer::new().await;
    let user = server.signup("Test User", "projlistgone@example.com").await;
    let org = server.create_org(&user, "List Gone Org").await;
    server
        .create_project(&user, &org, "List Gone Project")
        .await;

    for bearer in [None, Some(&user.token)] {
        let mut request = server.client.get(server.api_url("/v0/projects"));
        if let Some(token) = bearer {
            request = request.header(
                bencher_json::AUTHORIZATION,
                bencher_json::bearer_header(token),
            );
        }
        let status = request.send().await.expect("Request failed").status();
        assert_eq!(status, StatusCode::NOT_FOUND, "{bearer:?}");
    }
}

// GET /v0/projects/{project} - get a project
#[tokio::test]
async fn projects_get() {
    let server = TestServer::new().await;
    let user = server.signup("Test User", "projget@example.com").await;
    let org = server.create_org(&user, "Project Org").await;
    let project = server.create_project(&user, &org, "Test Project").await;

    let project_slug: &str = project.slug.as_ref();
    let resp = server
        .client
        .get(server.api_url(&format!("/v0/projects/{}", project_slug)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .send()
        .await
        .expect("Request failed");

    assert_eq!(resp.status(), StatusCode::OK);
    let fetched: JsonProject = resp.json().await.expect("Failed to parse response");
    assert_eq!(fetched.uuid, project.uuid);
}

// GET /v0/projects/{project} - by UUID
#[tokio::test]
async fn projects_get_by_uuid() {
    let server = TestServer::new().await;
    let user = server.signup("Test User", "projuuid@example.com").await;
    let org = server.create_org(&user, "UUID Org").await;
    let project = server.create_project(&user, &org, "UUID Project").await;

    let resp = server
        .client
        .get(server.api_url(&format!("/v0/projects/{}", project.uuid)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .send()
        .await
        .expect("Request failed");

    assert_eq!(resp.status(), StatusCode::OK);
}

// GET /v0/projects/{project} - not found
#[tokio::test]
async fn projects_get_not_found() {
    let server = TestServer::new().await;
    let user = server.signup("Test User", "projnotfound@example.com").await;

    let resp = server
        .client
        .get(server.api_url("/v0/projects/nonexistent-project"))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .send()
        .await
        .expect("Request failed");

    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
}

// PATCH /v0/projects/{project} - update a project
#[tokio::test]
async fn projects_update() {
    let server = TestServer::new().await;
    let user = server.signup("Test User", "projupdate@example.com").await;
    let org = server.create_org(&user, "Update Org").await;
    let project = server.create_project(&user, &org, "Update Project").await;

    let body = serde_json::json!({
        "name": "Updated Project Name"
    });

    let project_slug: &str = project.slug.as_ref();
    let resp = server
        .client
        .patch(server.api_url(&format!("/v0/projects/{}", project_slug)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&body)
        .send()
        .await
        .expect("Request failed");

    assert_eq!(resp.status(), StatusCode::OK);
    let updated: JsonProject = resp.json().await.expect("Failed to parse response");
    assert_eq!(updated.name.as_ref(), "Updated Project Name");
}

// PATCH /v0/projects/{project} - update URL
#[tokio::test]
async fn projects_update_url() {
    let server = TestServer::new().await;
    let user = server.signup("Test User", "projurlupd@example.com").await;
    let org = server.create_org(&user, "URL Update Org").await;
    let project = server
        .create_project(&user, &org, "URL Update Project")
        .await;

    let body = serde_json::json!({
        "url": "https://github.com/updated/project"
    });

    let project_slug: &str = project.slug.as_ref();
    let resp = server
        .client
        .patch(server.api_url(&format!("/v0/projects/{}", project_slug)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&body)
        .send()
        .await
        .expect("Request failed");

    assert_eq!(resp.status(), StatusCode::OK);
}

// PATCH /v0/projects/{project} - a URL that is not http or https fails
#[tokio::test]
async fn projects_update_non_web_url() {
    let server = TestServer::new().await;
    let user = server
        .signup("Test User", "projurlbadupd@example.com")
        .await;
    let org = server.create_org(&user, "Bad URL Update Org").await;
    let project = server
        .create_project(&user, &org, "Bad URL Update Project")
        .await;

    let body = serde_json::json!({
        "url": "javascript:alert(document.domain)"
    });

    let project_slug: &str = project.slug.as_ref();
    let resp = server
        .client
        .patch(server.api_url(&format!("/v0/projects/{}", project_slug)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&body)
        .send()
        .await
        .expect("Request failed");

    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
}

// PATCH /v0/projects/{project} - a URL longer than the maximum fails and leaves the project as it was
#[tokio::test]
async fn projects_update_url_too_long() {
    let server = TestServer::new().await;
    let user = server
        .signup("Test User", "projurllongupd@example.com")
        .await;
    let org = server.create_org(&user, "Long URL Update Org").await;
    let project = server
        .create_project(&user, &org, "Long URL Update Project")
        .await;

    let project_url = server.api_url(&format!("/v0/projects/{}", project.uuid));
    let prefix = "https://example.com/";
    let longest = format!("{prefix}{}", "a".repeat(Url::MAX_LEN - prefix.len()));
    for (url, status) in [
        (longest.clone(), StatusCode::OK),
        (format!("{longest}a"), StatusCode::BAD_REQUEST),
    ] {
        let resp = server
            .client
            .patch(&project_url)
            .header(
                bencher_json::AUTHORIZATION,
                bencher_json::bearer_header(&user.token),
            )
            .json(&serde_json::json!({ "url": url }))
            .send()
            .await
            .expect("Request failed");
        assert_eq!(resp.status(), status, "{} bytes", url.len());

        let resp = server
            .client
            .get(&project_url)
            .header(
                bencher_json::AUTHORIZATION,
                bencher_json::bearer_header(&user.token),
            )
            .send()
            .await
            .expect("Request failed");
        assert_eq!(resp.status(), StatusCode::OK);
        let fetched: JsonProject = resp.json().await.expect("Failed to parse response");
        assert_eq!(fetched.url.map(String::from), Some(longest.clone()));
    }
}

// A URL stored before http and https were required still reads and does not block other updates
#[tokio::test]
async fn projects_stored_non_web_url() {
    use bencher_schema::schema;
    use diesel::{ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _};

    const STORED_URL: &str = "javascript:alert(document.domain)";

    let server = TestServer::new().await;
    let user = server
        .signup("Test User", "projurlstored@example.com")
        .await;
    let org = server.create_org(&user, "Stored URL Org").await;
    let project = server
        .create_project(&user, &org, "Stored URL Project")
        .await;

    let project_slug: &str = project.slug.as_ref();
    let mut conn = server.db_conn();
    diesel::update(schema::project::table.filter(schema::project::slug.eq(project_slug)))
        .set(schema::project::url.eq(STORED_URL))
        .execute(&mut conn)
        .expect("Failed to store URL");

    let resp = server
        .client
        .get(server.api_url(&format!("/v0/projects/{}", project_slug)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::OK);
    let fetched: JsonProject = resp.json().await.expect("Failed to parse response");
    assert_eq!(fetched.url.as_ref().map(AsRef::as_ref), Some(STORED_URL));

    let body = serde_json::json!({
        "name": "Renamed Stored URL Project"
    });
    let resp = server
        .client
        .patch(server.api_url(&format!("/v0/projects/{}", project_slug)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&body)
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::OK);
}

// DELETE /v0/projects/{project} - delete a project
#[tokio::test]
async fn projects_delete() {
    let server = TestServer::new().await;
    let user = server.signup("Test User", "projdelete@example.com").await;
    let org = server.create_org(&user, "Delete Org").await;
    let project = server.create_project(&user, &org, "Delete Project").await;

    let project_slug: &str = project.slug.as_ref();
    let resp = server
        .client
        .delete(server.api_url(&format!("/v0/projects/{}", project_slug)))
        .headers(server.fresh_session(&user))
        .send()
        .await
        .expect("Request failed");

    assert_eq!(resp.status(), StatusCode::NO_CONTENT);

    // Verify project is deleted
    let get_resp = server
        .client
        .get(server.api_url(&format!("/v0/projects/{}", project_slug)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .send()
        .await
        .expect("Request failed");

    assert_eq!(get_resp.status(), StatusCode::NOT_FOUND);
}

// DELETE /v0/projects/{project} - deleting a project takes the Maintainer role: a Developer is
// refused, though a Developer still deletes the project's branches, and a Maintainer who does not
// lead the organization deletes it
#[tokio::test]
async fn projects_delete_takes_the_maintainer_role() {
    let server = TestServer::new().await;
    // The first signup is the server admin, who holds every role.
    let _admin = server.signup("Admin", "projdelroleadmin@example.com").await;
    let owner = server.signup("Owner", "projdelroleowner@example.com").await;
    let developer = server
        .signup("Developer", "projdelroledev@example.com")
        .await;
    let maintainer = server
        .signup("Maintainer", "projdelrolemaint@example.com")
        .await;
    let org = server.create_org(&owner, "Delete Role Org").await;
    let project = server
        .create_project(&owner, &org, "Delete Role Project")
        .await;
    let project_slug: &str = project.slug.as_ref();
    grant_project_role(&server, &developer, project_slug, Role::Developer);
    grant_project_role(&server, &maintainer, project_slug, Role::Maintainer);

    let resp = server
        .client
        .post(server.api_url(&format!("/v0/projects/{project_slug}/branches")))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&owner.token),
        )
        .json(&serde_json::json!({ "name": "feature", "slug": "feature" }))
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::CREATED);

    let delete = async |path: String, token: &str| {
        server
            .client
            .delete(server.api_url(&path))
            .header(
                bencher_json::AUTHORIZATION,
                bencher_json::bearer_header(token),
            )
            .send()
            .await
            .expect("Request failed")
            .status()
    };
    assert_eq!(
        delete(
            format!("/v0/projects/{project_slug}/branches/feature"),
            &developer.token
        )
        .await,
        StatusCode::NO_CONTENT
    );
    let delete_project = async |user: &TestUser| {
        server
            .client
            .delete(server.api_url(&format!("/v0/projects/{project_slug}")))
            .headers(server.fresh_session(user))
            .send()
            .await
            .expect("Request failed")
            .status()
    };
    assert_eq!(delete_project(&developer).await, StatusCode::FORBIDDEN);
    assert_eq!(delete_project(&maintainer).await, StatusCode::NO_CONTENT);
}

// Soft-delete removes project from list
#[tokio::test]
async fn projects_soft_delete_not_in_list() {
    let server = TestServer::new().await;
    let user = server.signup("Test User", "projsoftdel@example.com").await;
    let org = server.create_org(&user, "Soft Delete Org").await;
    let project = server
        .create_project(&user, &org, "Soft Delete Project")
        .await;

    // Soft-delete (default)
    let project_slug: &str = project.slug.as_ref();
    let resp = server
        .client
        .delete(server.api_url(&format!("/v0/projects/{project_slug}")))
        .headers(server.fresh_session(&user))
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);

    // Verify absent from list
    let org_slug: &str = org.slug.as_ref();
    let list_resp = server
        .client
        .get(server.api_url(&format!("/v0/organizations/{org_slug}/projects")))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .send()
        .await
        .expect("Request failed");
    assert_eq!(list_resp.status(), StatusCode::OK);
    let projects: JsonProjects = list_resp.json().await.expect("Failed to parse response");
    assert!(
        !projects.0.iter().any(|p| p.uuid == project.uuid),
        "Soft-deleted project should not appear in list"
    );
}

// Soft-delete frees slug for reuse
#[tokio::test]
async fn projects_soft_delete_slug_reuse() {
    let server = TestServer::new().await;
    let user = server
        .signup("Test User", "projslugreuse@example.com")
        .await;
    let org = server.create_org(&user, "Slug Reuse Org").await;
    let project = server
        .create_project(&user, &org, "Slug Reuse Project")
        .await;

    // Soft-delete
    let project_slug: &str = project.slug.as_ref();
    let resp = server
        .client
        .delete(server.api_url(&format!("/v0/projects/{project_slug}")))
        .headers(server.fresh_session(&user))
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);

    // Create new project with the same slug
    let body = JsonNewProject {
        name: "Slug Reuse Project".parse().unwrap(),
        slug: Some(project.slug.clone()),
        url: None,
        visibility: None,
    };
    let org_slug: &str = org.slug.as_ref();
    let create_resp = server
        .client
        .post(server.api_url(&format!("/v0/organizations/{org_slug}/projects")))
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
async fn projects_hard_delete_requires_admin() {
    let server = TestServer::new().await;
    // First signup is admin
    let _admin = server.signup("Admin", "projhardadm@example.com").await;
    // Second signup is NOT admin
    let user = server
        .signup("Regular User", "projharduser@example.com")
        .await;
    let org = server.create_org(&user, "Hard Delete Org").await;
    let project = server
        .create_project(&user, &org, "Hard Delete Project")
        .await;

    let project_slug: &str = project.slug.as_ref();
    let resp = server
        .client
        .delete(server.api_url(&format!("/v0/projects/{project_slug}?hard=true")))
        .headers(server.fresh_session(&user))
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);
}

// Admin can hard-delete
#[tokio::test]
async fn projects_hard_delete_as_admin() {
    let server = TestServer::new().await;
    // First signup is admin
    let admin = server.signup("Admin User", "projhardok@example.com").await;
    let org = server.create_org(&admin, "Admin Hard Del Org").await;
    let project = server
        .create_project(&admin, &org, "Admin Hard Del Project")
        .await;

    let project_slug: &str = project.slug.as_ref();
    let resp = server
        .client
        .delete(server.api_url(&format!("/v0/projects/{project_slug}?hard=true")))
        .headers(server.fresh_session(&admin))
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);

    // Verify truly gone
    let get_resp = server
        .client
        .get(server.api_url(&format!("/v0/projects/{project_slug}")))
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
async fn projects_soft_delete_get_by_uuid() {
    let server = TestServer::new().await;
    let user = server.signup("Test User", "projsduuid@example.com").await;
    let org = server.create_org(&user, "UUID Del Org").await;
    let project = server.create_project(&user, &org, "UUID Del Project").await;

    // Soft-delete
    let project_slug: &str = project.slug.as_ref();
    let resp = server
        .client
        .delete(server.api_url(&format!("/v0/projects/{project_slug}")))
        .headers(server.fresh_session(&user))
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);

    // GET by UUID should return 404
    let get_resp = server
        .client
        .get(server.api_url(&format!("/v0/projects/{}", project.uuid)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .send()
        .await
        .expect("Request failed");
    assert_eq!(get_resp.status(), StatusCode::NOT_FOUND);
}

// A soft delete renames the project, and it works too when another project has the slug that it
// would take.
#[tokio::test]
async fn projects_soft_delete_past_a_taken_slug() {
    let server = TestServer::new().await;
    let user = server.signup("Test User", "projsdtaken@example.com").await;
    let org = server.create_org(&user, "Taken Del Org").await;
    let other = server.signup("Other User", "projsdtaker@example.com").await;
    let other_org = server.create_org(&other, "Taker Org").await;

    for is_taken in [false, true] {
        let project = server
            .create_project(&user, &org, "Taken Del Project")
            .await;
        // The last delete let go of it.
        assert_eq!(project.slug.to_string(), "taken-del-project");
        let deleted = format!("deleted-{}", project.uuid);
        if is_taken {
            let taker = server
                .create_project(&other, &other_org, &deleted.replacen('-', " ", 1))
                .await;
            assert_eq!(taker.slug.to_string(), deleted);
        }

        let resp = server
            .client
            .delete(server.api_url(&format!("/v0/projects/{}", project.slug)))
            .headers(server.fresh_session(&user))
            .send()
            .await
            .expect("Request failed");
        assert_eq!(resp.status(), StatusCode::NO_CONTENT, "taken: {is_taken}");

        let slug = schema::project::table
            .filter(schema::project::uuid.eq(project.uuid))
            .select(schema::project::slug)
            .first::<String>(&mut server.db_conn())
            .expect("Failed to find the deleted project");
        assert_eq!(slug != deleted, is_taken, "{slug}");
        assert!(slug.starts_with(&deleted), "{slug}");
    }
}

// Second soft-delete returns 404 (idempotent)
#[tokio::test]
async fn projects_soft_delete_idempotent() {
    let server = TestServer::new().await;
    let user = server
        .signup("Test User", "projsdidempotent@example.com")
        .await;
    let org = server.create_org(&user, "Idempotent Del Org").await;
    let project = server
        .create_project(&user, &org, "Idempotent Del Project")
        .await;

    let project_slug: &str = project.slug.as_ref();
    // First delete succeeds
    let resp = server
        .client
        .delete(server.api_url(&format!("/v0/projects/{project_slug}")))
        .headers(server.fresh_session(&user))
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);

    // Second delete returns 404 (project no longer visible)
    let resp2 = server
        .client
        .delete(server.api_url(&format!("/v0/projects/{project_slug}")))
        .headers(server.fresh_session(&user))
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp2.status(), StatusCode::NOT_FOUND);
}

// Admin can hard-delete an already soft-deleted project
#[tokio::test]
async fn projects_hard_delete_soft_deleted_project() {
    let server = TestServer::new().await;
    let admin = server
        .signup("Admin User", "projhardsoftdel@example.com")
        .await;
    let org = server.create_org(&admin, "Hard Soft Del Org").await;
    let project = server
        .create_project(&admin, &org, "Hard Soft Del Project")
        .await;

    // Soft-delete first
    let project_slug: &str = project.slug.as_ref();
    let resp = server
        .client
        .delete(server.api_url(&format!("/v0/projects/{project_slug}")))
        .headers(server.fresh_session(&admin))
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);

    // Hard-delete by UUID (slug is mangled)
    let resp2 = server
        .client
        .delete(server.api_url(&format!("/v0/projects/{}?hard=true", project.uuid)))
        .headers(server.fresh_session(&admin))
        .send()
        .await
        .expect("Request failed");
    // Hard delete can find soft-deleted entities
    assert_eq!(resp2.status(), StatusCode::NO_CONTENT);
}

// PATCH by UUID returns 404 after soft-delete
#[tokio::test]
async fn projects_patch_after_soft_delete() {
    let server = TestServer::new().await;
    let user = server.signup("Test User", "projpatchsd@example.com").await;
    let org = server.create_org(&user, "Patch After SD Org").await;
    let project = server
        .create_project(&user, &org, "Patch After SD Project")
        .await;

    // Soft-delete
    let project_slug: &str = project.slug.as_ref();
    let resp = server
        .client
        .delete(server.api_url(&format!("/v0/projects/{project_slug}")))
        .headers(server.fresh_session(&user))
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);

    // PATCH by UUID should return 404
    let body = serde_json::json!({ "name": "Should Fail" });
    let patch_resp = server
        .client
        .patch(server.api_url(&format!("/v0/projects/{}", project.uuid)))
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
async fn projects_hard_delete_nonexistent() {
    let server = TestServer::new().await;
    let admin = server.signup("Admin User", "projhardne@example.com").await;

    let fake_uuid = ProjectUuid::new();
    let resp = server
        .client
        .delete(server.api_url(&format!("/v0/projects/{fake_uuid}?hard=true")))
        .headers(server.fresh_session(&admin))
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn non_member_patch_public_project_returns_403() {
    let server = TestServer::new().await;
    let owner = server
        .signup("Owner", "projpatchpubowner@example.com")
        .await;
    let outsider = server
        .signup("Outsider", "projpatchpubother@example.com")
        .await;
    let org = server.create_org(&owner, "Patch Pub Org").await;
    let project = server
        .create_project(&owner, &org, "Patch Pub Project")
        .await;

    let project_slug: &str = project.slug.as_ref();
    let body = serde_json::json!({ "name": "Hijacked" });
    let resp = server
        .client
        .patch(server.api_url(&format!("/v0/projects/{project_slug}")))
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

#[cfg(feature = "plus")]
#[tokio::test]
async fn non_member_patch_private_project_returns_404() {
    use bencher_json::project::Visibility;
    use bencher_schema::schema;
    use diesel::{ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _};

    let server = TestServer::new().await;
    let owner = server
        .signup("Owner", "projpatchprivowner@example.com")
        .await;
    let outsider = server
        .signup("Outsider", "projpatchprivother@example.com")
        .await;
    let org = server.create_org(&owner, "Patch Priv Org").await;
    let project = server
        .create_project(&owner, &org, "Patch Priv Project")
        .await;

    {
        let mut conn = server.db_conn();
        diesel::update(schema::project::table.filter(schema::project::uuid.eq(project.uuid)))
            .set(schema::project::visibility.eq(Visibility::Private))
            .execute(&mut conn)
            .expect("Failed to update project visibility");
    }

    let project_slug: &str = project.slug.as_ref();
    let body = serde_json::json!({ "name": "Hijacked" });
    let resp = server
        .client
        .patch(server.api_url(&format!("/v0/projects/{project_slug}")))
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

// Soft-delete project, verify child resource endpoints return 404
#[tokio::test]
async fn projects_soft_delete_endpoints_inaccessible() {
    let server = TestServer::new().await;
    let user = server.signup("Test User", "projsdchild@example.com").await;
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

    // Soft-delete the project
    let resp = server
        .client
        .delete(server.api_url(&format!("/v0/projects/{project_slug}")))
        .headers(server.fresh_session(&user))
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);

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
            "{endpoint} should return 404 after project soft-delete"
        );
    }
}

// Plot dimensions seeded directly in the DB for the plot PATCH test.
struct PlotDimensions {
    branch1: bencher_json::BranchUuid,
    branch2: bencher_json::BranchUuid,
    testbed: bencher_json::TestbedUuid,
    benchmark: bencher_json::BenchmarkUuid,
    measure: bencher_json::MeasureUuid,
}

#[expect(clippy::expect_used, reason = "test helper seeding plot dimensions")]
fn seed_plot_dimensions(server: &TestServer, project_id: i32) -> PlotDimensions {
    use bencher_api_tests::helpers::{base_timestamp, create_empty_variant};
    use bencher_json::{BenchmarkUuid, BranchUuid, MeasureUuid, TestbedUuid};
    use bencher_schema::schema;
    use diesel::{ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _};

    let now = base_timestamp();
    let branch1 = BranchUuid::new();
    let branch2 = BranchUuid::new();
    let testbed = TestbedUuid::new();
    let benchmark = BenchmarkUuid::new();
    let measure = MeasureUuid::new();

    let mut conn = server.db_conn();
    for (uuid, name) in [(&branch1, "branch-one"), (&branch2, "branch-two")] {
        diesel::insert_into(schema::branch::table)
            .values((
                schema::branch::uuid.eq(uuid),
                schema::branch::project_id.eq(project_id),
                schema::branch::name.eq(name),
                schema::branch::slug.eq(&format!("{name}-{uuid}")),
                schema::branch::created.eq(&now),
                schema::branch::modified.eq(&now),
            ))
            .execute(&mut conn)
            .expect("Failed to insert branch");
    }
    diesel::insert_into(schema::testbed::table)
        .values((
            schema::testbed::uuid.eq(&testbed),
            schema::testbed::project_id.eq(project_id),
            schema::testbed::name.eq("testbed-one"),
            schema::testbed::slug.eq(&format!("testbed-one-{testbed}")),
            schema::testbed::created.eq(&now),
            schema::testbed::modified.eq(&now),
        ))
        .execute(&mut conn)
        .expect("Failed to insert testbed");
    diesel::insert_into(schema::benchmark::table)
        .values((
            schema::benchmark::uuid.eq(&benchmark),
            schema::benchmark::project_id.eq(project_id),
            schema::benchmark::name.eq("benchmark-one"),
            schema::benchmark::slug.eq(&format!("benchmark-one-{benchmark}")),
            schema::benchmark::created.eq(&now),
            schema::benchmark::modified.eq(&now),
        ))
        .execute(&mut conn)
        .expect("Failed to insert benchmark");
    let benchmark_id: i32 = schema::benchmark::table
        .filter(schema::benchmark::uuid.eq(&benchmark))
        .select(schema::benchmark::id)
        .first(&mut conn)
        .expect("Failed to get benchmark ID");
    create_empty_variant(&mut conn, benchmark_id);
    diesel::insert_into(schema::measure::table)
        .values((
            schema::measure::uuid.eq(&measure),
            schema::measure::project_id.eq(project_id),
            schema::measure::name.eq("latency"),
            schema::measure::slug.eq(&format!("latency-{measure}")),
            schema::measure::units.eq("nanoseconds"),
            schema::measure::scale.eq("[]"),
            schema::measure::created.eq(&now),
            schema::measure::modified.eq(&now),
        ))
        .execute(&mut conn)
        .expect("Failed to insert measure");

    PlotDimensions {
        branch1,
        branch2,
        testbed,
        benchmark,
        measure,
    }
}

// PATCH /v0/projects/{project}/plots/{plot} - full update (flags, x-axis, components)
#[tokio::test]
async fn plot_patch_updates_full_config() {
    use bencher_api_tests::helpers::get_project_id;
    use bencher_json::{JsonPlot, project::plot::XAxis};

    let server = TestServer::new().await;
    let user = server.signup("Plot User", "plotpatch@example.com").await;
    let org = server.create_org(&user, "Plot Org").await;
    let project = server.create_project(&user, &org, "Plot Project").await;
    let project_slug: &str = project.slug.as_ref();
    let project_id = get_project_id(&server, project_slug);

    let PlotDimensions {
        branch1,
        branch2,
        testbed,
        benchmark,
        measure,
    } = seed_plot_dimensions(&server, project_id);

    // Create the plot via the API.
    let new_plot = serde_json::json!({
        "lower_value": true,
        "upper_value": true,
        "lower_boundary": false,
        "upper_boundary": false,
        "x_axis": "date_time",
        "window": 2_592_000,
        "branches": [branch1.to_string()],
        "testbeds": [testbed.to_string()],
        "benchmarks": [benchmark.to_string()],
        "measures": [measure.to_string()],
    });
    let created: JsonPlot = server
        .client
        .post(server.api_url(&format!("/v0/projects/{project_slug}/plots")))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&new_plot)
        .send()
        .await
        .expect("Request failed")
        .json()
        .await
        .expect("Failed to parse created plot");
    assert_eq!(created.branches, vec![branch1]);
    assert!(created.lower_value);
    assert!(matches!(created.x_axis, XAxis::DateTime));

    // PATCH: flip a flag, switch the x-axis, and replace the branches.
    let patch = serde_json::json!({
        "lower_value": false,
        "x_axis": "version",
        "branches": [branch1.to_string(), branch2.to_string()],
    });
    let resp = server
        .client
        .patch(server.api_url(&format!(
            "/v0/projects/{project_slug}/plots/{}",
            created.uuid
        )))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&patch)
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::OK);
    let updated: JsonPlot = resp.json().await.expect("Failed to parse updated plot");

    // Provided fields changed.
    assert!(!updated.lower_value);
    assert!(matches!(updated.x_axis, XAxis::Version));
    assert_eq!(updated.branches, vec![branch1, branch2]);
    // Omitted fields left unchanged.
    assert!(updated.upper_value);
    assert_eq!(updated.testbeds, vec![testbed]);
    assert_eq!(updated.benchmarks, vec![benchmark]);
    assert_eq!(updated.measures, vec![measure]);
}

// PATCH referencing a component that does not belong to the project is rejected.
#[tokio::test]
async fn plot_patch_rejects_unknown_component() {
    use bencher_api_tests::helpers::get_project_id;
    use bencher_json::{BranchUuid, JsonPlot};

    let server = TestServer::new().await;
    let user = server
        .signup("Plot User 404", "plotpatch404@example.com")
        .await;
    let org = server.create_org(&user, "Plot Org 404").await;
    let project = server.create_project(&user, &org, "Plot Project 404").await;
    let project_slug: &str = project.slug.as_ref();
    let project_id = get_project_id(&server, project_slug);

    let dims = seed_plot_dimensions(&server, project_id);
    let new_plot = serde_json::json!({
        "lower_value": true,
        "upper_value": true,
        "lower_boundary": false,
        "upper_boundary": false,
        "x_axis": "date_time",
        "window": 2_592_000,
        "branches": [dims.branch1.to_string()],
        "testbeds": [dims.testbed.to_string()],
        "benchmarks": [dims.benchmark.to_string()],
        "measures": [dims.measure.to_string()],
    });
    let created: JsonPlot = server
        .client
        .post(server.api_url(&format!("/v0/projects/{project_slug}/plots")))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&new_plot)
        .send()
        .await
        .expect("Request failed")
        .json()
        .await
        .expect("Failed to parse created plot");

    // A branch UUID that was never created in this project must be rejected
    // rather than silently referenced or returning a 500.
    let unknown = BranchUuid::new();
    let patch = serde_json::json!({ "branches": [unknown.to_string()] });
    let resp = server
        .client
        .patch(server.api_url(&format!(
            "/v0/projects/{project_slug}/plots/{}",
            created.uuid
        )))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&patch)
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
}

// POST a plot via the API and parse the response.
#[expect(clippy::expect_used, reason = "test helper creating a plot")]
async fn post_plot(
    server: &TestServer,
    user: &TestUser,
    project_slug: &str,
    new_plot: &serde_json::Value,
) -> bencher_json::JsonPlot {
    server
        .client
        .post(server.api_url(&format!("/v0/projects/{project_slug}/plots")))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(new_plot)
        .send()
        .await
        .expect("Request failed")
        .json()
        .await
        .expect("Failed to parse created plot")
}

// PATCH a plot via the API, assert success, and parse the response.
#[expect(clippy::expect_used, reason = "test helper patching a plot")]
async fn patch_plot(
    server: &TestServer,
    user: &TestUser,
    project_slug: &str,
    plot: bencher_json::PlotUuid,
    patch: &serde_json::Value,
) -> bencher_json::JsonPlot {
    let resp = server
        .client
        .patch(server.api_url(&format!("/v0/projects/{project_slug}/plots/{plot}")))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(patch)
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::OK, "Failed to update plot");
    resp.json().await.expect("Failed to parse updated plot")
}

// PATCH with `"title": null` (the `Null` variant) clears the title while
// still applying the other provided fields.
#[tokio::test]
async fn plot_patch_null_title_clears_it() {
    use bencher_api_tests::helpers::get_project_id;

    let server = TestServer::new().await;
    let user = server
        .signup("Plot User Null", "plotpatchnull@example.com")
        .await;
    let org = server.create_org(&user, "Plot Org Null").await;
    let project = server
        .create_project(&user, &org, "Plot Project Null")
        .await;
    let project_slug: &str = project.slug.as_ref();
    let project_id = get_project_id(&server, project_slug);

    let dims = seed_plot_dimensions(&server, project_id);
    let created = post_plot(
        &server,
        &user,
        project_slug,
        &serde_json::json!({
            "title": "My Titled Plot",
            "lower_value": true,
            "upper_value": true,
            "lower_boundary": false,
            "upper_boundary": false,
            "x_axis": "date_time",
            "window": 2_592_000,
            "branches": [dims.branch1.to_string()],
            "testbeds": [dims.testbed.to_string()],
            "benchmarks": [dims.benchmark.to_string()],
            "measures": [dims.measure.to_string()],
        }),
    )
    .await;
    assert!(created.title.is_some());

    // Clear the title and flip a flag in the same PATCH.
    let patch = serde_json::json!({ "title": null, "upper_boundary": true });
    let updated = patch_plot(&server, &user, project_slug, created.uuid, &patch).await;

    assert!(updated.title.is_none());
    assert!(updated.upper_boundary);
    // Everything else is unchanged.
    assert!(updated.lower_value);
    assert_eq!(updated.branches, vec![dims.branch1]);
}

// PATCH with both `index` (rank move) and a component list applies both.
#[tokio::test]
async fn plot_patch_index_and_components() {
    use bencher_api_tests::helpers::get_project_id;
    use bencher_json::JsonPlots;

    let server = TestServer::new().await;
    let user = server
        .signup("Plot User Index", "plotpatchindex@example.com")
        .await;
    let org = server.create_org(&user, "Plot Org Index").await;
    let project = server
        .create_project(&user, &org, "Plot Project Index")
        .await;
    let project_slug: &str = project.slug.as_ref();
    let project_id = get_project_id(&server, project_slug);

    let dims = seed_plot_dimensions(&server, project_id);
    let base_plot = |index: u8| {
        serde_json::json!({
            "index": index,
            "lower_value": true,
            "upper_value": true,
            "lower_boundary": false,
            "upper_boundary": false,
            "x_axis": "date_time",
            "window": 2_592_000,
            "branches": [dims.branch1.to_string()],
            "testbeds": [dims.testbed.to_string()],
            "benchmarks": [dims.benchmark.to_string()],
            "measures": [dims.measure.to_string()],
        })
    };
    let first = post_plot(&server, &user, project_slug, &base_plot(0)).await;
    let second = post_plot(&server, &user, project_slug, &base_plot(1)).await;

    // Move the second plot to the front and replace its branches.
    let patch = serde_json::json!({
        "index": 0,
        "branches": [dims.branch2.to_string()],
    });
    let updated = patch_plot(&server, &user, project_slug, second.uuid, &patch).await;
    assert_eq!(updated.branches, vec![dims.branch2]);

    // The plots list (rank order) now has the patched plot first.
    let plots: JsonPlots = server
        .client
        .get(server.api_url(&format!("/v0/projects/{project_slug}/plots")))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .send()
        .await
        .expect("Request failed")
        .json()
        .await
        .expect("Failed to parse plots");
    let uuids: Vec<_> = plots.0.iter().map(|plot| plot.uuid).collect();
    assert_eq!(uuids, vec![second.uuid, first.uuid]);
}

// Empty component lists are rejected on both POST and PATCH:
// a plot missing any dimension would never render anything.
#[tokio::test]
async fn plot_rejects_empty_component_list() {
    use bencher_api_tests::helpers::get_project_id;

    let server = TestServer::new().await;
    let user = server
        .signup("Plot User Empty", "plotpatchempty@example.com")
        .await;
    let org = server.create_org(&user, "Plot Org Empty").await;
    let project = server
        .create_project(&user, &org, "Plot Project Empty")
        .await;
    let project_slug: &str = project.slug.as_ref();
    let project_id = get_project_id(&server, project_slug);

    let dims = seed_plot_dimensions(&server, project_id);

    // POST with an empty branch list is rejected.
    let empty_branches = serde_json::json!({
        "lower_value": true,
        "upper_value": true,
        "lower_boundary": false,
        "upper_boundary": false,
        "x_axis": "date_time",
        "window": 2_592_000,
        "branches": [],
        "testbeds": [dims.testbed.to_string()],
        "benchmarks": [dims.benchmark.to_string()],
        "measures": [dims.measure.to_string()],
    });
    let resp = server
        .client
        .post(server.api_url(&format!("/v0/projects/{project_slug}/plots")))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&empty_branches)
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);

    // Create a valid plot, then PATCH with an empty measure list is rejected.
    let created = post_plot(
        &server,
        &user,
        project_slug,
        &serde_json::json!({
            "lower_value": true,
            "upper_value": true,
            "lower_boundary": false,
            "upper_boundary": false,
            "x_axis": "date_time",
            "window": 2_592_000,
            "branches": [dims.branch1.to_string()],
            "testbeds": [dims.testbed.to_string()],
            "benchmarks": [dims.benchmark.to_string()],
            "measures": [dims.measure.to_string()],
        }),
    )
    .await;
    let patch = serde_json::json!({ "measures": [] });
    let resp = server
        .client
        .patch(server.api_url(&format!(
            "/v0/projects/{project_slug}/plots/{}",
            created.uuid
        )))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&patch)
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
}

// Duplicate UUIDs in a component list collapse to one entry instead of
// failing with a conflict on the `(plot_id, component_id)` primary key.
#[tokio::test]
async fn plot_component_lists_dedupe() {
    use bencher_api_tests::helpers::get_project_id;

    let server = TestServer::new().await;
    let user = server
        .signup("Plot User Dupe", "plotpatchdupe@example.com")
        .await;
    let org = server.create_org(&user, "Plot Org Dupe").await;
    let project = server
        .create_project(&user, &org, "Plot Project Dupe")
        .await;
    let project_slug: &str = project.slug.as_ref();
    let project_id = get_project_id(&server, project_slug);

    let dims = seed_plot_dimensions(&server, project_id);
    // POST with a duplicated branch dedupes on create.
    let created = post_plot(
        &server,
        &user,
        project_slug,
        &serde_json::json!({
            "lower_value": true,
            "upper_value": true,
            "lower_boundary": false,
            "upper_boundary": false,
            "x_axis": "date_time",
            "window": 2_592_000,
            "branches": [dims.branch1.to_string(), dims.branch1.to_string()],
            "testbeds": [dims.testbed.to_string()],
            "benchmarks": [dims.benchmark.to_string()],
            "measures": [dims.measure.to_string()],
        }),
    )
    .await;
    assert_eq!(created.branches, vec![dims.branch1]);

    // PATCH with a duplicated branch dedupes on update.
    let patch = serde_json::json!({
        "branches": [dims.branch2.to_string(), dims.branch2.to_string()],
    });
    let updated = patch_plot(&server, &user, project_slug, created.uuid, &patch).await;
    assert_eq!(updated.branches, vec![dims.branch2]);
}

// PATCH /v0/projects/{project} - a paid organization past its daily metrics limit can
// still make a project private
#[cfg(feature = "plus")]
#[tokio::test]
async fn projects_update_private_for_a_paid_org_past_its_daily_metrics_limit() {
    let server = TestServer::new_with_creation_and_plus_limits(u32::MAX, u32::MAX, 0).await;
    let user = server
        .signup("Test User", "projupdprivpaid@example.com")
        .await;
    let org = server.create_org(&user, "Update Private Paid Org").await;
    server.license_org(&user, &org).await;
    let project = server
        .create_project(&user, &org, "Update Private Paid Project")
        .await;

    let project_slug: &str = project.slug.as_ref();
    let resp = server
        .client
        .patch(server.api_url(&format!("/v0/projects/{project_slug}")))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&serde_json::json!({ "visibility": "private" }))
        .send()
        .await
        .expect("Request failed");

    let status = resp.status();
    let resp_body = resp.text().await.expect("Failed to read response body");
    assert_eq!(status, StatusCode::OK, "{resp_body}");
}

// PATCH /v0/projects/{project} - a project made private for an organization with no plan
#[tokio::test]
async fn projects_update_private_without_a_plan() {
    use bencher_api_tests::helpers::plan_project;

    let server = TestServer::new().await;
    let (user, project) = plan_project(&server, "private", false).await;

    let project_slug: &str = project.slug.as_ref();
    let resp = server
        .client
        .patch(server.api_url(&format!("/v0/projects/{project_slug}")))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&serde_json::json!({ "visibility": "private" }))
        .send()
        .await
        .expect("Request failed");
    let status = resp.status();
    let resp_body = resp.text().await.expect("Failed to read response body");
    assert_eq!(status, StatusCode::PAYMENT_REQUIRED, "{resp_body}");

    let resp = server
        .client
        .get(server.api_url(&format!("/v0/projects/{project_slug}")))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::OK);
    let fetched: JsonProject = resp.json().await.expect("Failed to parse response");
    assert!(fetched.visibility.is_public());
}

// Each dimension of a plot names at most `MAX_DIMENSION_ENTRIES` entries, on create and on
// update, and a refusal names the field and the cap.
#[tokio::test]
async fn plot_dimensions_are_capped() {
    use bencher_api_tests::helpers::get_project_id;
    use bencher_json::{BenchmarkUuid, JsonBenchmark, project::perf::MAX_DIMENSION_ENTRIES};

    let server = TestServer::new().await;
    let user = server.signup("Plot User Cap", "plotcap@example.com").await;
    let org = server.create_org(&user, "Plot Org Cap").await;
    let project = server.create_project(&user, &org, "Plot Project Cap").await;
    let project_slug: &str = project.slug.as_ref();
    let project_id = get_project_id(&server, project_slug);
    let dims = seed_plot_dimensions(&server, project_id);

    let mut over = Vec::new();
    for n in 0..=MAX_DIMENSION_ENTRIES {
        let resp = server
            .client
            .post(server.api_url(&format!("/v0/projects/{project_slug}/benchmarks")))
            .header(
                bencher_json::AUTHORIZATION,
                bencher_json::bearer_header(&user.token),
            )
            .json(&serde_json::json!({ "name": format!("capped-{n}") }))
            .send()
            .await
            .expect("Request failed");
        assert_eq!(resp.status(), StatusCode::CREATED);
        let benchmark: JsonBenchmark = resp.json().await.expect("Failed to parse benchmark");
        over.push(benchmark.uuid);
    }
    let at_cap = over
        .iter()
        .take(MAX_DIMENSION_ENTRIES)
        .copied()
        .collect::<Vec<_>>();
    let new_plot = |benchmarks: &[BenchmarkUuid]| {
        serde_json::json!({
            "lower_value": true,
            "upper_value": true,
            "lower_boundary": false,
            "upper_boundary": false,
            "x_axis": "date_time",
            "window": 2_592_000,
            "branches": [dims.branch1.to_string()],
            "testbeds": [dims.testbed.to_string()],
            "benchmarks": benchmarks,
            "measures": [dims.measure.to_string()],
        })
    };
    let refusal = format!("at most {MAX_DIMENSION_ENTRIES} benchmarks");

    let resp = server
        .client
        .post(server.api_url(&format!("/v0/projects/{project_slug}/plots")))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&new_plot(&over))
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    let body = resp.text().await.expect("Failed to read the response");
    assert!(body.contains(&refusal), "{body}");

    let created = post_plot(&server, &user, project_slug, &new_plot(&at_cap)).await;
    assert_eq!(created.benchmarks, at_cap);

    let resp = server
        .client
        .patch(server.api_url(&format!(
            "/v0/projects/{project_slug}/plots/{}",
            created.uuid
        )))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&serde_json::json!({ "benchmarks": over }))
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    let body = resp.text().await.expect("Failed to read the response");
    assert!(body.contains(&refusal), "{body}");

    let reversed = at_cap.iter().rev().copied().collect::<Vec<_>>();
    let patch = serde_json::json!({ "benchmarks": reversed });
    let updated = patch_plot(&server, &user, project_slug, created.uuid, &patch).await;
    assert_eq!(updated.benchmarks, reversed);
}

// A plot's parameters filter is stored in its canonical form.
#[tokio::test]
async fn plot_parameters_round_trip_canonical() {
    use bencher_api_tests::helpers::get_project_id;

    let server = TestServer::new().await;
    let user = server
        .signup("Plot User Params", "plotparams@example.com")
        .await;
    let org = server.create_org(&user, "Plot Org Params").await;
    let project = server
        .create_project(&user, &org, "Plot Project Params")
        .await;
    let project_slug: &str = project.slug.as_ref();
    let project_id = get_project_id(&server, project_slug);

    let dims = seed_plot_dimensions(&server, project_id);
    // Scrambled order and two spellings of one number go in.
    let created = post_plot(
        &server,
        &user,
        project_slug,
        &serde_json::json!({
            "lower_value": true,
            "upper_value": true,
            "lower_boundary": false,
            "upper_boundary": false,
            "x_axis": "date_time",
            "window": 2_592_000,
            "branches": [dims.branch1.to_string()],
            "testbeds": [dims.testbed.to_string()],
            "benchmarks": [dims.benchmark.to_string()],
            "parameters": [
                { "size": 2 },
                { "size": 1.0 },
                { "size": 1 },
            ],
            "measures": [dims.measure.to_string()],
        }),
    )
    .await;
    // The canonical form comes back: sorted by canonical bytes, deduplicated.
    let parameters = created.parameters.as_ref().expect("plot has a filter");
    assert_eq!(parameters.canonical(), r#"[{"size":1},{"size":2}]"#);

    // A read back through GET reports the same canonical filter.
    let fetched: bencher_json::JsonPlot = server
        .client
        .get(server.api_url(&format!(
            "/v0/projects/{project_slug}/plots/{}",
            created.uuid
        )))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .send()
        .await
        .expect("Request failed")
        .json()
        .await
        .expect("Failed to parse plot");
    assert_eq!(
        fetched.parameters.as_ref().map(ParameterFilter::canonical),
        Some(r#"[{"size":1},{"size":2}]"#.to_owned())
    );

    // A patch replaces the filter wholesale.
    let patch = serde_json::json!({ "parameters": [{ "size": 4, "threads": 8 }] });
    let updated = patch_plot(&server, &user, project_slug, created.uuid, &patch).await;
    assert_eq!(
        updated.parameters.as_ref().map(ParameterFilter::canonical),
        Some(r#"[{"size":4,"threads":8}]"#.to_owned())
    );

    // A patch that says nothing about the filter leaves it alone.
    let untouched = patch_plot(
        &server,
        &user,
        project_slug,
        created.uuid,
        &serde_json::json!({ "upper_boundary": true }),
    )
    .await;
    assert!(untouched.upper_boundary);
    assert_eq!(
        untouched
            .parameters
            .as_ref()
            .map(ParameterFilter::canonical),
        Some(r#"[{"size":4,"threads":8}]"#.to_owned())
    );
}

// A filter that matches every variant is no filter at all: `null`, the empty
// list, and the list holding the empty set are one stored state, and so is a plot
// created without a filter at all.
#[tokio::test]
async fn plot_parameters_match_all_is_absent() {
    use bencher_api_tests::helpers::get_project_id;

    let server = TestServer::new().await;
    let user = server
        .signup("Plot User Match All", "plotmatchall@example.com")
        .await;
    let org = server.create_org(&user, "Plot Org Match All").await;
    let project = server
        .create_project(&user, &org, "Plot Project Match All")
        .await;
    let project_slug: &str = project.slug.as_ref();
    let project_id = get_project_id(&server, project_slug);

    let dims = seed_plot_dimensions(&server, project_id);
    let new_plot = |parameters: Option<serde_json::Value>| {
        let mut plot = serde_json::json!({
            "lower_value": true,
            "upper_value": true,
            "lower_boundary": false,
            "upper_boundary": false,
            "x_axis": "date_time",
            "window": 2_592_000,
            "branches": [dims.branch1.to_string()],
            "testbeds": [dims.testbed.to_string()],
            "benchmarks": [dims.benchmark.to_string()],
            "measures": [dims.measure.to_string()],
        });
        if let Some(parameters) = parameters {
            plot["parameters"] = parameters;
        }
        plot
    };

    // Absent, the empty list, and the list holding the empty set all create a plot
    // with no filter, and the response leaves the field out.
    for parameters in [
        None,
        Some(serde_json::json!([])),
        Some(serde_json::json!([{}])),
        Some(serde_json::Value::Null),
    ] {
        let created = post_plot(&server, &user, project_slug, &new_plot(parameters)).await;
        assert!(created.parameters.is_none());
        let body = serde_json::to_value(&created).expect("Failed to serialize plot");
        assert!(body.get("parameters").is_none());
    }

    // A plot that names a filter goes back to every variant on a `null` patch,
    // and the same way on an empty list patch.
    for clear in [serde_json::Value::Null, serde_json::json!([])] {
        let created = post_plot(
            &server,
            &user,
            project_slug,
            &new_plot(Some(serde_json::json!([{ "size": 1 }]))),
        )
        .await;
        assert!(created.parameters.is_some());
        let cleared = patch_plot(
            &server,
            &user,
            project_slug,
            created.uuid,
            &serde_json::json!({ "parameters": clear }),
        )
        .await;
        assert!(cleared.parameters.is_none());
    }
}

// Each endpoint that changes a project's resources, or reads its keys, asks for more than view
// permission: a project Viewer is refused with 403 on a public project, before the endpoint looks
// for the resources it names. The project itself, its GitHub repository, and the console's
// updates of many alerts or changepoints have their own tests.
#[tokio::test]
#[expect(clippy::too_many_lines, reason = "one row per endpoint")]
async fn a_viewer_is_refused_every_change() {
    let server = TestServer::new().await;
    let owner = server
        .signup("Owner", "viewerrefusedowner@example.com")
        .await;
    let org = server.create_org(&owner, "Viewer Refused Org").await;
    let project = server
        .create_project(&owner, &org, "Viewer Refused Project")
        .await;
    let viewer = server
        .signup("Viewer", "viewerrefusedviewer@example.com")
        .await;
    grant_project_role(&server, &viewer, project.slug.as_ref(), Role::Viewer);
    let missing = ProjectUuid::new();
    // The keys take a session (a token is refused before the permission); the rest take the
    // Viewer's token.
    let session = server.fresh_session(&viewer);

    let archive = serde_json::json!({ "archived": true });
    let dismiss = serde_json::json!({ "status": "dismissed" });
    let remove_model = serde_json::json!({ "test": null });
    let named = serde_json::json!({ "name": "new" });
    let measure = serde_json::json!({ "name": "new", "units": "new" });
    let threshold = serde_json::json!({
        "branch": "missing",
        "testbed": "missing",
        "measure": "missing",
        "test": "percentage",
        "upper_boundary": 0.1,
    });
    let plot = serde_json::json!({
        "lower_value": true,
        "upper_value": true,
        "lower_boundary": false,
        "upper_boundary": false,
        "x_axis": "date_time",
        "window": 2_592_000,
        "branches": [],
        "testbeds": [],
        "benchmarks": [],
        "measures": [],
    });
    let report = serde_json::json!({
        "branch": "new",
        "testbed": "new",
        "start_time": "2024-01-01T00:00:00Z",
        "end_time": "2024-01-01T00:00:01Z",
        "results": ["{}"],
    });
    for (method, path, body) in [
        (http::Method::POST, "branches".to_owned(), Some(&named)),
        (
            http::Method::PATCH,
            "branches/missing".to_owned(),
            Some(&archive),
        ),
        (http::Method::DELETE, "branches/missing".to_owned(), None),
        (http::Method::POST, "testbeds".to_owned(), Some(&named)),
        (
            http::Method::PATCH,
            "testbeds/missing".to_owned(),
            Some(&archive),
        ),
        (http::Method::DELETE, "testbeds/missing".to_owned(), None),
        (http::Method::POST, "benchmarks".to_owned(), Some(&named)),
        (
            http::Method::PATCH,
            "benchmarks/missing".to_owned(),
            Some(&archive),
        ),
        (http::Method::DELETE, "benchmarks/missing".to_owned(), None),
        (
            http::Method::POST,
            "benchmarks/missing/variants".to_owned(),
            Some(&serde_json::json!({ "parameters": { "size": 1 } })),
        ),
        (
            http::Method::PATCH,
            format!("benchmarks/missing/variants/{missing}"),
            Some(&archive),
        ),
        (
            http::Method::DELETE,
            format!("benchmarks/missing/variants/{missing}"),
            None,
        ),
        (http::Method::POST, "measures".to_owned(), Some(&measure)),
        (
            http::Method::PATCH,
            "measures/missing".to_owned(),
            Some(&archive),
        ),
        (http::Method::DELETE, "measures/missing".to_owned(), None),
        (
            http::Method::POST,
            "thresholds".to_owned(),
            Some(&threshold),
        ),
        (
            http::Method::PUT,
            format!("thresholds/{missing}"),
            Some(&remove_model),
        ),
        (http::Method::DELETE, format!("thresholds/{missing}"), None),
        (http::Method::POST, "plots".to_owned(), Some(&plot)),
        (
            http::Method::PATCH,
            format!("plots/{missing}"),
            Some(&serde_json::json!({ "title": "new" })),
        ),
        (http::Method::DELETE, format!("plots/{missing}"), None),
        (http::Method::POST, "reports".to_owned(), Some(&report)),
        (http::Method::DELETE, format!("reports/{missing}"), None),
        (
            http::Method::PATCH,
            format!("alerts/{missing}"),
            Some(&dismiss),
        ),
        (http::Method::GET, "keys".to_owned(), None),
        (http::Method::POST, "keys".to_owned(), Some(&named)),
        (http::Method::GET, format!("keys/{missing}"), None),
        (http::Method::PATCH, format!("keys/{missing}"), Some(&named)),
        (http::Method::DELETE, format!("keys/{missing}"), None),
        #[cfg(feature = "plus")]
        (
            http::Method::PATCH,
            format!("changepoints/{missing}"),
            Some(&dismiss),
        ),
        // Every endpoint of an artifact upload asks for the same permission in one place.
        #[cfg(feature = "plus")]
        (
            http::Method::POST,
            format!("reports/{missing}/uploads"),
            Some(&serde_json::json!({ "iteration": 0, "path": "a.bin", "size": 1 })),
        ),
    ] {
        let mut request = server.client.request(
            method.clone(),
            server.api_url(&format!("/v0/projects/{}/{path}", project.slug)),
        );
        request = if path.starts_with("keys") {
            request.headers(session.clone())
        } else {
            request.header(
                bencher_json::AUTHORIZATION,
                bencher_json::bearer_header(&viewer.token),
            )
        };
        if let Some(body) = body {
            request = request.json(body);
        }
        let resp = request.send().await.expect("Request failed");
        let status = resp.status();
        let text = resp.text().await.expect("Failed to read the response");
        assert_eq!(status, StatusCode::FORBIDDEN, "{method} {path}: {text}");
    }
}
