//! Shared test helpers for direct database manipulation.
//!
//! These helpers are used by both `api_projects` and `api_runners` integration tests.

use std::net::{Ipv4Addr, SocketAddr};

use bencher_github_client::GitHubClient;
use bencher_google_client::GoogleClient;
use bencher_json::{
    BranchName, BranchUuid, CiAccessUuid, CiToken, CiTokenHash, DateTime, HeadUuid, JobStatus,
    JobUuid, Jwt, JwtHash, MAX_METRIC_NAMES, MetricName, MetricUuid, OAuthAccessToken,
    OAuthAuthorizationUuid, OAuthClientId, OAuthGrantUuid, OAuthRefreshToken, OAuthResource,
    OAuthScopes, OAuthTokenHash, OrganizationUuid, ParameterSet, ProjectKey, ProjectKeyHash,
    ProjectKeyUuid, ProjectUuid, ReportUuid, RepositoryUrl, ResourceName, SsoUuid, TestbedUuid,
    TokenUuid, UserKeyUuid, UserUuid, VariantUuid, VersionUuid,
    organization::member,
    system::config::{JsonOAuthServer, JsonSmtp},
};
use bencher_rbac::{organization::Role as OrganizationRole, project::Role};
use bencher_schema::{
    context::{DbConnection, Messenger, OAuthServer},
    model::{
        project::{
            ci_access::{CiAccessId, InsertCiToken},
            project_setup::{QueryProjectSetup, SetupProgress, SetupRefusal, SetupRequest},
        },
        stored_json::StoredJson,
        user::{
            UserId,
            key::UserKeyId,
            oauth::{OAuthGrantId, OAuthTokenKind},
            oauth_authorization::NewOAuthAuthorization,
        },
    },
    schema,
};
use diesel::{
    Connection as _, ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _,
    connection::{InstrumentationEvent, SimpleConnection as _},
};
use http::StatusCode;
use tokio::net::TcpSocket;

use crate::{
    TestServer,
    github::{GITHUB_CLIENT_ID, GITHUB_CLIENT_SECRET},
    seed::{TestOrg, TestProject, TestUser},
};

/// Assert the answer to a write that another connection's lock held out past the busy timeout: a
/// retryable 503.
#[expect(clippy::expect_used, reason = "test helper reading the response")]
pub async fn assert_database_locked(resp: reqwest::Response) {
    let status = resp.status();
    let retry_after = resp.headers().get(http::header::RETRY_AFTER).cloned();
    let body: serde_json::Value = resp.json().await.expect("Failed to parse the error");
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    assert_eq!(
        retry_after.as_ref().and_then(|value| value.to_str().ok()),
        Some("1"),
        "{body}"
    );
    assert_eq!(
        body.get("error_code").and_then(serde_json::Value::as_str),
        Some("server_busy"),
        "{body}"
    );
    // An `issue_error` names its error ID on a line of its own below.
    assert_eq!(
        body.get("message")
            .and_then(serde_json::Value::as_str)
            .and_then(|message| message.lines().next()),
        Some("Service temporarily unavailable, please retry."),
        "{body}"
    );
}

/// An address on loopback that refuses every connection while the socket lives. The socket never
/// listens, and no other test gets its port.
#[expect(clippy::expect_used, reason = "test helper binding to loopback")]
pub fn refused_address() -> (TcpSocket, SocketAddr) {
    let socket = TcpSocket::new_v4().expect("Failed to open a socket");
    socket
        .bind((Ipv4Addr::LOCALHOST, 0).into())
        .expect("Failed to bind to loopback");
    let address = socket.local_addr().expect("No address");
    (socket, address)
}

/// Panic once, as `conn` starts its next statement that holds `sql`.
pub fn panic_at_the_next(conn: &mut DbConnection, sql: &'static str) {
    panic_at_the_nth(conn, sql, 1);
}

/// Panic once, as `conn` starts the `nth` of its statements that hold `sql`, counted from 1.
#[expect(clippy::panic, reason = "test helper that injects a panic")]
pub fn panic_at_the_nth(conn: &mut DbConnection, sql: &'static str, nth: usize) {
    at_the_nth(conn, sql, nth, || panic!("injected panic"));
}

/// Call `act` as `conn` starts the `nth` of its statements that hold `sql`, counted from 1.
pub fn at_the_nth<F>(conn: &mut DbConnection, sql: &'static str, nth: usize, mut act: F)
where
    F: FnMut() + Send + 'static,
{
    let mut started = 0;
    conn.set_instrumentation(move |event: InstrumentationEvent<'_>| {
        if let InstrumentationEvent::StartQuery { query, .. } = event
            && query.to_string().contains(sql)
        {
            started += 1;
            if started == nth {
                act();
            }
        }
    });
}

/// Panic every time `conn` starts a statement that holds `sql`.
#[expect(clippy::panic, reason = "test helper that injects a panic")]
pub fn panic_at_each(conn: &mut DbConnection, sql: &'static str) {
    conn.set_instrumentation(move |event: InstrumentationEvent<'_>| {
        if let InstrumentationEvent::StartQuery { query, .. } = event
            && query.to_string().contains(sql)
        {
            panic!("injected panic");
        }
    });
}

/// Panic every time `conn` starts a statement that holds `sql`, and again as it rolls back the `nth`
/// of them, counted from 1, which leaves that one's transaction open.
pub fn panic_and_leave_open_the_nth(conn: &mut DbConnection, sql: &'static str, nth: usize) {
    let mut started = 0;
    conn.set_instrumentation(move |event: InstrumentationEvent<'_>| {
        let starts = matches!(
            &event,
            InstrumentationEvent::StartQuery { query, .. } if query.to_string().contains(sql)
        );
        if starts {
            started += 1;
        }
        let rolls_back =
            started == nth && matches!(event, InstrumentationEvent::RollbackTransaction { .. });
        assert!(!starts && !rolls_back, "injected panic");
    });
}

/// Assert that no transaction is open on `conn`, which every later write would join and none commit.
#[expect(clippy::expect_used, reason = "test helper checking a connection")]
pub fn assert_no_open_transaction(conn: &mut DbConnection) {
    conn.batch_execute("BEGIN IMMEDIATE; ROLLBACK")
        .expect("a transaction is open on the connection");
}

/// Fixed base timestamp for deterministic tests (Unix epoch + 1 billion seconds).
#[expect(clippy::expect_used, reason = "test helper creating fixed timestamp")]
pub fn base_timestamp() -> DateTime {
    DateTime::try_from(1_000_000_000i64).expect("valid timestamp")
}

/// Get `project_id` from project slug.
#[expect(clippy::expect_used, reason = "test helper querying project ID")]
pub fn get_project_id(server: &TestServer, project_slug: &str) -> i32 {
    let mut conn = server.db_conn();
    schema::project::table
        .filter(schema::project::slug.eq(project_slug))
        .filter(schema::project::deleted.is_null())
        .select(schema::project::id)
        .first(&mut conn)
        .expect("Failed to get project ID")
}

/// Create the empty variant that every benchmark is born with.
///
/// Benchmarks inserted directly into the database bypass `QueryBenchmark::create`,
/// so they need the birth invariant applied by hand.
#[expect(clippy::expect_used, reason = "test helper inserting a variant")]
pub fn create_empty_variant(conn: &mut DbConnection, benchmark_id: i32) -> i32 {
    let now = base_timestamp();

    let variant_uuid = VariantUuid::new();
    diesel::insert_into(schema::variant::table)
        .values((
            schema::variant::uuid.eq(&variant_uuid),
            schema::variant::benchmark_id.eq(benchmark_id),
            schema::variant::parameters.eq(ParameterSet::default()),
            schema::variant::created.eq(&now),
            schema::variant::modified.eq(&now),
        ))
        .execute(&mut *conn)
        .expect("Failed to insert variant");

    schema::variant::table
        .filter(schema::variant::uuid.eq(&variant_uuid))
        .select(schema::variant::id)
        .first(&mut *conn)
        .expect("Failed to get variant ID")
}

/// Get a benchmark's empty variant.
#[expect(clippy::expect_used, reason = "test helper querying a variant")]
pub fn get_empty_variant(conn: &mut DbConnection, benchmark_id: i32) -> i32 {
    schema::variant::table
        .filter(schema::variant::benchmark_id.eq(benchmark_id))
        .filter(schema::variant::parameters.eq(ParameterSet::default()))
        .select(schema::variant::id)
        .first(&mut *conn)
        .expect("Failed to get empty variant")
}

/// Create minimal test infrastructure (testbed, version, branch, head, report).
/// Returns the report ID. Uses a deterministic timestamp.
#[expect(
    clippy::expect_used,
    reason = "test helper inserting test infrastructure"
)]
pub fn create_test_report(server: &TestServer, project_id: i32) -> i32 {
    let mut conn = server.db_conn();
    let now = base_timestamp();

    let testbed_uuid = TestbedUuid::new();
    diesel::insert_into(schema::testbed::table)
        .values((
            schema::testbed::uuid.eq(&testbed_uuid),
            schema::testbed::project_id.eq(project_id),
            schema::testbed::name.eq("test-testbed"),
            schema::testbed::slug.eq(&format!("test-testbed-{testbed_uuid}")),
            schema::testbed::created.eq(&now),
            schema::testbed::modified.eq(&now),
        ))
        .execute(&mut conn)
        .expect("Failed to insert testbed");
    let testbed_id: i32 = schema::testbed::table
        .filter(schema::testbed::uuid.eq(&testbed_uuid))
        .select(schema::testbed::id)
        .first(&mut conn)
        .expect("Failed to get testbed ID");

    let version_uuid = VersionUuid::new();
    diesel::insert_into(schema::version::table)
        .values((
            schema::version::uuid.eq(&version_uuid),
            schema::version::project_id.eq(project_id),
            schema::version::number.eq(1),
        ))
        .execute(&mut conn)
        .expect("Failed to insert version");
    let version_id: i32 = schema::version::table
        .filter(schema::version::uuid.eq(&version_uuid))
        .select(schema::version::id)
        .first(&mut conn)
        .expect("Failed to get version ID");

    let branch_uuid = BranchUuid::new();
    diesel::insert_into(schema::branch::table)
        .values((
            schema::branch::uuid.eq(&branch_uuid),
            schema::branch::project_id.eq(project_id),
            schema::branch::name.eq("main"),
            schema::branch::slug.eq(&format!("main-{branch_uuid}")),
            schema::branch::created.eq(&now),
            schema::branch::modified.eq(&now),
        ))
        .execute(&mut conn)
        .expect("Failed to insert branch");
    let branch_id: i32 = schema::branch::table
        .filter(schema::branch::uuid.eq(&branch_uuid))
        .select(schema::branch::id)
        .first(&mut conn)
        .expect("Failed to get branch ID");

    let head_uuid = HeadUuid::new();
    diesel::insert_into(schema::head::table)
        .values((
            schema::head::uuid.eq(&head_uuid),
            schema::head::branch_id.eq(branch_id),
            schema::head::created.eq(&now),
        ))
        .execute(&mut conn)
        .expect("Failed to insert head");
    let head_id: i32 = schema::head::table
        .filter(schema::head::uuid.eq(&head_uuid))
        .select(schema::head::id)
        .first(&mut conn)
        .expect("Failed to get head ID");

    let report_uuid = ReportUuid::new();
    diesel::insert_into(schema::report::table)
        .values((
            schema::report::uuid.eq(&report_uuid),
            schema::report::project_id.eq(project_id),
            schema::report::head_id.eq(head_id),
            schema::report::version_id.eq(version_id),
            schema::report::testbed_id.eq(testbed_id),
            schema::report::adapter.eq(0),
            schema::report::start_time.eq(&now),
            schema::report::end_time.eq(&now),
            schema::report::created.eq(&now),
        ))
        .execute(&mut conn)
        .expect("Failed to insert report");

    schema::report::table
        .filter(schema::report::uuid.eq(&report_uuid))
        .select(schema::report::id)
        .first(&mut conn)
        .expect("Failed to get report ID")
}

/// A project of a claimed organization, with a valid license if `licensed`.
pub async fn plan_project(
    server: &TestServer,
    label: &str,
    licensed: bool,
) -> (TestUser, TestProject) {
    let user = server
        .signup("Test User", &format!("plan-{label}@example.com"))
        .await;
    let org = server.create_org(&user, &format!("Plan {label} Org")).await;
    if licensed {
        server.license_org(&user, &org).await;
    }
    let project = server
        .create_v0_project(&user, &org, &format!("Plan {label} Project"))
        .await;
    (user, project)
}

/// A project of a claimed organization whose license expired a day ago, written straight into
/// the database since the API refuses an expired license.
pub async fn expired_license_project(server: &TestServer, label: &str) -> (TestUser, TestProject) {
    use crate::license::{DAY, TEST_LICENSE_SERIES, after, sign_license};

    let user = server
        .signup("Test User", &format!("plan-{label}@example.com"))
        .await;
    let org = server.create_org(&user, &format!("Plan {label} Org")).await;
    let now = server.now();
    server.store_license(
        &org,
        &sign_license(
            org.uuid,
            TEST_LICENSE_SERIES,
            after(now, -400 * DAY),
            after(now, -31 * DAY),
        ),
    );
    let project = server
        .create_v0_project(&user, &org, &format!("Plan {label} Project"))
        .await;
    (user, project)
}

/// Post a report of `iterations` metrics that ends now, inside the daily metrics window.
#[expect(clippy::expect_used, reason = "test helper posting a report")]
pub async fn post_metrics(
    server: &TestServer,
    user: &TestUser,
    project: &TestProject,
    branch: &BranchName,
    iterations: usize,
) -> (StatusCode, String) {
    let project_slug: &str = project.slug.as_ref();
    let now = DateTime::now();
    let resp = server
        .client
        .post(server.api_url(&format!("/v0/projects/{project_slug}/reports")))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&serde_json::json!({
            "branch": branch,
            "testbed": "localhost",
            "start_time": now,
            "end_time": now,
            "results": vec!["{\"bench\": {\"latency\": {\"value\": 1.0}}}"; iterations],
        }))
        .send()
        .await
        .expect("Request failed");
    let status = resp.status();
    (status, resp.text().await.expect("Failed to read response"))
}

/// Post a report of one iteration with `series` benchmarks of one measure, which is `series`
/// Benchmark Series on the `localhost` testbed.
#[expect(clippy::expect_used, reason = "test helper posting a report")]
pub async fn post_series(
    server: &TestServer,
    user: &TestUser,
    project: &TestProject,
    series: usize,
) -> (StatusCode, String) {
    let project_slug: &str = project.slug.as_ref();
    let now = server.now();
    let results = (0..series)
        .map(|index| {
            (
                format!("bench_{index}"),
                serde_json::json!({ "latency": { "value": 1.0 } }),
            )
        })
        .collect::<serde_json::Map<_, _>>();
    let resp = server
        .client
        .post(server.api_url(&format!("/v0/projects/{project_slug}/reports")))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&serde_json::json!({
            "branch": "main",
            "testbed": "localhost",
            "start_time": now,
            "end_time": now,
            "results": [serde_json::Value::Object(results).to_string()],
        }))
        .send()
        .await
        .expect("Request failed");
    let status = resp.status();
    (status, resp.text().await.expect("Failed to read response"))
}

/// `minutes` of bare metal that `organization` was billed for at `created`, seeded straight into the
/// database.
#[expect(clippy::expect_used, reason = "test helper seeding runner minutes")]
pub fn seed_runner_minutes(
    server: &TestServer,
    organization: &TestOrg,
    created: DateTime,
    minutes: i32,
) {
    let mut conn = server.db_conn();
    diesel::insert_into(schema::runner_minute::table)
        .values((
            schema::runner_minute::organization_id.eq(organization_id(&mut conn, organization)),
            schema::runner_minute::minutes.eq(minutes),
            schema::runner_minute::created.eq(created),
        ))
        .execute(&mut conn)
        .expect("Failed to insert the runner minutes");
}

/// Give the project a CI access that the user granted, in place of any other, and make it the
/// sender of these reports, straight in the database.
#[expect(clippy::expect_used, reason = "test helper seeding a CI access")]
pub fn seed_ci_reports(
    server: &TestServer,
    project: ProjectUuid,
    user: UserUuid,
    reports: &[ReportUuid],
) -> CiAccessUuid {
    let uuid = CiAccessUuid::new();
    let mut conn = server.db_conn();
    diesel::sql_query("UPDATE ci_access SET ended = 0, end_reason = 1 WHERE ended IS NULL")
        .execute(&mut conn)
        .expect("Failed to end the other CI access");
    diesel::sql_query(format!(
        "INSERT INTO ci_access
            (uuid, project_id, user_id, issuer, repository_id, owner_id, full_name, created)
        SELECT '{uuid}', project.id, user.id, 'https://token.actions.githubusercontent.com', 1, 2,
            'acme/widgets', 0
        FROM project, user WHERE project.uuid = '{project}' AND user.uuid = '{user}'"
    ))
    .execute(&mut conn)
    .expect("Failed to insert a CI access");
    for report in reports {
        diesel::sql_query(format!(
            "UPDATE report SET user_id = NULL, project_key_id = NULL,
                ci_access_id = (SELECT id FROM ci_access WHERE uuid = '{uuid}')
            WHERE uuid = '{report}'"
        ))
        .execute(&mut conn)
        .expect("Failed to set the report's sender");
    }
    uuid
}

/// Give the project a CI access that the user granted and that a job has used, in place of any
/// other, and a token of it, straight in the database.
#[expect(clippy::expect_used, reason = "test helper seeding a CI token")]
pub fn seed_ci_token(server: &TestServer, project: ProjectUuid, user: UserUuid) -> CiToken {
    let access = seed_ci_reports(server, project, user, &[]);
    let token = CiToken::generate();
    let mut conn = server.db_conn();
    let now = DateTime::now();
    let access = schema::ci_access::table.filter(schema::ci_access::uuid.eq(access));
    diesel::update(access)
        .set(schema::ci_access::last_used.eq(now))
        .execute(&mut conn)
        .expect("Failed to use the CI access");
    let access: CiAccessId = access
        .select(schema::ci_access::id)
        .first(&mut conn)
        .expect("Failed to read the CI access");
    diesel::insert_into(schema::ci_token::table)
        .values(InsertCiToken {
            ci_access_id: access,
            token_hash: CiTokenHash::from(&token),
            pull_request: None,
            created: now,
            expiration: DateTime::try_from(now.timestamp() + 900).expect("Invalid expiration"),
        })
        .execute(&mut conn)
        .expect("Failed to insert a CI token");
    token
}

/// A setup that the user approves now for the project, with `main` as its default branch, before it is
/// written. A checkout with no remote has no repository.
#[expect(clippy::expect_used, reason = "test helper reading IDs")]
pub fn setup_approval(
    server: &TestServer,
    project: &TestProject,
    user: &TestUser,
    repository: Option<&str>,
) -> QueryProjectSetup {
    let conn = &mut server.db_conn();
    let url: Option<RepositoryUrl> = repository.map(|url| url.parse().expect("Invalid repository"));
    let now = server.now();
    QueryProjectSetup {
        project_id: schema::project::table
            .filter(schema::project::uuid.eq(project.uuid))
            .select(schema::project::id)
            .first(conn)
            .expect("No project"),
        repository: url.as_ref().map(RepositoryUrl::key),
        repository_url: url,
        repository_id: None,
        default_branch: Some("main".parse().expect("Invalid branch")),
        directory: None,
        push: Some(true),
        agent: None,
        user_id: schema::user::table
            .filter(schema::user::uuid.eq(user.uuid))
            .select(schema::user::id)
            .first(conn)
            .expect("No user"),
        grant_id: None,
        wanted: None,
        install_requested: None,
        installed: None,
        approved: now,
        progress: SetupProgress::start(now),
        modified: now,
    }
}

/// The progress of a setup that began at `started`, has come as far as one can, and was closed by the
/// user.
///
/// Its key, and the report of its baseline and its comparison, are seeded straight into the database,
/// once for each project.
#[expect(clippy::expect_used, reason = "test helper seeding a setup")]
pub fn seed_setup_progress(
    server: &TestServer,
    project: &TestProject,
    user: &TestUser,
    started: DateTime,
) -> SetupProgress {
    let project_id = get_project_id(server, project.slug.as_ref());
    create_test_report(server, project_id);
    let conn = &mut server.db_conn();
    let report_id = schema::report::table
        .filter(schema::report::project_id.eq(project_id))
        .select(schema::report::id)
        .first(conn)
        .expect("No report");
    let uuid = ProjectKeyUuid::new();
    diesel::insert_into(schema::project_key::table)
        .values((
            schema::project_key::uuid.eq(uuid),
            schema::project_key::project_id.eq(project_id),
            schema::project_key::name.eq("setup"),
            schema::project_key::key_hash.eq(ProjectKeyHash::from(&ProjectKey::generate())),
            schema::project_key::creation.eq(started),
            schema::project_key::expiration.eq(started),
        ))
        .execute(conn)
        .expect("Failed to insert the key");
    let project_key_id = schema::project_key::table
        .filter(schema::project_key::uuid.eq(uuid))
        .select(schema::project_key::id)
        .first(conn)
        .expect("No key");
    let user_id = schema::user::table
        .filter(schema::user::uuid.eq(user.uuid))
        .select(schema::user::id)
        .first(conn)
        .expect("No user");
    SetupProgress {
        project_key_id: Some(project_key_id),
        key_used: Some(started),
        started,
        last_request: Some(started),
        refusal: Some(StoredJson(SetupRefusal {
            request: SetupRequest::Exchange,
            code: "ci_access_not_found".to_owned(),
            at: started,
            repository: None,
        })),
        baseline: Some(started),
        baseline_report_id: Some(report_id),
        checked: Some(started),
        checked_report_id: Some(report_id),
        closed: Some(started),
        closed_by: Some(user_id),
    }
}

/// Set the project's visibility straight in the database.
#[expect(clippy::expect_used, reason = "test helper setting a visibility")]
pub fn set_visibility(
    server: &TestServer,
    project: &TestProject,
    visibility: bencher_json::project::Visibility,
) {
    diesel::update(schema::project::table.filter(schema::project::uuid.eq(project.uuid)))
        .set(schema::project::visibility.eq(visibility))
        .execute(&mut server.db_conn())
        .expect("Failed to set the project visibility");
}

/// A user API token seeded directly into the database.
pub struct TestToken {
    pub uuid: TokenUuid,
    pub token: Jwt,
}

/// Seed a user API token directly into the database.
/// The `POST /v0/users/{user}/tokens` endpoint is deprecated and always fails,
/// so tests for the remaining token endpoints must seed tokens at the DB layer.
#[expect(clippy::expect_used, reason = "test helper minting a user API token")]
pub fn seed_token(server: &TestServer, user: &TestUser, name: &str) -> TestToken {
    // Each name mints its own JWT, so two tokens seeded for a user in one second differ.
    let nonce = name.bytes().fold(0u32, |hash, byte| {
        hash.wrapping_mul(31).wrapping_add(byte.into())
    }) % 1_000_000;
    let jwt = server
        .token_key()
        .new_api_key(user.email.clone(), u32::MAX - nonce)
        .expect("Failed to mint user API token");
    let now = server.context().clock.now().timestamp();
    let expiration = DateTime::try_from(now + i64::from(u32::MAX)).expect("Invalid expiration");
    let uuid = seed_token_jwt(server, user, name, &jwt, expiration);
    TestToken { uuid, token: jwt }
}

/// Seed a user API token for `user` that holds `jwt` and expires at `expiration`,
/// whatever the JWT itself says.
#[expect(clippy::expect_used, reason = "test helper inserting a user API token")]
pub fn seed_token_jwt(
    server: &TestServer,
    user: &TestUser,
    name: &str,
    jwt: &Jwt,
    expiration: DateTime,
) -> TokenUuid {
    let mut conn = server.db_conn();

    let name: ResourceName = name.parse().expect("Invalid token name");
    let user_id: UserId = schema::user::table
        .filter(schema::user::uuid.eq(&user.uuid))
        .select(schema::user::id)
        .first(&mut conn)
        .expect("Failed to get user ID");

    let uuid = TokenUuid::new();
    diesel::insert_into(schema::token::table)
        .values((
            schema::token::uuid.eq(&uuid),
            schema::token::user_id.eq(user_id),
            schema::token::name.eq(&name),
            schema::token::jwt_hash.eq(JwtHash::from(jwt)),
            schema::token::creation.eq(server.context().clock.now()),
            schema::token::expiration.eq(expiration),
        ))
        .execute(&mut conn)
        .expect("Failed to insert token");

    uuid
}

/// When the user API token was last used, as its row records it.
#[expect(clippy::expect_used, reason = "test helper reading a user API token")]
pub fn token_last_used(server: &TestServer, token: TokenUuid) -> Option<DateTime> {
    schema::token::table
        .filter(schema::token::uuid.eq(token))
        .select(schema::token::last_used)
        .first(&mut server.db_conn())
        .expect("Failed to read the token")
}

/// A key with the test server's secret that issues tokens as `issuer`, which the server is not.
#[expect(
    clippy::expect_used,
    reason = "test helper with the default secret key"
)]
pub fn token_key_issued_by(issuer: &str) -> bencher_token::TokenKey {
    bencher_token::TokenKey::new(issuer.to_owned(), &bencher_token::DEFAULT_SECRET_KEY)
        .expect("Invalid secret key")
}

/// The issuer of the OAuth server that tests configure.
pub const OAUTH_ISSUER: &str = "https://api.example.com";

/// A test key for signing ID tokens, never used anywhere else.
pub const OAUTH_SIGNING_KEY: &str =
    include_str!("../../bencher_token/src/test/oauth_signing_key.pem");

/// An OAuth server for [`OAUTH_ISSUER`], serving only its default resource.
#[expect(clippy::expect_used, reason = "test helper parsing a fixed config")]
pub fn oauth_server() -> OAuthServer {
    serde_json::from_value::<JsonOAuthServer>(serde_json::json!({ "issuer": OAUTH_ISSUER }))
        .expect("Invalid OAuth config")
        .try_into()
        .expect("Invalid OAuth server")
}

/// The resource [`oauth_server`] serves: the issuer's MCP endpoint.
#[expect(clippy::expect_used, reason = "test helper parsing a fixed URL")]
pub fn oauth_resource() -> OAuthResource {
    format!("{OAUTH_ISSUER}/mcp")
        .parse()
        .expect("Invalid OAuth resource")
}

/// An app's request to connect, seeded directly into the database as `/oauth/authorize` leaves
/// one, pending from `now`.
#[expect(
    clippy::expect_used,
    reason = "test helper inserting an OAuth authorization"
)]
pub fn seed_oauth_authorization(server: &TestServer, now: DateTime) -> OAuthAuthorizationUuid {
    NewOAuthAuthorization {
        client_id: "https://client.example/oauth/client.json"
            .parse()
            .expect("Invalid client ID"),
        client_name: "Example Client".parse().expect("Invalid client name"),
        device: None,
        redirect_uri: "https://client.example/callback"
            .parse()
            .expect("Invalid redirect URI"),
        scope: "projects:read".parse().expect("Invalid scope"),
        resource: oauth_resource(),
        code_challenge: "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
            .parse()
            .expect("Invalid code challenge"),
        state: None,
        nonce: None,
        max_age: None,
        refresh: false,
    }
    .insert(&mut server.db_conn(), now)
    .expect("Failed to insert OAuth authorization")
}

/// The Bencher CLI's request to connect, seeded directly into the database as `/oauth/authorize`
/// leaves one, pending from `now`.
#[expect(
    clippy::expect_used,
    reason = "test helper inserting an OAuth authorization"
)]
pub fn seed_cli_authorization(server: &TestServer, now: DateTime) -> OAuthAuthorizationUuid {
    cli_authorization()
        .insert(&mut server.db_conn(), now)
        .expect("Failed to insert OAuth authorization")
}

/// What the Bencher CLI asks for in its request to connect.
#[expect(clippy::expect_used, reason = "test helper parsing fixed values")]
pub fn cli_authorization() -> NewOAuthAuthorization {
    NewOAuthAuthorization {
        client_id: OAuthClientId::bencher_cli(),
        client_name: "Bencher CLI".parse().expect("Invalid client name"),
        device: Some("ada-macbook".parse().expect("Invalid device")),
        redirect_uri: "http://127.0.0.1:53682/callback"
            .parse()
            .expect("Invalid redirect URI"),
        scope: "user".parse().expect("Invalid scope"),
        resource: "http://localhost:6610".parse().expect("Invalid resource"),
        code_challenge: "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
            .parse()
            .expect("Invalid code challenge"),
        state: None,
        nonce: None,
        max_age: None,
        refresh: true,
    }
}

/// A GitHub client with the test app's credentials. A test that has it call GitHub first gives it
/// a fake GitHub with `with_base_url`.
#[expect(clippy::expect_used, reason = "test helper parsing fixed credentials")]
pub fn github_client() -> GitHubClient {
    GitHubClient::new(
        GITHUB_CLIENT_ID.parse().expect("Invalid client ID"),
        GITHUB_CLIENT_SECRET.parse().expect("Invalid client secret"),
    )
}

/// A GitHub client with the test app's credentials, on `host`.
#[expect(clippy::expect_used, reason = "test helper parsing fixed credentials")]
pub fn github_client_on(host: &bencher_github_client::GitHubHost) -> GitHubClient {
    GitHubClient::new_with_host(
        GITHUB_CLIENT_ID.parse().expect("Invalid client ID"),
        GITHUB_CLIENT_SECRET.parse().expect("Invalid client secret"),
        host,
    )
}

/// A Google sign-in client with test credentials: it builds sign-in URLs, never calling Google.
#[expect(clippy::expect_used, reason = "test helper parsing fixed credentials")]
pub fn google_client() -> GoogleClient {
    GoogleClient::new(
        "test-client".parse().expect("Invalid client ID"),
        "test-secret".parse().expect("Invalid client secret"),
        "http://localhost:3000/auth/google"
            .parse()
            .expect("Invalid redirect URL"),
    )
}

/// An OAuth grant seeded directly into the database, as the token endpoint leaves one.
pub struct TestOAuthGrant {
    pub uuid: OAuthGrantUuid,
    pub access_token: OAuthAccessToken,
    pub refresh_token: OAuthRefreshToken,
}

/// Seed an OAuth grant for `user`, issued at `now` with an access and a refresh token,
/// and approved with `user_key` when one is given.
#[expect(clippy::expect_used, reason = "test helper inserting an OAuth grant")]
pub fn seed_oauth_grant(
    server: &TestServer,
    user: &TestUser,
    scopes: &OAuthScopes,
    resource: &OAuthResource,
    user_key: Option<UserKeyUuid>,
    now: DateTime,
) -> TestOAuthGrant {
    const HOUR: i64 = 60 * 60;
    const DAY: i64 = 24 * HOUR;
    let later =
        |seconds: i64| DateTime::try_from(now.timestamp() + seconds).expect("Invalid expiration");

    let mut conn = server.db_conn();
    let user_id: UserId = schema::user::table
        .filter(schema::user::uuid.eq(&user.uuid))
        .select(schema::user::id)
        .first(&mut conn)
        .expect("Failed to get user ID");
    let user_key_id: Option<UserKeyId> = user_key.map(|uuid| {
        schema::user_key::table
            .filter(schema::user_key::uuid.eq(uuid))
            .select(schema::user_key::id)
            .first(&mut conn)
            .expect("Failed to get user key ID")
    });

    let uuid = OAuthGrantUuid::new();
    diesel::insert_into(schema::oauth_grant::table)
        .values((
            schema::oauth_grant::uuid.eq(uuid),
            schema::oauth_grant::user_id.eq(user_id),
            schema::oauth_grant::user_key_id.eq(user_key_id),
            schema::oauth_grant::client_id.eq("https://client.example/oauth/client.json"),
            schema::oauth_grant::client_name.eq("Example Client"),
            schema::oauth_grant::scope.eq(scopes),
            schema::oauth_grant::resource.eq(resource),
            schema::oauth_grant::created.eq(now),
            schema::oauth_grant::modified.eq(now),
            schema::oauth_grant::expiration.eq(later(365 * DAY)),
        ))
        .execute(&mut conn)
        .expect("Failed to insert OAuth grant");
    let grant_id: OAuthGrantId = schema::oauth_grant::table
        .filter(schema::oauth_grant::uuid.eq(uuid))
        .select(schema::oauth_grant::id)
        .first(&mut conn)
        .expect("Failed to get OAuth grant ID");

    let access_token = OAuthAccessToken::generate();
    let refresh_token = OAuthRefreshToken::generate();
    for (kind, token_hash, expiration) in [
        (
            OAuthTokenKind::Access,
            OAuthTokenHash::from(&access_token),
            later(HOUR),
        ),
        (
            OAuthTokenKind::Refresh,
            OAuthTokenHash::from(&refresh_token),
            later(30 * DAY),
        ),
    ] {
        diesel::insert_into(schema::oauth_token::table)
            .values((
                schema::oauth_token::grant_id.eq(grant_id),
                schema::oauth_token::kind.eq(kind),
                schema::oauth_token::token_hash.eq(token_hash),
                schema::oauth_token::created.eq(now),
                schema::oauth_token::expiration.eq(expiration),
            ))
            .execute(&mut conn)
            .expect("Failed to insert OAuth token");
    }

    TestOAuthGrant {
        uuid,
        access_token,
        refresh_token,
    }
}

/// Seed a sign-in of the Bencher CLI for `user`, as [`seed_oauth_grant`] seeds an outside app's.
#[expect(clippy::expect_used, reason = "test helper updating an OAuth grant")]
pub fn seed_cli_grant(
    server: &TestServer,
    user: &TestUser,
    scopes: &OAuthScopes,
    user_key: Option<UserKeyUuid>,
    now: DateTime,
) -> TestOAuthGrant {
    let resource = "http://localhost:6610".parse().expect("Invalid resource");
    let grant = seed_oauth_grant(server, user, scopes, &resource, user_key, now);
    diesel::update(schema::oauth_grant::table.filter(schema::oauth_grant::uuid.eq(grant.uuid)))
        .set(schema::oauth_grant::client_id.eq(OAuthClientId::bencher_cli()))
        .execute(&mut server.db_conn())
        .expect("Failed to make the grant the CLI's");
    grant
}

/// Give a user a role on a project directly in the database, since the API stores only the
/// Maintainer role.
#[expect(clippy::expect_used, reason = "test helper granting a project role")]
pub fn grant_project_role(server: &TestServer, user: &TestUser, project_slug: &str, role: Role) {
    let mut conn = server.db_conn();
    let user_id: UserId = schema::user::table
        .filter(schema::user::uuid.eq(&user.uuid))
        .select(schema::user::id)
        .first(&mut conn)
        .expect("Failed to get user ID");
    let now = base_timestamp();
    diesel::insert_into(schema::project_role::table)
        .values((
            schema::project_role::user_id.eq(user_id),
            schema::project_role::project_id.eq(get_project_id(server, project_slug)),
            schema::project_role::role.eq(role.to_string()),
            schema::project_role::created.eq(&now),
            schema::project_role::modified.eq(&now),
        ))
        .execute(&mut conn)
        .expect("Failed to grant the project role");
}

/// Give a user a role in an organization directly in the database.
#[expect(
    clippy::expect_used,
    reason = "test helper granting an organization role"
)]
pub fn grant_organization_role(
    server: &TestServer,
    user: &TestUser,
    organization: &TestOrg,
    role: OrganizationRole,
) {
    let mut conn = server.db_conn();
    let user_id: UserId = schema::user::table
        .filter(schema::user::uuid.eq(&user.uuid))
        .select(schema::user::id)
        .first(&mut conn)
        .expect("Failed to get user ID");
    let organization_id: i32 = schema::organization::table
        .filter(schema::organization::uuid.eq(organization.uuid.to_string()))
        .select(schema::organization::id)
        .first(&mut conn)
        .expect("Failed to get organization ID");
    let now = base_timestamp();
    diesel::insert_into(schema::organization_role::table)
        .values((
            schema::organization_role::user_id.eq(user_id),
            schema::organization_role::organization_id.eq(organization_id),
            schema::organization_role::role.eq(role.to_string()),
            schema::organization_role::created.eq(&now),
            schema::organization_role::modified.eq(&now),
        ))
        .execute(&mut conn)
        .expect("Failed to grant the organization role");
}

/// The organizations a user holds a role in.
#[expect(
    clippy::expect_used,
    reason = "test helper querying organization roles"
)]
pub fn user_organizations(server: &TestServer, user: UserUuid) -> Vec<OrganizationUuid> {
    schema::organization_role::table
        .inner_join(schema::user::table)
        .inner_join(schema::organization::table)
        .filter(schema::user::uuid.eq(user))
        .select(schema::organization::uuid)
        .load(&mut server.db_conn())
        .expect("Failed to get organization roles")
}

/// Each user who holds a role in an organization, with that role, in the order they got it.
#[expect(
    clippy::expect_used,
    reason = "test helper querying organization roles"
)]
pub fn organization_roles(
    server: &TestServer,
    organization: OrganizationUuid,
) -> Vec<(UserUuid, member::OrganizationRole)> {
    schema::organization_role::table
        .inner_join(schema::user::table)
        .inner_join(schema::organization::table)
        .filter(schema::organization::uuid.eq(organization))
        .order(schema::organization_role::id)
        .select((schema::user::uuid, schema::organization_role::role))
        .load(&mut server.db_conn())
        .expect("Failed to get organization roles")
}

#[expect(clippy::expect_used, reason = "test helper querying an organization")]
fn organization_id(conn: &mut DbConnection, organization: &TestOrg) -> i32 {
    schema::organization::table
        .filter(schema::organization::uuid.eq(organization.uuid.to_string()))
        .select(schema::organization::id)
        .first(conn)
        .expect("Failed to get organization ID")
}

/// A metered plan row for `subscription`, as an attach leaves it, written straight into the
/// database.
#[expect(clippy::expect_used, reason = "test helper inserting a plan")]
pub fn insert_metered_plan(server: &TestServer, organization: &TestOrg, subscription: &str) {
    let mut conn = server.db_conn();
    let now = base_timestamp();
    diesel::insert_into(schema::plan::table)
        .values((
            schema::plan::organization_id.eq(organization_id(&mut conn, organization)),
            schema::plan::metered_plan.eq(subscription),
            schema::plan::bare_metal_alert.eq(0),
            schema::plan::created.eq(&now),
            schema::plan::modified.eq(&now),
        ))
        .execute(&mut conn)
        .expect("Failed to insert the plan");
}

/// A licensed plan row for `subscription`, a Self-Hosted deal that the organization buys on
/// Bencher Cloud, holding `license`, as an attach leaves it, written straight into the database.
#[expect(clippy::expect_used, reason = "test helper inserting a plan")]
pub fn insert_licensed_plan(
    server: &TestServer,
    organization: &TestOrg,
    subscription: &str,
    license: &Jwt,
) {
    let mut conn = server.db_conn();
    let now = base_timestamp();
    diesel::insert_into(schema::plan::table)
        .values((
            schema::plan::organization_id.eq(organization_id(&mut conn, organization)),
            schema::plan::licensed_plan.eq(subscription),
            schema::plan::license.eq(license),
            schema::plan::bare_metal_alert.eq(0),
            schema::plan::created.eq(&now),
            schema::plan::modified.eq(&now),
        ))
        .execute(&mut conn)
        .expect("Failed to insert the plan");
}

/// A messenger whose SMTP server refuses every connection while the socket lives.
#[expect(clippy::expect_used, reason = "test helper building a messenger")]
pub fn unreachable_smtp() -> (TcpSocket, Messenger) {
    let (socket, address) = refused_address();
    let smtp: JsonSmtp = serde_json::from_value(serde_json::json!({
        "hostname": "127.0.0.1",
        "port": address.port(),
        "username": "bencher",
        "secret": "an-smtp-secret",
        "from_name": "Bencher",
        "from_email": "bencher@example.com",
    }))
    .expect("Invalid SMTP config");
    (socket, Messenger::from(Some(smtp)))
}

/// A usage alert as the server recorded it.
#[derive(Debug)]
pub struct TestUsageAlert {
    pub organization: OrganizationUuid,
    pub period_start: DateTime,
    pub period_end: DateTime,
    pub mark: i64,
    pub facts: serde_json::Value,
    pub created: DateTime,
    /// The address of each user it is still to be sent to.
    pub emails: Vec<String>,
}

/// Every usage alert, in the order they were recorded.
#[expect(clippy::expect_used, reason = "test helper querying usage alerts")]
pub fn usage_alerts(server: &TestServer) -> Vec<TestUsageAlert> {
    let mut conn = server.db_conn();
    schema::usage_alert::table
        .inner_join(schema::organization::table)
        .order(schema::usage_alert::id)
        .select((
            schema::usage_alert::id,
            schema::organization::uuid,
            schema::usage_alert::period_start,
            schema::usage_alert::period_end,
            schema::usage_alert::mark,
            schema::usage_alert::facts,
            schema::usage_alert::created,
        ))
        .load::<(
            i32,
            OrganizationUuid,
            DateTime,
            DateTime,
            i64,
            String,
            DateTime,
        )>(&mut conn)
        .expect("Failed to query the usage alerts")
        .into_iter()
        .map(
            |(id, organization, period_start, period_end, mark, facts, created)| TestUsageAlert {
                organization,
                period_start,
                period_end,
                mark,
                facts: serde_json::from_str(&facts).expect("Invalid usage alert facts"),
                created,
                emails: schema::usage_alert_email::table
                    .inner_join(schema::user::table)
                    .filter(schema::usage_alert_email::usage_alert_id.eq(id))
                    .order(schema::user::id)
                    .select(schema::user::email)
                    .load(&mut conn)
                    .expect("Failed to query the usage alert's emails"),
            },
        )
        .collect()
}

/// An SSO domain for the organization, written straight into the database, as one the API
/// would refuse to add is.
#[expect(clippy::expect_used, reason = "test helper inserting an SSO domain")]
pub fn insert_sso(server: &TestServer, organization: &TestOrg, domain: &str) {
    let mut conn = server.db_conn();
    let now = base_timestamp();
    diesel::insert_into(schema::sso::table)
        .values((
            schema::sso::uuid.eq(SsoUuid::new()),
            schema::sso::organization_id.eq(organization_id(&mut conn, organization)),
            schema::sso::domain.eq(domain),
            schema::sso::created.eq(&now),
        ))
        .execute(&mut conn)
        .expect("Failed to insert the SSO domain");
}

/// Every organization, in the order it was created.
#[expect(clippy::expect_used, reason = "test helper querying organizations")]
pub fn organizations(server: &TestServer) -> Vec<OrganizationUuid> {
    schema::organization::table
        .order(schema::organization::id)
        .select(schema::organization::uuid)
        .load(&mut server.db_conn())
        .expect("Failed to get organizations")
}

/// Every project, as its slug and the organization that holds it, in the order it was created.
#[expect(clippy::expect_used, reason = "test helper querying projects")]
pub fn projects(server: &TestServer) -> Vec<(String, OrganizationUuid)> {
    schema::project::table
        .inner_join(schema::organization::table)
        .order(schema::project::id)
        .select((schema::project::slug, schema::organization::uuid))
        .load(&mut server.db_conn())
        .expect("Failed to get projects")
}

/// Insert a metric as its named rows.
///
/// The point estimate carries `metric_uuid` and the name `value`; each bound that
/// is present becomes its own row under its conventional name. This is the shape
/// the metric triple takes in storage, so tests seeding metrics by hand write it
/// the way ingest does.
#[expect(clippy::expect_used, reason = "test helper inserting metric rows")]
pub fn create_metric(
    conn: &mut DbConnection,
    metric_uuid: &MetricUuid,
    report_benchmark_id: i32,
    measure_id: i32,
    value: f64,
    lower_value: Option<f64>,
    upper_value: Option<f64>,
) {
    diesel::insert_into(schema::metric::table)
        .values((
            schema::metric::uuid.eq(metric_uuid),
            schema::metric::report_benchmark_id.eq(report_benchmark_id),
            schema::metric::measure_id.eq(measure_id),
            schema::metric::name.eq(MetricName::value()),
            schema::metric::value.eq(value),
        ))
        .execute(&mut *conn)
        .expect("Failed to insert metric value");

    for (name, bound) in [
        (MetricName::lower_value(), lower_value),
        (MetricName::upper_value(), upper_value),
    ] {
        let Some(bound) = bound else {
            continue;
        };
        diesel::insert_into(schema::metric::table)
            .values((
                schema::metric::uuid.eq(MetricUuid::new()),
                schema::metric::report_benchmark_id.eq(report_benchmark_id),
                schema::metric::measure_id.eq(measure_id),
                schema::metric::name.eq(name),
                schema::metric::value.eq(bound),
            ))
            .execute(&mut *conn)
            .expect("Failed to insert metric bound");
    }
}

/// How many metrics [`grow_metrics`] leaves each result: as many as the server stores for a measure.
#[expect(clippy::cast_possible_truncation, reason = "a small constant")]
pub const GROWN_METRICS: u32 = MAX_METRIC_NAMES as u32;

/// Give the last result `iterations` more iterations, in each of `reports` reports.
///
/// The reports are the result's own and later copies of it, which hold the new iterations alone.
/// Every other result, new or not, then has [`GROWN_METRICS`] metrics of the same measure, its
/// `value` and others.
#[expect(clippy::expect_used, reason = "test helper inserting metric rows")]
pub fn grow_metrics(server: &TestServer, reports: u32, iterations: u32) {
    let mut conn = server.db_conn();
    for sql in [
        format!(
            "WITH RECURSIVE copy(n) AS (
                SELECT 1 UNION ALL SELECT n + 1 FROM copy WHERE n < {reports}
            )
            INSERT INTO report (uuid, project_id, head_id, version_id, testbed_id, adapter,
                start_time, end_time, created)
            SELECT printf('00000000-0000-4000-8000-%012x', n), project_id, head_id, version_id,
                testbed_id, adapter, start_time + n, end_time + n, created
            FROM (SELECT * FROM report ORDER BY id DESC LIMIT 1), copy
            WHERE n < {reports}"
        ),
        format!(
            "WITH RECURSIVE ran(n) AS (
                SELECT 1 UNION ALL SELECT n + 1 FROM ran WHERE n < {iterations}
            )
            INSERT INTO report_benchmark (uuid, report_id, iteration, benchmark_id, variant_id)
            SELECT printf('00000000-0000-4000-8%03x-%012x', report.id, n), report.id, n,
                benchmark_id, variant_id
            FROM (SELECT * FROM report_benchmark ORDER BY id DESC LIMIT 1) AS last
            JOIN report ON report.id >= last.report_id
            JOIN ran
            ORDER BY report.id, n"
        ),
        format!(
            "WITH RECURSIVE named(n) AS (
                SELECT 0 UNION ALL SELECT n + 1 FROM named WHERE n + 1 < {GROWN_METRICS}
            )
            INSERT OR IGNORE INTO metric (uuid, report_benchmark_id, measure_id, name, value)
            SELECT printf('00000000-0000-4000-9%03x-%012x', n, report_benchmark.id),
                report_benchmark.id, last.measure_id, iif(n = 0, 'value', 'p' || n), iteration
            FROM (SELECT * FROM metric ORDER BY id DESC LIMIT 1) AS last
            JOIN report_benchmark ON report_benchmark.id != last.report_benchmark_id
            JOIN named"
        ),
    ] {
        diesel::sql_query(sql)
            .execute(&mut conn)
            .expect("Failed to grow the metrics");
    }
}

/// Set job status directly in the database.
#[expect(clippy::expect_used, reason = "test helper updating job status")]
pub fn set_job_status(server: &TestServer, job_uuid: JobUuid, status: JobStatus) {
    let mut conn = server.db_conn();
    diesel::update(schema::job::table.filter(schema::job::uuid.eq(job_uuid)))
        .set(schema::job::status.eq(status))
        .execute(&mut conn)
        .expect("Failed to set job status");
}
