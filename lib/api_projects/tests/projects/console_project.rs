#![expect(
    clippy::expect_used,
    clippy::tests_outside_test_module,
    reason = "integration test file"
)]
//! `GET /v0/console/projects/{project}`: what the console's shell shows for a
//! project, in one request.

use bencher_api_tests::{
    TestServer, TestUser,
    helpers::{get_project_id, grant_organization_role},
};
use bencher_json::{
    ProjectSlug,
    project::console_project::{JsonConsolePermissions, JsonConsoleProject},
};
use bencher_rbac::organization::Role as OrganizationRole;
#[cfg(feature = "plus")]
use bencher_schema::model::project::project_setup::{QueryProjectSetup, SetupProgress};
use bencher_schema::schema;
use diesel::{ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _};
use http::StatusCode;

/// The status and body of the console project request, as `token` or signed out.
async fn get(server: &TestServer, slug: &ProjectSlug, token: Option<&str>) -> (StatusCode, String) {
    let slug: &str = slug.as_ref();
    let request = server
        .client
        .get(server.api_url(&format!("/v0/console/projects/{slug}")));
    let request = match token {
        Some(token) => request.header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(token),
        ),
        None => request,
    };
    let resp = request.send().await.expect("Request failed");
    let status = resp.status();
    (
        status,
        resp.text().await.expect("Failed to read the response"),
    )
}

async fn console(server: &TestServer, slug: &ProjectSlug, user: &TestUser) -> JsonConsoleProject {
    let (status, body) = get(server, slug, Some(&user.token)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    serde_json::from_str(&body).expect("Failed to parse response")
}

/// Give `user` the project `role` directly, since no endpoint grants one yet.
fn grant(server: &TestServer, user: &TestUser, slug: &ProjectSlug, role: &str) {
    let mut conn = server.db_conn();
    let user_id: i32 = schema::user::table
        .filter(schema::user::uuid.eq(user.uuid))
        .select(schema::user::id)
        .first(&mut conn)
        .expect("Failed to get user ID");
    diesel::insert_into(schema::project_role::table)
        .values((
            schema::project_role::user_id.eq(user_id),
            schema::project_role::project_id.eq(get_project_id(server, slug.as_ref())),
            schema::project_role::role.eq(role),
            schema::project_role::created.eq(0i64),
            schema::project_role::modified.eq(0i64),
        ))
        .execute(&mut conn)
        .expect("Failed to grant the project role");
}

/// The permissions named in `names`, and no others.
fn granted(names: &[&str]) -> JsonConsolePermissions {
    JsonConsolePermissions {
        view: names.contains(&"view"),
        create: names.contains(&"create"),
        edit: names.contains(&"edit"),
        delete: names.contains(&"delete"),
        manage: names.contains(&"manage"),
    }
}

// A member gets the project as the public endpoint serves it, its organization,
// and every permission the organization's Leader holds.
#[tokio::test]
async fn console_project_for_a_member() {
    let server = TestServer::new().await;
    let user = server.signup("Test User", "consoleproj@example.com").await;
    server.create_org(&user, "First Org").await;
    let org = server.create_org(&user, "Owning Org").await;
    let project = server.create_project(&user, &org, "Console Project").await;

    let json = console(&server, &project.slug, &user).await;

    assert_eq!(json.project.uuid, project.uuid);
    assert_eq!(json.project.name, project.name);
    assert_eq!(json.organization.uuid, org.uuid);
    assert_eq!(json.organization.name, org.name);
    assert_eq!(json.organization.slug, org.slug);
    assert_eq!(
        json.permissions,
        granted(&["view", "create", "edit", "delete", "manage"])
    );
    assert!(json.member);
    assert_eq!(json.active_alerts, 0);
}

// A signed in reader who is not a member reads a public project and may change
// nothing in it.
#[tokio::test]
async fn console_project_for_a_reader_of_a_public_project() {
    let server = TestServer::new().await;
    let owner = server.signup("Owner", "consoleprojowner@example.com").await;
    let reader = server
        .signup("Reader", "consoleprojreader@example.com")
        .await;
    let org = server.create_org(&owner, "Public Org").await;
    let project = server.create_project(&owner, &org, "Public Project").await;

    let json = console(&server, &project.slug, &reader).await;

    assert_eq!(json.project.uuid, project.uuid);
    assert_eq!(json.organization.name, org.name);
    assert_eq!(json.permissions, granted(&["view"]));
    assert!(!json.member);
}

// A project is a teammate's too, who has a role in its organization and none in the project itself.
//
// Kills a membership read from the project's own roles alone, which only the project's creator and
// the users added to it have.
#[tokio::test]
async fn console_project_for_a_member_of_its_organization_alone() {
    let server = TestServer::new().await;
    let owner = server.signup("Owner", "consoleprojteam@example.com").await;
    let org = server.create_org(&owner, "Team Org").await;
    let project = server.create_project(&owner, &org, "Team Project").await;

    for role in [OrganizationRole::Member, OrganizationRole::Leader] {
        let teammate = server
            .signup("Teammate", &format!("consoleprojteam{role}@example.com"))
            .await;
        assert!(!console(&server, &project.slug, &teammate).await.member);
        grant_organization_role(&server, &teammate, &org, role);
        assert!(
            console(&server, &project.slug, &teammate).await.member,
            "{role}"
        );
    }
}

// A server admin may change any project, but only one of their own organizations is theirs.
//
// Kills a membership read from the permissions, which gives an admin every project.
#[tokio::test]
async fn console_project_of_another_organization_for_a_server_admin() {
    let server = TestServer::new().await;
    let admin = server.signup("Admin", "consoleprojadmin@example.com").await;
    let owner = server
        .signup("Owner", "consoleprojnotadmin@example.com")
        .await;
    let org = server.create_org(&owner, "Others Org").await;
    let project = server.create_project(&owner, &org, "Others Project").await;
    let admin_org = server.create_org(&admin, "Admin Org").await;
    let own = server
        .create_project(&admin, &admin_org, "Admin Project")
        .await;

    let json = console(&server, &project.slug, &admin).await;
    assert!(json.permissions.manage, "the first user is a server admin");
    assert!(!json.member);
    assert!(console(&server, &own.slug, &admin).await.member);
}

// Each project role grants exactly its own permissions.
#[tokio::test]
async fn console_project_permissions_follow_the_role() {
    let server = TestServer::new().await;
    let owner = server.signup("Owner", "consoleprojroles@example.com").await;
    let org = server.create_org(&owner, "Roles Org").await;
    let project = server.create_project(&owner, &org, "Roles Project").await;

    for (role, expected) in [
        ("viewer", granted(&["view"])),
        ("developer", granted(&["view", "create", "edit", "delete"])),
        (
            "maintainer",
            granted(&["view", "create", "edit", "delete", "manage"]),
        ),
    ] {
        let user = server
            .signup(role, &format!("consoleproj{role}@example.com"))
            .await;
        grant(&server, &user, &project.slug, role);
        let json = console(&server, &project.slug, &user).await;
        assert_eq!(json.permissions, expected, "{role}");
        assert!(json.member, "{role}");
    }
}

// A private project is hidden from a signed in reader who cannot view it, the
// same as one that does not exist.
#[cfg(feature = "plus")]
#[tokio::test]
async fn console_project_refuses_a_private_project() {
    use bencher_json::project::Visibility;

    let server = TestServer::new().await;
    let owner = server.signup("Owner", "consoleprojpriv@example.com").await;
    let outsider = server
        .signup("Outsider", "consoleprojprivother@example.com")
        .await;
    let org = server.create_org(&owner, "Private Org").await;
    let project = server.create_project(&owner, &org, "Private Project").await;
    {
        let mut conn = server.db_conn();
        diesel::update(schema::project::table.filter(schema::project::uuid.eq(project.uuid)))
            .set(schema::project::visibility.eq(Visibility::Private))
            .execute(&mut conn)
            .expect("Failed to update project visibility");
    }

    let (status, _body) = get(&server, &project.slug, Some(&outsider.token)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let json = console(&server, &project.slug, &owner).await;
    assert_eq!(json.project.uuid, project.uuid);
}

// The console needs a signed in reader, even for a public project.
#[tokio::test]
async fn console_project_refuses_a_reader_who_is_not_signed_in() {
    let server = TestServer::new().await;
    let owner = server.signup("Owner", "consoleprojanon@example.com").await;
    let org = server.create_org(&owner, "Anon Org").await;
    let project = server.create_project(&owner, &org, "Anon Project").await;

    // Like every endpoint that takes a credential, a missing one is unauthorized.
    let (status, _body) = get(&server, &project.slug, None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

// The count is the active alerts the Alerts list counts, not every alert.
#[tokio::test]
async fn console_project_counts_the_active_alerts() {
    let server = TestServer::new().await;
    let user = server
        .signup("Test User", "consoleprojalerts@example.com")
        .await;
    let org = server.create_org(&user, "Alerts Org").await;
    let project = server.create_project(&user, &org, "Alerts Project").await;
    let slug: &str = project.slug.as_ref();

    let report = |day: usize, small: f64, large: f64| {
        let results = serde_json::json!({
            "bench": [
                { "parameters": { "size_mb": 16 }, "measures": { "latency": { "value": small } } },
                { "parameters": { "size_mb": 32 }, "measures": { "latency": { "value": large } } },
            ]
        })
        .to_string();
        serde_json::json!({
            "branch": "main",
            "testbed": "localhost",
            "start_time": format!("2024-01-{day:02}T00:00:00Z"),
            "end_time": format!("2024-01-{day:02}T00:01:00Z"),
            "results": [results],
            "bmf_version": 1,
            "thresholds": {
                "models": [{
                    "measure": "latency",
                    "metric": "value",
                    "model": {
                        "test": "t_test",
                        "min_sample_size": 2,
                        "max_sample_size": 64,
                        "upper_boundary": 0.98,
                    },
                }]
            },
        })
    };
    let mut alerts = Vec::new();
    for (day, (small, large)) in [
        (10.0, 100.0),
        (11.0, 101.0),
        (12.0, 102.0),
        (13.0, 103.0),
        (14.0, 104.0),
        (1_000.0, 10_000.0),
    ]
    .into_iter()
    .enumerate()
    {
        let resp = server
            .client
            .post(server.api_url(&format!("/v0/projects/{slug}/reports")))
            .header(
                bencher_json::AUTHORIZATION,
                bencher_json::bearer_header(&user.token),
            )
            .json(&report(day + 1, small, large))
            .send()
            .await
            .expect("Request failed");
        assert_eq!(resp.status(), StatusCode::CREATED);
        let json: serde_json::Value = resp.json().await.expect("Failed to parse the report");
        alerts.extend(
            json.get("alerts")
                .and_then(serde_json::Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|alert| alert.get("uuid").and_then(serde_json::Value::as_str))
                .map(ToOwned::to_owned),
        );
    }
    assert_eq!(alerts.len(), 2, "both variants jumped");

    let dismissed = alerts.first().expect("an alert to dismiss");
    let resp = server
        .client
        .patch(server.api_url(&format!("/v0/projects/{slug}/alerts/{dismissed}")))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&serde_json::json!({ "status": "dismissed" }))
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::OK);

    assert_eq!(
        console(&server, &project.slug, &user).await.active_alerts,
        1
    );
}

// Kills a count that reads another project's plots, or none.
#[tokio::test]
async fn console_project_counts_the_pinned_plots() {
    let server = TestServer::new().await;
    let user = server
        .signup("Test User", "consoleprojplots@example.com")
        .await;
    let org = server.create_org(&user, "Plots Org").await;
    let project = server.create_project(&user, &org, "Plots Project").await;
    let other = server.create_project(&user, &org, "Other Project").await;
    let mut conn = server.db_conn();
    for (slug, rank) in [(&project.slug, 1i64), (&project.slug, 2), (&other.slug, 1)] {
        diesel::insert_into(schema::plot::table)
            .values((
                schema::plot::uuid.eq(bencher_json::PlotUuid::new().to_string()),
                schema::plot::project_id.eq(get_project_id(&server, slug.as_ref())),
                schema::plot::rank.eq(rank),
                schema::plot::lower_value.eq(false),
                schema::plot::upper_value.eq(false),
                schema::plot::lower_boundary.eq(false),
                schema::plot::upper_boundary.eq(false),
                schema::plot::x_axis.eq(0),
                schema::plot::y_axis.eq(0),
                schema::plot::points.eq(0),
                schema::plot::window.eq(604_800i64),
                schema::plot::formulas.eq("[]"),
                schema::plot::created.eq(0i64),
                schema::plot::modified.eq(0i64),
            ))
            .execute(&mut conn)
            .expect("Failed to insert a plot");
    }

    assert_eq!(console(&server, &project.slug, &user).await.plots, 2);
    assert_eq!(console(&server, &other.slug, &user).await.plots, 1);
}

// A failed count is the server's fault, never an alert the reader cannot find.
// Kills mapping the count's error to an Alert 404.
#[tokio::test]
async fn console_project_fails_as_a_server_error_when_the_count_fails() {
    let server = TestServer::new().await;
    let user = server
        .signup("Test User", "consoleprojcountfail@example.com")
        .await;
    let org = server.create_org(&user, "Count Fail Org").await;
    let project = server
        .create_project(&user, &org, "Count Fail Project")
        .await;
    {
        let mut conn = server.db_conn();
        diesel::sql_query("DROP TABLE alert")
            .execute(&mut conn)
            .expect("Failed to drop the alert table");
    }

    let (status, body) = get(&server, &project.slug, Some(&user.token)).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
}

// Kills a console that asks for the steps of a setup that is not there or that is over, one that
// asks for those that its reader may not see, and one that hides them from a member.
#[cfg(feature = "plus")]
#[tokio::test]
async fn console_project_says_whether_its_setup_is_open() {
    use bencher_api_tests::helpers::setup_approval;

    let server = TestServer::new().await;
    let admin = server
        .signup("Admin", "consoleprojsetupadmin@example.com")
        .await;
    let owner = server.signup("Owner", "consoleprojsetup@example.com").await;
    let viewer = server
        .signup("Viewer", "consoleprojsetupviewer@example.com")
        .await;
    let stranger = server
        .signup("Stranger", "consoleprojsetupstranger@example.com")
        .await;
    let org = server.create_org(&owner, "Setup Org").await;
    let project = server.create_project(&owner, &org, "Setup Project").await;
    let other = server.create_project(&owner, &org, "Old Project").await;
    grant(&server, &viewer, &project.slug, "viewer");
    let open = async || {
        let mut open = Vec::new();
        for user in [&owner, &viewer, &admin, &stranger] {
            open.push(console(&server, &project.slug, user).await.setup_open);
        }
        open
    };
    assert_eq!(open().await, [false; 4], "no setup");

    let approval = setup_approval(&server, &project, &owner, None);
    let write = |setup: &QueryProjectSetup| {
        setup
            .replace(&mut server.db_conn())
            .expect("Failed to write the setup");
    };
    write(&approval);
    assert_eq!(open().await, [true, true, true, false], "an open setup");
    assert!(!console(&server, &other.slug, &owner).await.setup_open);

    let now = approval.approved;
    let closed_by = Some(approval.user_id);
    for (checked, closed, closed_by) in [(Some(now), None, None), (None, Some(now), closed_by)] {
        write(&QueryProjectSetup {
            progress: SetupProgress {
                checked,
                closed,
                closed_by,
                ..approval.progress.clone()
            },
            ..approval.clone()
        });
        assert_eq!(open().await, [false; 4], "{checked:?} {closed:?}");
        break_setup(&server);
        assert_eq!(open().await, [false; 4], "{checked:?} {closed:?}");
    }
    write(&approval);
    break_setup(&server);
    assert_eq!(open().await, [true, true, true, false], "unreadable");
}

/// Leave a refusal in each setup that this version cannot read.
fn break_setup(server: &TestServer) {
    diesel::update(schema::project_setup::table)
        .set(schema::project_setup::refusal.eq(r#"{"request":"unknown"}"#))
        .execute(&mut server.db_conn())
        .expect("Failed to break the setup");
}
