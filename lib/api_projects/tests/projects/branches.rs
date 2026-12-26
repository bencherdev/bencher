#![expect(
    clippy::expect_used,
    clippy::similar_names,
    clippy::tests_outside_test_module,
    clippy::uninlined_format_args,
    reason = "integration test file"
)]
//! Integration tests for project branch endpoints.

use std::sync::{Arc, Mutex};

use bencher_api_tests::{TestServer, TestUser};
use bencher_json::{HeadIdempotencyKey, HeadUuid, JsonBranch, JsonBranches, VersionUuid};
use bencher_schema::{context::DbConnection, macros::sql::last_insert_rowid, schema};
use diesel::{
    Connection as _, ExpressionMethods as _, JoinOnDsl as _, QueryDsl as _, RunQueryDsl as _,
    connection::{InstrumentationEvent, SimpleConnection as _},
};
use http::StatusCode;

const HASHES: [&str; 2] = [
    "1111111111111111111111111111111111111111",
    "2222222222222222222222222222222222222222",
];

// GET, POST, and DELETE /v0/projects/{project}/branches - list, create with a slug and without
// one, get, and delete, on one project
#[tokio::test]
async fn branches_crud() {
    let server = TestServer::new().await;
    let user = server.signup("Test User", "branchcrud@example.com").await;
    let org = server.create_org(&user, "Branch Org").await;
    let project = server.create_project(&user, &org, "Branch Project").await;
    let path = format!("/v0/projects/{}/branches", project.slug);
    let send = |method: http::Method, path: String| {
        server
            .client
            .request(method, server.api_url(&path))
            .header(
                bencher_json::AUTHORIZATION,
                bencher_json::bearer_header(&user.token),
            )
            .send()
    };

    let resp = send(http::Method::GET, path.clone())
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::OK);
    let _branches: JsonBranches = resp.json().await.expect("Failed to parse response");

    let resp = server
        .client
        .post(server.api_url(&path))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&serde_json::json!({
            "name": "feature-branch",
            "slug": "feature-branch"
        }))
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::CREATED);
    let created: JsonBranch = resp.json().await.expect("Failed to parse response");
    assert_eq!(created.name.as_ref(), "feature-branch");

    // Branch names follow git naming rules - no spaces allowed
    let body = serde_json::json!({ "name": "auto-slug-branch" });
    let status = send_branch_json(&server, &user, http::Method::POST, &path, &body).await;
    assert_eq!(status, StatusCode::CREATED);

    let branch = format!("{path}/{}", created.slug);
    let resp = send(http::Method::GET, branch.clone())
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::OK);

    let resp = send(http::Method::DELETE, branch.clone())
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);
    let resp = send(http::Method::GET, branch)
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
}

// GET /v0/projects/{project}/branches/{branch}?head= - view branch with specific head
#[tokio::test]
async fn branches_get_with_head_query() {
    let server = TestServer::new().await;
    let user = server.signup("Test User", "branchhead@example.com").await;
    let org = server.create_org(&user, "Branch Head Org").await;
    let project = server
        .create_project(&user, &org, "Branch Head Project")
        .await;
    let project_slug: &str = project.slug.as_ref();

    // Create a branch — this auto-creates a head (head A)
    let body = serde_json::json!({
        "name": "head-branch",
        "slug": "head-branch"
    });
    let resp = server
        .client
        .post(server.api_url(&format!("/v0/projects/{}/branches", project_slug)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&body)
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::CREATED);
    let branch: JsonBranch = resp.json().await.expect("Failed to parse branch");
    let head_a_uuid = branch.head.uuid;

    // Insert a second head (head B) for the same branch directly in the DB
    let head_b_uuid = HeadUuid::new();
    let mut conn = server.db_conn();
    let branch_id: i32 = schema::branch::table
        .filter(schema::branch::uuid.eq(branch.uuid.to_string()))
        .select(schema::branch::id)
        .first(&mut conn)
        .expect("Failed to get branch ID");
    diesel::insert_into(schema::head::table)
        .values((
            schema::head::uuid.eq(head_b_uuid.to_string()),
            schema::head::branch_id.eq(branch_id),
            schema::head::created.eq(0i64),
        ))
        .execute(&mut conn)
        .expect("Failed to insert second head");
    drop(conn);

    // GET without ?head= returns current head (head A)
    let resp = server
        .client
        .get(server.api_url(&format!(
            "/v0/projects/{}/branches/head-branch",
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
    let branch: JsonBranch = resp.json().await.expect("Failed to parse branch");
    assert_eq!(branch.head.uuid, head_a_uuid);

    // GET with ?head=<head_a_uuid> returns head A explicitly
    let resp = server
        .client
        .get(server.api_url(&format!(
            "/v0/projects/{}/branches/head-branch?head={}",
            project_slug, head_a_uuid
        )))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::OK);
    let branch: JsonBranch = resp.json().await.expect("Failed to parse branch");
    assert_eq!(branch.head.uuid, head_a_uuid);

    // GET with ?head=<head_b_uuid> returns head B (historical)
    let resp = server
        .client
        .get(server.api_url(&format!(
            "/v0/projects/{}/branches/head-branch?head={}",
            project_slug, head_b_uuid
        )))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::OK);
    let branch: JsonBranch = resp.json().await.expect("Failed to parse branch");
    assert_eq!(branch.head.uuid, head_b_uuid);
}

// GET /v0/projects/{project}/branches/{branch}?head=<nonexistent> - returns 404
#[tokio::test]
async fn branches_get_with_nonexistent_head() {
    let server = TestServer::new().await;
    let user = server.signup("Test User", "branchheadnf@example.com").await;
    let org = server.create_org(&user, "Branch HeadNF Org").await;
    let project = server
        .create_project(&user, &org, "Branch HeadNF Project")
        .await;
    let project_slug: &str = project.slug.as_ref();

    // Create a branch
    let body = serde_json::json!({
        "name": "headnf-branch",
        "slug": "headnf-branch"
    });
    let resp = server
        .client
        .post(server.api_url(&format!("/v0/projects/{}/branches", project_slug)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&body)
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::CREATED);

    // GET with a nonexistent head UUID should return 404
    let bogus_uuid = HeadUuid::new();
    let resp = server
        .client
        .get(server.api_url(&format!(
            "/v0/projects/{}/branches/headnf-branch?head={}",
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

// GET /v0/projects/{project}/branches/{branch}?head=<other_branch_head> - returns 404
#[tokio::test]
async fn branches_get_with_wrong_branch_head() {
    let server = TestServer::new().await;
    let user = server
        .signup("Test User", "branchheadwrong@example.com")
        .await;
    let org = server.create_org(&user, "Branch HeadWrong Org").await;
    let project = server
        .create_project(&user, &org, "Branch HeadWrong Project")
        .await;
    let project_slug: &str = project.slug.as_ref();

    // Create branch A
    let body = serde_json::json!({
        "name": "branch-a",
        "slug": "branch-a"
    });
    let resp = server
        .client
        .post(server.api_url(&format!("/v0/projects/{}/branches", project_slug)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&body)
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::CREATED);

    // Create branch B
    let body = serde_json::json!({
        "name": "branch-b",
        "slug": "branch-b"
    });
    let resp = server
        .client
        .post(server.api_url(&format!("/v0/projects/{}/branches", project_slug)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&body)
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::CREATED);
    let branch_b: JsonBranch = resp.json().await.expect("Failed to parse branch B");
    let branch_b_head_uuid = branch_b.head.uuid;

    // GET branch A with branch B's head UUID should return 404
    let resp = server
        .client
        .get(server.api_url(&format!(
            "/v0/projects/{}/branches/branch-a?head={}",
            project_slug, branch_b_head_uuid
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

async fn send_branch_json(
    server: &TestServer,
    user: &TestUser,
    method: http::Method,
    path: &str,
    body: &serde_json::Value,
) -> StatusCode {
    send_branch(server, user, method, path, body).await.status()
}

/// The JSON of the branch that a create or an update answers.
async fn branch_json(
    server: &TestServer,
    user: &TestUser,
    method: http::Method,
    path: &str,
    body: &serde_json::Value,
) -> serde_json::Value {
    let resp = send_branch(server, user, method, path, body).await;
    let status = resp.status();
    let branch = resp.json().await.expect("Failed to parse the branch");
    assert!(status.is_success(), "{status}: {branch}");
    branch
}

async fn send_branch(
    server: &TestServer,
    user: &TestUser,
    method: http::Method,
    path: &str,
    body: &serde_json::Value,
) -> reqwest::Response {
    server
        .client
        .request(method, server.api_url(path))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(body)
        .send()
        .await
        .expect("Request failed")
}

fn branch_head_id(conn: &mut DbConnection, slug: &str) -> Option<i32> {
    schema::branch::table
        .filter(schema::branch::slug.eq(slug))
        .select(schema::branch::head_id)
        .first(conn)
        .expect("Failed to get branch head")
}

fn head_version_ids(conn: &mut DbConnection, head_id: i32) -> Vec<i32> {
    schema::head_version::table
        .filter(schema::head_version::head_id.eq(head_id))
        .order(schema::head_version::version_id)
        .select(schema::head_version::version_id)
        .load(conn)
        .expect("Failed to get head versions")
}

fn seed_versions(conn: &mut DbConnection, slug: &str, count: i32) -> Vec<i32> {
    for number in 1..=count {
        seed_version(conn, slug, number, None);
    }
    let head_id = branch_head_id(conn, slug).expect("Branch has no head");
    head_version_ids(conn, head_id)
}

/// Add a version to the branch's head, and return the ID of its row in `head_version`.
fn seed_version(conn: &mut DbConnection, slug: &str, number: i32, hash: Option<&str>) -> i32 {
    let (project_id, head_id): (i32, Option<i32>) = schema::branch::table
        .filter(schema::branch::slug.eq(slug))
        .select((schema::branch::project_id, schema::branch::head_id))
        .first(conn)
        .expect("Failed to get branch");
    let head_id = head_id.expect("Branch has no head");
    diesel::insert_into(schema::version::table)
        .values((
            schema::version::uuid.eq(VersionUuid::new()),
            schema::version::project_id.eq(project_id),
            schema::version::number.eq(number),
            schema::version::hash.eq(hash),
        ))
        .execute(conn)
        .expect("Failed to insert version");
    let version_id = inserted_id(conn);
    diesel::insert_into(schema::head_version::table)
        .values((
            schema::head_version::head_id.eq(head_id),
            schema::head_version::version_id.eq(version_id),
        ))
        .execute(conn)
        .expect("Failed to insert head version");
    inserted_id(conn)
}

fn inserted_id(conn: &mut DbConnection) -> i32 {
    diesel::select(last_insert_rowid())
        .get_result(conn)
        .expect("Failed to get the inserted ID")
}

/// Run `change` once, right before one of the server's readers starts its next statement that names
/// `table`.
fn before_the_next_read(
    server: &TestServer,
    table: &'static str,
    change: impl FnOnce() + Send + 'static,
) {
    let change = Arc::new(Mutex::new(Some(change)));
    let database = &server.context().database;
    // Held until the last is set, since a pool gives a returned one again.
    let mut readers = Vec::new();
    for pool in [&database.public_pool, &database.auth_pool] {
        for _ in 0..pool.max_size() {
            readers.push(pool.get().expect("Failed to get a reader"));
        }
    }
    for reader in &mut readers {
        let change = Arc::clone(&change);
        reader.set_instrumentation(move |event: InstrumentationEvent<'_>| {
            if let InstrumentationEvent::StartQuery { query, .. } = event
                && query.to_string().contains(table)
            {
                let change = change.lock().expect("Failed to take the change").take();
                if let Some(change) = change {
                    change();
                }
            }
        });
    }
}

fn fail_head_version_inserts(conn: &mut DbConnection, fail: bool) {
    let sql = if fail {
        "CREATE TRIGGER fail_head_version BEFORE INSERT ON head_version BEGIN SELECT RAISE(ABORT, 'injected failure'); END"
    } else {
        "DROP TRIGGER fail_head_version"
    };
    diesel::sql_query(sql)
        .execute(conn)
        .expect("Failed to toggle trigger");
}

// POST /v0/projects/{project}/branches - a start point clone failure leaves no branch behind
#[tokio::test]
async fn branches_create_with_start_point_is_atomic() {
    let server = TestServer::new().await;
    let user = server.signup("Test User", "branchstart@example.com").await;
    let org = server.create_org(&user, "Branch Start Org").await;
    let project = server
        .create_project(&user, &org, "Branch Start Project")
        .await;
    let path = format!("/v0/projects/{}/branches", project.slug);

    let source = serde_json::json!({ "name": "source", "slug": "source" });
    let status = send_branch_json(&server, &user, http::Method::POST, &path, &source).await;
    assert_eq!(status, StatusCode::CREATED);
    let mut conn = server.db_conn();
    let source_versions = seed_versions(&mut conn, "source", 3);

    let feature = serde_json::json!({
        "name": "feature",
        "slug": "feature",
        "start_point": { "branch": "source" }
    });
    fail_head_version_inserts(&mut conn, true);
    let status = send_branch_json(&server, &user, http::Method::POST, &path, &feature).await;
    assert!(!status.is_success(), "{status}");
    let feature_count: i64 = schema::branch::table
        .filter(schema::branch::slug.eq("feature"))
        .count()
        .get_result(&mut conn)
        .expect("Failed to count branches");
    assert_eq!(feature_count, 0);

    fail_head_version_inserts(&mut conn, false);
    let status = send_branch_json(&server, &user, http::Method::POST, &path, &feature).await;
    assert_eq!(status, StatusCode::CREATED);
    let head_id = branch_head_id(&mut conn, "feature").expect("Branch has no head");
    assert_eq!(head_version_ids(&mut conn, head_id), source_versions);
}

// PATCH /v0/projects/{project}/branches/{branch} - a start point clone failure keeps the old head
#[tokio::test]
async fn branches_reset_start_point_is_atomic() {
    let server = TestServer::new().await;
    let user = server.signup("Test User", "branchreset@example.com").await;
    let org = server.create_org(&user, "Branch Reset Org").await;
    let project = server
        .create_project(&user, &org, "Branch Reset Project")
        .await;
    let path = format!("/v0/projects/{}/branches", project.slug);

    for slug in ["source", "feature"] {
        let body = serde_json::json!({ "name": slug, "slug": slug });
        let status = send_branch_json(&server, &user, http::Method::POST, &path, &body).await;
        assert_eq!(status, StatusCode::CREATED);
    }
    let mut conn = server.db_conn();
    let source_versions = seed_versions(&mut conn, "source", 3);
    let old_head_id = branch_head_id(&mut conn, "feature");

    let path = format!("{path}/feature");
    let reset = serde_json::json!({ "start_point": { "branch": "source", "reset": true } });
    fail_head_version_inserts(&mut conn, true);
    let status = send_branch_json(&server, &user, http::Method::PATCH, &path, &reset).await;
    assert!(!status.is_success(), "{status}");
    assert_eq!(branch_head_id(&mut conn, "feature"), old_head_id);

    fail_head_version_inserts(&mut conn, false);
    let status = send_branch_json(&server, &user, http::Method::PATCH, &path, &reset).await;
    assert_eq!(status, StatusCode::OK);
    let head_id = branch_head_id(&mut conn, "feature").expect("Branch has no head");
    assert_ne!(Some(head_id), old_head_id);
    assert_eq!(head_version_ids(&mut conn, head_id), source_versions);
}

// PATCH /v0/projects/{project}/branches/{branch} - resets with one idempotency key share one head
#[tokio::test]
async fn branches_resets_with_one_idempotency_key_share_one_head() {
    let server = TestServer::new().await;
    let user = server.signup("Test User", "branchidem@example.com").await;
    let org = server.create_org(&user, "Branch Idem Org").await;
    let project = server
        .create_project(&user, &org, "Branch Idem Project")
        .await;
    let path = format!("/v0/projects/{}/branches", project.slug);

    for slug in ["source", "feature"] {
        let body = serde_json::json!({ "name": slug, "slug": slug });
        let status = send_branch_json(&server, &user, http::Method::POST, &path, &body).await;
        assert_eq!(status, StatusCode::CREATED);
    }
    let mut conn = server.db_conn();
    let source_versions = seed_versions(&mut conn, "source", 3);
    let old_head_id = branch_head_id(&mut conn, "feature");

    let path = format!("{path}/feature");
    let reset = serde_json::json!({
        "start_point": {
            "branch": "source",
            "reset": true,
            "idempotency_key": HeadIdempotencyKey::new()
        }
    });
    let status = send_branch_json(&server, &user, http::Method::PATCH, &path, &reset).await;
    assert_eq!(status, StatusCode::OK);
    let head_id = branch_head_id(&mut conn, "feature").expect("Branch has no head");
    assert_ne!(Some(head_id), old_head_id);

    let status = send_branch_json(&server, &user, http::Method::PATCH, &path, &reset).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(branch_head_id(&mut conn, "feature"), Some(head_id));
    assert_eq!(head_version_ids(&mut conn, head_id), source_versions);
    let heads: i64 = schema::head::table
        .inner_join(schema::branch::table.on(schema::branch::id.eq(schema::head::branch_id)))
        .filter(schema::branch::slug.eq("feature"))
        .count()
        .get_result(&mut conn)
        .expect("Failed to count heads");
    assert_eq!(heads, 2);
}

// PATCH /v0/projects/{project}/branches/{branch} - a reset that reuses a head never counts against the head rate limit
#[cfg(feature = "plus")]
#[tokio::test]
async fn branches_reset_reusing_a_head_skips_the_head_rate_limit() {
    let server = TestServer::new_with_creation_limits(u32::MAX, 3).await;
    let user = server
        .signup("Test User", "branchidemlimit@example.com")
        .await;
    let org = server.create_org(&user, "Branch Idem Limit Org").await;
    let project = server
        .create_project(&user, &org, "Branch Idem Limit Project")
        .await;
    let path = format!("/v0/projects/{}/branches", project.slug);
    let body = serde_json::json!({ "name": "feature", "slug": "feature" });
    let status = send_branch_json(&server, &user, http::Method::POST, &path, &body).await;
    assert_eq!(status, StatusCode::CREATED);

    let path = format!("{path}/feature");
    let reset = |key: HeadIdempotencyKey| serde_json::json!({ "start_point": { "reset": true, "idempotency_key": key } });
    let (a, b) = (HeadIdempotencyKey::new(), HeadIdempotencyKey::new());
    for (key, expected) in [
        (a, StatusCode::OK),
        (b, StatusCode::OK),
        // The branch now has its first head and the heads of `a` and `b` in the window.
        (HeadIdempotencyKey::new(), StatusCode::TOO_MANY_REQUESTS),
        (b, StatusCode::OK),
        // The head of `a` has been replaced.
        (a, StatusCode::OK),
    ] {
        let status =
            send_branch_json(&server, &user, http::Method::PATCH, &path, &reset(key)).await;
        assert_eq!(status, expected, "{key}");
    }
}

// POST /v0/projects/{project}/branches - a start point named by a name that is also a valid slug,
// though not its slug, is that branch
#[tokio::test]
async fn branches_create_with_a_start_point_by_its_slug_shaped_name() {
    let server = TestServer::new().await;
    let user = server
        .signup("Test User", "branchstartslugname@example.com")
        .await;
    let org = server.create_org(&user, "Branch Start Slug Name Org").await;
    let project = server
        .create_project(&user, &org, "Branch Start Slug Name Project")
        .await;
    let path = format!("/v0/projects/{}/branches", project.slug);
    let (name, slug) = slug_shaped_name_and_slug();
    let source = serde_json::json!({ "name": name, "slug": slug });
    let status = send_branch_json(&server, &user, http::Method::POST, &path, &source).await;
    assert_eq!(status, StatusCode::CREATED);
    let mut conn = server.db_conn();
    let source_versions = seed_versions(&mut conn, &slug, 3);

    let feature = serde_json::json!({
        "name": "feature",
        "slug": "feature",
        "start_point": { "branch": name }
    });
    let status = send_branch_json(&server, &user, http::Method::POST, &path, &feature).await;

    assert_eq!(status, StatusCode::CREATED);
    let head_id = branch_head_id(&mut conn, "feature").expect("Branch has no head");
    assert_eq!(head_version_ids(&mut conn, head_id), source_versions);
}

// PATCH /v0/projects/{project}/branches/{branch} - the same for a start point moved to another
// branch
#[tokio::test]
async fn branches_update_start_point_by_its_slug_shaped_name() {
    let server = TestServer::new().await;
    let user = server
        .signup("Test User", "branchresetslugname@example.com")
        .await;
    let org = server.create_org(&user, "Branch Reset Slug Name Org").await;
    let project = server
        .create_project(&user, &org, "Branch Reset Slug Name Project")
        .await;
    let path = format!("/v0/projects/{}/branches", project.slug);
    let (name, slug) = slug_shaped_name_and_slug();
    for body in [
        serde_json::json!({ "name": name, "slug": slug }),
        serde_json::json!({ "name": "feature", "slug": "feature" }),
    ] {
        let status = send_branch_json(&server, &user, http::Method::POST, &path, &body).await;
        assert_eq!(status, StatusCode::CREATED);
    }
    let mut conn = server.db_conn();
    let source_versions = seed_versions(&mut conn, &slug, 3);

    let reset = serde_json::json!({ "start_point": { "branch": name, "reset": true } });
    let status = send_branch_json(
        &server,
        &user,
        http::Method::PATCH,
        &format!("{path}/feature"),
        &reset,
    )
    .await;

    assert_eq!(status, StatusCode::OK);
    let head_id = branch_head_id(&mut conn, "feature").expect("Branch has no head");
    assert_eq!(head_version_ids(&mut conn, head_id), source_versions);
}

// PATCH /v0/projects/{project}/branches/{branch} - a start point the branch already has keeps its
// head, and the same start point at a new hash gets a new head
// Kills an update that finds no current start point, and a start point that is given as the branch
// or the head that starts from it.
#[tokio::test]
async fn branches_update_to_an_unchanged_start_point_keeps_the_head() {
    let server = TestServer::new().await;
    let user = server
        .signup("Test User", "branchsamestart@example.com")
        .await;
    let org = server.create_org(&user, "Branch Same Start Org").await;
    let project = server
        .create_project(&user, &org, "Branch Same Start Project")
        .await;
    let path = format!("/v0/projects/{}/branches", project.slug);
    let feature_path = format!("{path}/feature");
    let mut conn = server.db_conn();
    let [hash, new_hash] = HASHES;

    let source = serde_json::json!({ "name": "source", "slug": "source" });
    let source = branch_json(&server, &user, http::Method::POST, &path, &source).await;
    let source_at = |number: i32, hash: &str| {
        serde_json::json!({
            "branch": source.get("uuid"),
            "head": source.pointer("/head/uuid"),
            "version": { "number": number, "hash": hash },
        })
    };
    seed_version(&mut conn, "source", 1, Some(hash));
    let start_point = serde_json::json!({ "branch": "source" });
    let feature =
        serde_json::json!({ "name": "feature", "slug": "feature", "start_point": start_point });
    let created = branch_json(&server, &user, http::Method::POST, &path, &feature).await;
    assert_eq!(
        created.pointer("/head/start_point"),
        Some(&source_at(1, hash))
    );

    let update = serde_json::json!({ "start_point": start_point });
    let same = branch_json(&server, &user, http::Method::PATCH, &feature_path, &update).await;
    assert_eq!(same.get("head"), created.get("head"));

    seed_version(&mut conn, "source", 2, Some(new_hash));
    let moved = branch_json(&server, &user, http::Method::PATCH, &feature_path, &update).await;
    assert_ne!(moved.pointer("/head/uuid"), created.pointer("/head/uuid"));
    assert_eq!(
        moved.pointer("/head/start_point"),
        Some(&source_at(2, new_hash))
    );
}

// PATCH /v0/projects/{project}/branches/{branch} - a start point deleted while the update reads it
// is no longer the branch's, so the branch gets a new head
// Kills an update that reads the start point's ID in one statement and its row in a later one,
// where the ID can name a later version of the same head.
#[tokio::test]
async fn branches_update_from_a_start_point_deleted_while_it_is_read_gets_a_new_head() {
    let server = TestServer::new().await;
    let user = server
        .signup("Test User", "branchdeletedstart@example.com")
        .await;
    let org = server.create_org(&user, "Branch Deleted Start Org").await;
    let project = server
        .create_project(&user, &org, "Branch Deleted Start Project")
        .await;
    let path = format!("/v0/projects/{}/branches", project.slug);
    let mut conn = server.db_conn();
    let [hash, later_hash] = HASHES;

    let source = serde_json::json!({ "name": "source", "slug": "source" });
    let source = branch_json(&server, &user, http::Method::POST, &path, &source).await;
    let held = seed_version(&mut conn, "source", 1, Some(hash));
    let start_point = serde_json::json!({ "branch": "source" });
    let feature =
        serde_json::json!({ "name": "feature", "slug": "feature", "start_point": start_point });
    let created = branch_json(&server, &user, http::Method::POST, &path, &feature).await;

    // The start point and the feature's copy of it, the 2 newest rows, go with their version.
    before_the_next_read(&server, "head_version", move || {
        conn.batch_execute("PRAGMA foreign_keys = ON")
            .expect("Failed to turn foreign keys on");
        diesel::delete(schema::version::table.filter(schema::version::hash.eq(hash)))
            .execute(&mut conn)
            .expect("Failed to delete the version");
        let later = seed_version(&mut conn, "source", 1, Some(later_hash));
        assert_eq!(later, held, "the later row has the ID");
    });
    let updated = branch_json(
        &server,
        &user,
        http::Method::PATCH,
        &format!("{path}/feature"),
        &serde_json::json!({ "start_point": start_point }),
    )
    .await;

    assert_ne!(
        updated.pointer("/head/uuid"),
        created.pointer("/head/uuid"),
        "{updated}"
    );
    assert_eq!(
        updated.pointer("/head/start_point"),
        Some(&serde_json::json!({
            "branch": source.get("uuid"),
            "head": source.pointer("/head/uuid"),
            "version": { "number": 1, "hash": later_hash },
        }))
    );
}

/// A branch name that is also a valid slug, and the other slug its branch is created with.
fn slug_shaped_name_and_slug() -> (String, String) {
    (
        "a".repeat(bencher_json::Slug::MAX_LEN),
        "t".repeat(bencher_json::Slug::MAX_LEN),
    )
}
