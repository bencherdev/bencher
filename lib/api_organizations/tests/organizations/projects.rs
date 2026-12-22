#![expect(
    clippy::tests_outside_test_module,
    clippy::uninlined_format_args,
    reason = "integration test file"
)]
//! Integration tests for organization projects endpoints.

use bencher_api_tests::TestServer;
use bencher_json::{JsonProject, JsonProjects};
use http::StatusCode;

// GET /v0/organizations/{organization}/projects - list projects
#[tokio::test]
async fn projects_list_empty() {
    let server = TestServer::new().await;
    let user = server.signup("Test User", "projlist@example.com").await;
    let org = server.create_org(&user, "Projects Org").await;

    let org_slug: &str = org.slug.as_ref();
    let resp = server
        .client
        .get(server.api_url(&format!("/v0/organizations/{}/projects", org_slug)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .send()
        .await
        .expect("Request failed");

    assert_eq!(resp.status(), StatusCode::OK);
    let projects: JsonProjects = resp.json().await.expect("Failed to parse response");
    // New org should have no projects
    assert!(projects.0.is_empty());
}

// GET /v0/organizations/{organization}/projects - list with projects
#[tokio::test]
async fn projects_list_with_project() {
    let server = TestServer::new().await;
    let user = server.signup("Test User", "projlistwith@example.com").await;
    let org = server.create_org(&user, "Projects With Org").await;
    let _project = server.create_project(&user, &org, "Test Project").await;

    let org_slug: &str = org.slug.as_ref();
    let resp = server
        .client
        .get(server.api_url(&format!("/v0/organizations/{}/projects", org_slug)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .send()
        .await
        .expect("Request failed");

    assert_eq!(resp.status(), StatusCode::OK);
    let projects: JsonProjects = resp.json().await.expect("Failed to parse response");
    assert_eq!(projects.0.len(), 1);
}

// GET /v0/organizations/{organization}/projects - a project key does not list its organization
#[tokio::test]
async fn projects_list_refuses_a_project_key() {
    let server = TestServer::new().await;
    let user = server.signup("Test User", "projlistkey@example.com").await;
    let org = server.create_org(&user, "Project Key Org").await;
    let project = server
        .create_project(&user, &org, "Project Key Project")
        .await;
    let key = server.create_project_key(&user, &project, "list-key").await;

    let org_slug: &str = org.slug.as_ref();
    let resp = server
        .client
        .get(server.api_url(&format!("/v0/organizations/{org_slug}/projects")))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(key.key.as_ref()),
        )
        .send()
        .await
        .expect("Request failed");
    // A project key is not a user credential, so the organization does not know it.
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
}

// GET /v0/organizations/{organization}/projects - kills a u32 offset multiply, which wraps
// page 33554433 to page 1
#[tokio::test]
async fn projects_list_page_offset_does_not_wrap() {
    let server = TestServer::new().await;
    let user = server
        .signup("Test User", "projpageoffset@example.com")
        .await;
    let org = server.create_org(&user, "Page Offset Org").await;
    server
        .create_project(&user, &org, "Page Offset Project")
        .await;

    let org_slug: &str = org.slug.as_ref();
    // (33554433 - 1) * 128 = 2^32
    for (page, listed) in [("1", true), ("33554433", false)] {
        let resp = server
            .client
            .get(server.api_url(&format!(
                "/v0/organizations/{org_slug}/projects?per_page=128&page={page}"
            )))
            .header(
                bencher_json::AUTHORIZATION,
                bencher_json::bearer_header(&user.token),
            )
            .send()
            .await
            .expect("Request failed");
        assert_eq!(resp.status(), StatusCode::OK);
        let projects: JsonProjects = resp.json().await.expect("Failed to parse response");
        assert_eq!(!projects.0.is_empty(), listed, "page {page}");
    }
}

// POST /v0/organizations/{organization}/projects - create project
#[tokio::test]
async fn projects_create() {
    let server = TestServer::new().await;
    let user = server.signup("Test User", "projcreate@example.com").await;
    let org = server.create_org(&user, "Create Project Org").await;

    let body = serde_json::json!({
        "name": "New Project",
        "slug": "new-project"
    });

    let org_slug: &str = org.slug.as_ref();
    let resp = server
        .client
        .post(server.api_url(&format!("/v0/organizations/{}/projects", org_slug)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&body)
        .send()
        .await
        .expect("Request failed");

    assert_eq!(resp.status(), StatusCode::CREATED);
    let project: JsonProject = resp.json().await.expect("Failed to parse response");
    assert_eq!(project.name.as_ref(), "New Project");
}

// POST /v0/organizations/{organization}/projects - create with URL
#[tokio::test]
async fn projects_create_with_url() {
    let server = TestServer::new().await;
    let user = server.signup("Test User", "projurl@example.com").await;
    let org = server.create_org(&user, "URL Project Org").await;

    let body = serde_json::json!({
        "name": "URL Project",
        "url": "https://github.com/example/project"
    });

    let org_slug: &str = org.slug.as_ref();
    let resp = server
        .client
        .post(server.api_url(&format!("/v0/organizations/{}/projects", org_slug)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&body)
        .send()
        .await
        .expect("Request failed");

    assert_eq!(resp.status(), StatusCode::CREATED);
}

// POST /v0/organizations/{organization}/projects - a URL that is not http or https fails
#[tokio::test]
async fn projects_create_with_non_web_url() {
    let server = TestServer::new().await;
    let user = server.signup("Test User", "projurlbad@example.com").await;
    let org = server.create_org(&user, "Bad URL Project Org").await;

    let body = serde_json::json!({
        "name": "Bad URL Project",
        "url": "javascript:alert(document.domain)"
    });

    let org_slug: &str = org.slug.as_ref();
    let resp = server
        .client
        .post(server.api_url(&format!("/v0/organizations/{}/projects", org_slug)))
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

// POST /v0/organizations/{organization}/projects - duplicate slug fails
#[tokio::test]
async fn projects_create_duplicate_slug() {
    let server = TestServer::new().await;
    let user = server.signup("Test User", "projdup@example.com").await;
    let org = server.create_org(&user, "Dup Project Org").await;

    let body = serde_json::json!({
        "name": "Dup Project",
        "slug": "dup-project"
    });

    let org_slug: &str = org.slug.as_ref();

    // First project
    let resp = server
        .client
        .post(server.api_url(&format!("/v0/organizations/{}/projects", org_slug)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&body)
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::CREATED);

    // Second project with same slug should fail
    let resp = server
        .client
        .post(server.api_url(&format!("/v0/organizations/{}/projects", org_slug)))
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

// POST /v0/organizations/{organization}/projects - projects of the same name in different
// organizations each get their own slug: the plain slug, then the hash of the name, then random
#[tokio::test]
async fn projects_create_same_name_in_each_org() {
    let server = TestServer::new().await;
    let user = server.signup("Test User", "projsamename@example.com").await;

    let mut slugs = Vec::new();
    for org_name in [
        "Same Name Org One",
        "Same Name Org Two",
        "Same Name Org Three",
    ] {
        let org = server.create_org(&user, org_name).await;
        let org_slug: &str = org.slug.as_ref();
        let resp = server
            .client
            .post(server.api_url(&format!("/v0/organizations/{}/projects", org_slug)))
            .header(
                bencher_json::AUTHORIZATION,
                bencher_json::bearer_header(&user.token),
            )
            .json(&serde_json::json!({ "name": "Same Name Project" }))
            .send()
            .await
            .expect("Request failed");
        assert_eq!(resp.status(), StatusCode::CREATED, "{org_name}");
        let project: JsonProject = resp.json().await.expect("Failed to parse response");
        let slug: &str = project.slug.as_ref();
        slugs.push(slug.to_owned());
    }

    assert_eq!(
        slugs.iter().take(2).map(String::as_str).collect::<Vec<_>>(),
        ["same-name-project", "same-name-project-kux27wqe"]
    );
    for slug in slugs.iter().skip(1) {
        let suffix = slug
            .strip_prefix("same-name-project-")
            .unwrap_or_else(|| panic!("{slug}"));
        assert_eq!(suffix.len(), 8, "{slug}");
        assert!(
            suffix
                .bytes()
                .all(|b| b.is_ascii_digit() || b.is_ascii_lowercase()),
            "{slug}"
        );
    }
    let unique: std::collections::HashSet<&String> = slugs.iter().collect();
    assert_eq!(unique.len(), slugs.len(), "{slugs:?}");
}

// POST /v0/organizations/{organization}/projects - a paid organization past its daily
// metrics limit can still create a private project
#[cfg(feature = "plus")]
#[tokio::test]
async fn projects_create_private_for_a_paid_org_past_its_daily_metrics_limit() {
    use bencher_json::{JsonNewProject, project::Visibility};

    let server = TestServer::new_with_creation_and_plus_limits(u32::MAX, u32::MAX, 0).await;
    let user = server.signup("Test User", "projprivpaid@example.com").await;
    let org = server.create_org(&user, "Private Paid Org").await;
    server.license_org(&user, &org).await;

    let body = JsonNewProject {
        name: "Private Paid Project"
            .parse()
            .expect("Invalid project name"),
        slug: None,
        url: None,
        visibility: Some(Visibility::Private),
    };
    let org_slug: &str = org.slug.as_ref();
    let resp = server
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

    let status = resp.status();
    let resp_body = resp.text().await.expect("Failed to read response body");
    assert_eq!(status, StatusCode::CREATED, "{resp_body}");
}
