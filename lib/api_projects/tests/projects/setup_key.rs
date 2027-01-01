#![cfg(feature = "plus")]
#![expect(
    clippy::expect_used,
    clippy::tests_outside_test_module,
    reason = "integration test file"
)]
//! Integration tests for the project key that a setup makes for CI.

use bencher_api_tests::{
    LogCapture, TestClock, TestOrg, TestProject, TestServer, TestServerOptions, TestUser, bearer,
    helpers::{
        grant_organization_role, grant_project_role, seed_cli_grant, seed_token, setup_approval,
    },
};
use bencher_json::{
    DateTime, JsonProjectKeyCreated, ProjectKeyUuid, UserUuid,
    project::setup::{
        JsonProjectSteps, JsonSetupKey, JsonSetupStep, SetupStepName, SetupStepReason,
        SetupStepState,
    },
};
use bencher_rbac::{organization::Role as OrganizationRole, project::Role};
use bencher_schema::{
    context::RateLimiting, model::project::project_setup::QueryProjectSetup, schema,
};
use diesel::{
    ExpressionMethods as _, NullableExpressionMethods as _, QueryDsl as _, RunQueryDsl as _,
    connection::SimpleConnection as _,
};
use http::{HeaderMap, StatusCode};
use reqwest::Method;
use serde_json::{Value, json};

/// When the setup is approved.
const NOW: i64 = 1_789_344_000;
const NAME: &str = "BENCHER_API_KEY";

struct World {
    server: TestServer,
    clock: TestClock,
    log: LogCapture,
    leader: TestUser,
    org: TestOrg,
    project: TestProject,
}

impl World {
    async fn new() -> Self {
        Self::with(TestServerOptions::default()).await
    }

    async fn with(options: TestServerOptions) -> Self {
        let clock = TestClock::new(at(NOW));
        let log = LogCapture::default();
        let server = TestServer::new_with_options(TestServerOptions {
            clock: Some(clock.clock()),
            log: Some(log.logger()),
            ..options
        })
        .await;
        // The first user is a server admin, who may do anything
        server.signup("Admin User", "admin@example.com").await;
        let leader = server.signup("Leader User", "leader@example.com").await;
        let org = server.create_org(&leader, "Key Org").await;
        let project = server.create_project(&leader, &org, "Key Project").await;
        Self {
            server,
            clock,
            log,
            leader,
            org,
            project,
        }
    }

    /// The same with a setup of a repository on GitLab, whose CI needs a key.
    async fn set_up() -> Self {
        let world = Self::new().await;
        world.approve();
        world
    }

    fn approve(&self) {
        let repository = Some("https://gitlab.com/acme/widgets");
        setup_approval(&self.server, &self.project, &self.leader, repository)
            .replace(&mut self.server.db_conn())
            .expect("Failed to write the setup");
    }

    fn stored(&self) -> QueryProjectSetup {
        let approval = setup_approval(&self.server, &self.project, &self.leader, None);
        QueryProjectSetup::get(&mut self.server.db_conn(), approval.project_id)
            .expect("Failed to read the setup")
            .expect("No setup")
    }

    async fn answer(
        &self,
        method: Method,
        path: &str,
        headers: HeaderMap,
        body: Option<&Value>,
    ) -> (StatusCode, String) {
        let request = self
            .server
            .client
            .request(method, self.server.api_url(path))
            .headers(headers);
        let request = match body {
            Some(body) => request.json(body),
            None => request,
        };
        let response = request.send().await.expect("Request failed");
        let status = response.status();
        (status, response.text().await.expect("Failed to read"))
    }

    fn path(&self, path: &str) -> String {
        let slug: &str = self.project.slug.as_ref();
        format!("/v0/projects/{slug}{path}")
    }

    async fn press_with(&self, headers: HeaderMap) -> (StatusCode, String) {
        self.answer(Method::POST, &self.path("/setup/key"), headers, None)
            .await
    }

    /// The leader makes a key in the console, in a session that they signed in to now.
    async fn press(&self) -> JsonProjectKeyCreated {
        let session = self.server.fresh_session(&self.leader);
        let (status, body) = self.press_with(session).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        serde_json::from_str(&body).expect("Invalid key")
    }

    /// The key's step, and the key that the steps show.
    async fn step(
        &self,
    ) -> (
        SetupStepState,
        Option<SetupStepReason>,
        Option<JsonSetupKey>,
    ) {
        let session = self.server.fresh_session(&self.leader);
        let (status, body) = self
            .answer(Method::GET, &self.path("/setup/steps"), session, None)
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let steps: JsonProjectSteps = serde_json::from_str(&body).expect("Invalid steps");
        let steps = steps.setup.expect("No setup");
        let JsonSetupStep { state, reason, .. } = steps
            .steps
            .into_iter()
            .find(|step| step.step == SetupStepName::Key)
            .expect("No step for the key");
        (state, reason, steps.key)
    }

    /// CI sends a run with the key.
    async fn run(&self, key: &JsonProjectKeyCreated) -> StatusCode {
        let results = json!({ "bench": [{ "measures": { "latency": { "value": 1.0 } } }] });
        let slug: &str = self.project.slug.as_ref();
        let run = json!({
            "project": slug,
            "branch": "main",
            "testbed": "localhost",
            "start_time": "2024-01-01T00:00:00Z",
            "end_time": "2024-01-01T00:01:00Z",
            "results": [results.to_string()],
            "bmf_version": 1,
        });
        let key = bearer(key.key.as_ref());
        self.answer(Method::POST, "/v0/run", key, Some(&run))
            .await
            .0
    }

    /// Who made the key, and when it was revoked, if it was.
    fn made(&self, key: ProjectKeyUuid) -> (Option<UserUuid>, Option<DateTime>) {
        schema::project_key::table
            .left_join(schema::user::table)
            .filter(schema::project_key::uuid.eq(key))
            .select((schema::user::uuid.nullable(), schema::project_key::revoked))
            .first(&mut self.server.db_conn())
            .expect("No key")
    }

    /// Every key of the project, oldest first, with whether it was revoked.
    fn keys(&self) -> Vec<(ProjectKeyUuid, bool)> {
        let keys: Vec<(ProjectKeyUuid, Option<DateTime>)> = schema::project_key::table
            .order(schema::project_key::id)
            .select((schema::project_key::uuid, schema::project_key::revoked))
            .load(&mut self.server.db_conn())
            .expect("Failed to read the keys");
        keys.into_iter()
            .map(|(uuid, revoked)| (uuid, revoked.is_some()))
            .collect()
    }
}

fn at(timestamp: i64) -> DateTime {
    DateTime::try_from(timestamp).expect("Invalid timestamp")
}

fn error_code(body: &str) -> String {
    let body: Value = serde_json::from_str(body).expect("Invalid error");
    body.get("error_code")
        .and_then(Value::as_str)
        .expect("No code")
        .to_owned()
}

// Kills a key that no request can use, one with another name or an end, one that does not say who made
// it, one that the setup does not know for its own, and a step that does not follow it from its first
// press to its end in Settings.
#[tokio::test]
async fn a_setup_makes_a_key_for_ci() {
    use SetupStepReason::{Created, NotCreated};
    use SetupStepState::{Active, Done, Person};

    let world = World::set_up().await;
    let before = world.stored();
    assert_eq!(world.step().await, (Person, Some(NotCreated), None));
    world.clock.advance(60);

    let key = world.press().await;

    assert_eq!(key.name.to_string(), NAME);
    assert_eq!(key.project, world.project.uuid);
    assert_eq!(key.creation, at(NOW + 60));
    assert_eq!(world.made(key.uuid), (Some(world.leader.uuid), None));
    // As long as a key can be, like one from Settings that names no end
    assert_eq!(key.expiration.timestamp(), NOW + 60 + i64::from(u32::MAX));
    let shown = |last_report| {
        Some(JsonSetupKey {
            uuid: key.uuid,
            creation: at(NOW + 60),
            last_report,
        })
    };
    assert_eq!(world.step().await, (Active, Some(Created), shown(None)));
    let after = world.stored();
    assert_eq!(after.modified, at(NOW + 60));
    assert_eq!(after.approved, before.approved);
    assert_eq!(after.progress.started, before.progress.started);

    world.clock.advance(60);
    assert_eq!(world.run(&key).await, StatusCode::CREATED);
    let used = shown(Some(at(NOW + 120)));
    assert_eq!(world.step().await, (Done, None, used));

    // The report still names the key, and its CI fails from now on
    let path = world.path(&format!("/keys/{}", key.uuid));
    let session = world.server.fresh_session(&world.leader);
    let (status, body) = world.answer(Method::DELETE, &path, session, None).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    assert_eq!(world.step().await, (Person, Some(NotCreated), None));
    assert_eq!(world.run(&key).await, StatusCode::UNAUTHORIZED);
}

// Kills a key that stays open once nobody has it any more, a workflow that stops because a person
// asked for another key, also once its report is deleted, a key from Settings that goes for its name,
// and one that ends at another time than the press.
#[tokio::test]
async fn a_new_key_ends_only_one_that_nobody_used() {
    let world = World::set_up().await;
    let session = world.server.fresh_session(&world.leader);
    let body = json!({ "name": NAME });
    let (status, answer) = world
        .answer(Method::POST, &world.path("/keys"), session, Some(&body))
        .await;
    assert_eq!(status, StatusCode::CREATED, "{answer}");
    let settings: JsonProjectKeyCreated = serde_json::from_str(&answer).expect("Invalid key");
    // The runs of another key say nothing of the setup's
    assert_eq!(world.run(&settings).await, StatusCode::CREATED);

    let unused = world.press().await;
    world.clock.advance(60);
    let used = world.press().await;
    assert_eq!(world.made(unused.uuid).1, Some(at(NOW + 60)));
    assert_eq!(world.run(&unused).await, StatusCode::UNAUTHORIZED);
    assert_eq!(world.run(&used).await, StatusCode::CREATED);
    // The person deletes a bad first run, and CI still has the key
    diesel::delete(schema::report::table)
        .execute(&mut world.server.db_conn())
        .expect("Failed to delete the reports");
    assert_eq!(world.step().await.0, SetupStepState::Done);
    let newest = world.press().await;
    assert_eq!(world.step().await.0, SetupStepState::Active);

    assert_eq!(
        world.keys(),
        [
            (settings.uuid, false),
            (unused.uuid, true),
            (used.uuid, false),
            (newest.uuid, false),
        ]
    );
    assert_eq!(world.run(&used).await, StatusCode::CREATED);
    let (_, _, shown) = world.step().await;
    assert_eq!(shown.map(|key| key.uuid), Some(newest.uuid));
}

// Kills a revocation in Settings that a later press moves.
#[tokio::test]
async fn a_new_key_leaves_a_revoked_one_as_it_was() {
    let world = World::set_up().await;
    let key = world.press().await;
    let revoked = async || {
        schema::project_key::table
            .filter(schema::project_key::uuid.eq(key.uuid))
            .select(schema::project_key::revoked)
            .first::<Option<DateTime>>(&mut world.server.db_conn())
            .expect("No key")
    };
    let path = world.path(&format!("/keys/{}", key.uuid));
    let session = world.server.fresh_session(&world.leader);
    let (status, body) = world.answer(Method::DELETE, &path, session, None).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    world.clock.advance(60);
    world.press().await;
    assert_eq!(revoked().await, Some(at(NOW)));
}

// Kills an agent, a job, or a member who makes a key, a sign-in of an hour ago that does, and a
// refusal that takes the old key away.
#[tokio::test]
async fn only_a_manager_with_a_fresh_sign_in_makes_a_key() {
    let world = World::set_up().await;
    let server = &world.server;
    let old = world.press().await;
    let member = server.signup("Member User", "member@example.com").await;
    grant_organization_role(server, &member, &world.org, OrganizationRole::Member);
    grant_project_role(
        server,
        &member,
        world.project.slug.as_ref(),
        Role::Developer,
    );
    let stranger = server.signup("Stranger User", "stranger@example.com").await;
    let scopes = "user".parse().expect("Invalid scope");
    let sign_in = seed_cli_grant(server, &world.leader, &scopes, None, world.clock.now());
    let token = seed_token(server, &world.leader, "CI").token;
    for credential in [
        world.leader.token.as_str(),
        sign_in.access_token.as_ref(),
        token.as_ref(),
    ] {
        let (status, body) = world.press_with(bearer(credential)).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
        assert_eq!(error_code(&body), "session_required");
    }
    let (status, body) = world.press_with(bearer(old.key.as_ref())).await;
    assert!(status.is_client_error(), "{body}");
    let (status, body) = world.press_with(HeaderMap::new()).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{body}");
    for user in [&member, &stranger] {
        let (status, body) = world.press_with(server.fresh_session(user)).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
        assert_eq!(error_code(&body), "permission_denied");
    }
    let session = server.fresh_session(&world.leader);
    world.clock.advance(11 * 60);
    let (status, body) = world.press_with(session).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(error_code(&body), "fresh_sign_in");

    assert_eq!(world.keys(), [(old.uuid, false)]);
    assert_eq!(world.run(&old).await, StatusCode::CREATED);
}

// Kills a key for a project that nobody set up, which nothing would show again.
#[tokio::test]
async fn a_project_with_no_setup_makes_no_key() {
    let world = World::new().await;
    let session = world.server.fresh_session(&world.leader);
    let (status, body) = world.press_with(session).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(error_code(&body), "project_setup_not_found");
    assert_eq!(world.keys(), []);
}

// Kills 2 keys that work after 2 presses at once, of which the page shows 1.
#[tokio::test]
async fn two_presses_leave_one_key_that_works() {
    let world = World::set_up().await;
    let (first, second) = tokio::join!(world.press(), world.press());
    let live: Vec<_> = world
        .keys()
        .into_iter()
        .filter_map(|(uuid, revoked)| (!revoked).then_some(uuid))
        .collect();
    assert_eq!(live.len(), 1, "{live:?}");
    let live = live.first().copied();
    assert!([Some(first.uuid), Some(second.uuid)].contains(&live));
    let (_, _, shown) = world.step().await;
    assert_eq!(shown.map(|key| key.uuid), live);
}

// Kills a failure that leaves a setup with no key, or a key that nobody has seen.
#[tokio::test]
async fn a_press_that_fails_changes_nothing() {
    let world = World::set_up().await;
    let old = world.press().await;
    let before = world.stored();
    world
        .server
        .db_conn()
        .batch_execute(
            "CREATE TRIGGER fail_setup BEFORE UPDATE ON project_setup \
            BEGIN SELECT RAISE(ABORT, 'injected'); END",
        )
        .expect("Failed to break the write");
    let session = world.server.fresh_session(&world.leader);
    let (status, body) = world.press_with(session).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
    assert_eq!(world.keys(), [(old.uuid, false)]);
    assert_eq!(world.stored(), before);
}

// Kills a page that makes more keys than Settings does.
#[tokio::test]
async fn a_key_spends_the_limit_of_a_new_credential() {
    let world = World::with(TestServerOptions {
        rate_limiting: Some(RateLimiting::default()),
        ..TestServerOptions::default()
    })
    .await;
    world.approve();
    for _ in 0..4 {
        world.press().await;
    }
    let session = world.server.fresh_session(&world.leader);
    let (status, body) = world.press_with(session).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{body}");
    assert_eq!(world.keys().len(), 4);
}

// Kills a key that can be read in the server's log.
#[tokio::test]
async fn no_log_line_holds_the_key() {
    let world = World::set_up().await;
    let key = world.press().await;
    let lines = world.log.lines();
    assert!(!lines.is_empty(), "nothing was logged");
    let secret: &str = key.key.as_ref();
    assert!(!lines.iter().any(|line| line.contains(secret)));
}
