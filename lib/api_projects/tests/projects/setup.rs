#![cfg(feature = "plus")]
#![expect(
    clippy::indexing_slicing,
    clippy::tests_outside_test_module,
    clippy::unwrap_used,
    reason = "integration test file"
)]
//! Integration tests for the setup of a project, as `bencher init` and the setup page read it: who
//! can read it, which projects a repository leads to, how the repository stands to a project, the
//! plan, and what a bare metal run needs.

use std::{collections::HashMap, sync::Arc, time::Duration};

use bencher_api_tests::{
    LogCapture, TestClock, TestOrg, TestProject, TestServer, TestServerOptions, TestUser, bearer,
    github::{self, GitHubByPath},
    helpers::{
        grant_project_role, insert_licensed_plan, insert_metered_plan, seed_oauth_grant,
        set_visibility,
    },
    license::{sign_license, stripe_cloud},
    stripe_stub::{
        StripeStub, StubObjects, bare_metal_item, cloud_plan, deal_item, pro_item, self_hosted_deal,
    },
};
use bencher_json::{
    DateTime, OAuthClientId, RepositoryUrl, SpecUuid,
    project::{
        Visibility,
        ci::CiAccessEnd,
        github::{LinkedRepositoryReason, LinkedRepositoryStatus},
    },
};
use bencher_rbac::project::Role;
use bencher_schema::{
    context::RateLimiting,
    macros::sql::last_insert_rowid,
    model::{
        project::{
            ProjectId,
            ci_access::{CiAccessId, CiGrant, InsertCiAccess},
            linked_repository::QueryLinkedRepository,
            project_setup::{QueryProjectSetup, SetupProgress, SetupWanted},
        },
        stored_json::StoredJson,
        user::UserId,
    },
    schema,
};
use diesel::{ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _};
use http::{HeaderMap, StatusCode};
use serde_json::{Value, json};
use tokio::time::Instant;

/// When each setup was approved, unless a test says another time.
const NOW: i64 = 1_789_344_000;
const DAY: i64 = 24 * 60 * 60;
const CONSOLE_URL: &str = "https://bencher.example.com";
const ELSEWHERE: &str = "https://git.example.com/acme/widgets";
/// The owner's ID in every answer of GitHub, and in every claim.
const OWNER: u64 = 9;
const INSTALLATION: u64 = 2048;
/// The organization that each subscription in Stripe names, which no answer depends on.
const ORGANIZATION: &str = "00000000-0000-4000-8000-000000000001";

/// A server with a GitHub that shows some repositories to anyone, and a user who is no admin and
/// leads an organization.
struct World {
    server: TestServer,
    clock: TestClock,
    github: GitHubByPath,
    admin: TestUser,
    ada: TestUser,
    org: TestOrg,
}

impl World {
    /// `repositories` has the ID and the name now of each repository that GitHub shows, by the name
    /// that it is asked for.
    async fn new(repositories: &[(&str, u64, &str)]) -> Self {
        Self::with(repositories, TestServerOptions::default()).await
    }

    async fn with(repositories: &[(&str, u64, &str)], options: TestServerOptions) -> Self {
        let answers = repositories
            .iter()
            .map(|(asked, id, full_name)| (format!("/repos/{asked}"), (200, shown(*id, full_name))))
            .collect();
        Box::pin(Self::with_answers(answers, options)).await
    }

    /// The same with GitHub's `answers`, each a status and a body, by their paths.
    async fn with_answers(
        answers: HashMap<String, (u16, String)>,
        options: TestServerOptions,
    ) -> Self {
        let github = GitHubByPath::start(answers).await;
        let clock = TestClock::new(at(NOW + DAY));
        let server = TestServer::new_with_options(TestServerOptions {
            clock: Some(clock.clock()),
            console_url: options
                .console_url
                .or_else(|| Some(CONSOLE_URL.parse().unwrap())),
            github_actions: Some(Arc::new(github::actions(github.base()))),
            ..options
        })
        .await;
        // The first user is a server admin, who may do anything
        let admin = server.signup("Admin", "admin@example.com").await;
        let ada = server.signup("Ada", "ada@example.com").await;
        let org = server.create_org(&ada, "Acme").await;
        Self {
            server,
            clock,
            github,
            admin,
            ada,
            org,
        }
    }

    async fn project(&self, name: &str) -> TestProject {
        self.server.create_project(&self.ada, &self.org, name).await
    }

    fn user_id(&self, user: &TestUser) -> UserId {
        schema::user::table
            .filter(schema::user::uuid.eq(user.uuid))
            .select(schema::user::id)
            .first(&mut self.server.db_conn())
            .unwrap()
    }

    fn project_id(&self, project: &TestProject) -> ProjectId {
        schema::project::table
            .filter(schema::project::uuid.eq(project.uuid))
            .select(schema::project::id)
            .first(&mut self.server.db_conn())
            .unwrap()
    }

    /// An approval at [`NOW`] of a checkout with no remote, which says nothing more.
    fn least(&self, project: &TestProject) -> QueryProjectSetup {
        QueryProjectSetup {
            project_id: self.project_id(project),
            repository: None,
            repository_url: None,
            repository_id: None,
            default_branch: None,
            directory: None,
            push: None,
            agent: None,
            user_id: self.user_id(&self.ada),
            grant_id: None,
            wanted: None,
            install_requested: None,
            installed: None,
            approved: at(NOW),
            progress: SetupProgress::start(at(NOW)),
            modified: at(NOW),
        }
    }

    /// An approval at [`NOW`] of `repository`, which says everything of it.
    fn approval(&self, project: &TestProject, repository: &str) -> QueryProjectSetup {
        let url: RepositoryUrl = repository.parse().unwrap();
        QueryProjectSetup {
            repository: Some(url.key()),
            repository_url: Some(url),
            default_branch: Some("trunk".parse().unwrap()),
            directory: Some("services/gateway".parse().unwrap()),
            push: Some(false),
            ..self.least(project)
        }
    }

    fn write(&self, setup: &QueryProjectSetup) {
        setup.replace(&mut self.server.db_conn()).unwrap();
    }

    fn set_up(&self, project: &TestProject, repository: &str) {
        self.write(&self.approval(project, repository));
    }

    /// An access of the repository since [`NOW`], which a job has used.
    fn give_access(&self, project: &TestProject, repository_id: u64, full_name: &str) {
        let issuer = self.server.context().github_actions.issuer().to_string();
        self.give_access_by(&issuer, project, repository_id, full_name);
    }

    fn give_access_by(
        &self,
        issuer: &str,
        project: &TestProject,
        repository_id: u64,
        full_name: &str,
    ) {
        let grant = CiGrant {
            user_id: self.user_id(&self.ada),
            issuer: issuer.parse().unwrap(),
            repository_id: repository_id.try_into().unwrap(),
            owner_id: OWNER.try_into().unwrap(),
            full_name: full_name.parse().unwrap(),
        };
        let project_id = self.project_id(project);
        let conn = &mut self.server.db_conn();
        diesel::insert_into(schema::ci_access::table)
            .values(InsertCiAccess::new(project_id, grant, None, at(NOW)))
            .execute(conn)
            .unwrap();
        let access: CiAccessId = diesel::select(last_insert_rowid())
            .get_result(conn)
            .unwrap();
        diesel::update(schema::ci_access::table.find(access))
            .set(schema::ci_access::last_used.eq(at(NOW)))
            .execute(conn)
            .unwrap();
    }

    /// A person removed the project's access at `ended`.
    fn end_access(&self, project: &TestProject, ended: i64) {
        let project_id = self.project_id(project);
        diesel::update(
            schema::ci_access::table.filter(schema::ci_access::project_id.eq(project_id)),
        )
        .set((
            schema::ci_access::ended.eq(at(ended)),
            schema::ci_access::end_reason.eq(CiAccessEnd::Removed),
        ))
        .execute(&mut self.server.db_conn())
        .unwrap();
    }

    fn link(&self, project: &TestProject, repository_id: u64, full_name: &str) {
        self.server
            .link_repository(project, &self.ada, INSTALLATION, repository_id, full_name);
    }

    async fn get(&self, path: &str, query: &[(&str, &str)], headers: HeaderMap) -> Answer {
        let request = self.server.client.get(self.server.api_url(path));
        let response = request.query(query).headers(headers).send().await.unwrap();
        Answer {
            status: response.status(),
            body: response.json().await.unwrap(),
        }
    }

    /// The setup of `project` for `repository` and its ID, as `user` reads it.
    async fn view(&self, user: &TestUser, project: &TestProject, caller: Caller<'_>) -> Answer {
        self.get(&setup_path(project), &caller.query(), bearer(&user.token))
            .await
    }

    /// The setup of `project` as Ada reads it.
    async fn setup(&self, project: &TestProject, caller: Caller<'_>) -> Value {
        self.view(&self.ada, project, caller).await.ok()
    }

    async fn list(&self, user: &TestUser, caller: Caller<'_>) -> Answer {
        self.get("/v0/setups", &caller.query(), bearer(&user.token))
            .await
    }

    /// The slugs of the setups that Ada's list has.
    async fn listed(&self, caller: Caller<'_>) -> Vec<String> {
        slugs(&self.list(&self.ada, caller).await.ok())
    }
}

struct Answer {
    status: StatusCode,
    body: Value,
}

impl Answer {
    fn ok(self) -> Value {
        assert_eq!(self.status, StatusCode::OK, "{}", self.body);
        self.body
    }

    fn assert_error(&self, status: StatusCode, code: &str) {
        assert_eq!(self.status, status, "{}", self.body);
        assert_eq!(self.body["error_code"], code, "{}", self.body);
    }
}

/// What a caller says of its own repository.
#[derive(Debug, Clone, Copy)]
struct Caller<'c> {
    repository: Option<&'c str>,
    repository_id: Option<&'c str>,
}

/// A caller that names no repository.
const NOBODY: Caller<'static> = Caller {
    repository: None,
    repository_id: None,
};

impl<'c> Caller<'c> {
    fn query(self) -> Vec<(&'static str, &'c str)> {
        let Self {
            repository,
            repository_id,
        } = self;
        repository
            .map(|repository| ("repository", repository))
            .into_iter()
            .chain(repository_id.map(|id| ("repository_id", id)))
            .collect()
    }
}

/// A caller that knows no ID.
fn named(repository: &str) -> Caller<'_> {
    Caller {
        repository: Some(repository),
        repository_id: None,
    }
}

fn known<'c>(repository: &'c str, repository_id: &'c str) -> Caller<'c> {
    Caller {
        repository: Some(repository),
        repository_id: Some(repository_id),
    }
}

fn at(timestamp: i64) -> DateTime {
    DateTime::try_from(timestamp).unwrap()
}

fn setup_path(project: &TestProject) -> String {
    format!("/v0/projects/{}/setup", project.slug)
}

/// A repository as GitHub shows it to anyone.
fn shown(id: u64, full_name: &str) -> String {
    let (login, name) = full_name.split_once('/').unwrap();
    let owner = json!({ "login": login, "id": OWNER });
    json!({ "id": id, "name": name, "owner": owner, "private": false }).to_string()
}

fn slugs(list: &Value) -> Vec<String> {
    list.as_array()
        .unwrap()
        .iter()
        .map(|setup| setup["slug"].as_str().unwrap().to_owned())
        .collect()
}

fn github_url(full_name: &str) -> String {
    format!("https://github.com/{full_name}")
}

/// What an approval said of `repository` while another one held the project.
fn wanted(repository: &str, repository_id: Option<u64>) -> StoredJson<SetupWanted> {
    StoredJson(SetupWanted {
        repository: repository.parse().unwrap(),
        repository_id: repository_id.map(|id| id.try_into().unwrap()),
        owner_id: repository_id.map(|_| OWNER.try_into().unwrap()),
        default_branch: Some("waits".parse().unwrap()),
        directory: None,
        push: Some(true),
    })
}

/// Stripe with these subscriptions.
async fn stripe(subscriptions: Vec<Value>) -> StripeStub {
    StripeStub::new(StubObjects {
        subscriptions: subscriptions
            .into_iter()
            .map(|subscription| {
                let id = subscription["id"].as_str().unwrap().to_owned();
                (id, subscription)
            })
            .collect(),
        ..StubObjects::default()
    })
    .await
}

fn cloud(stub: &StripeStub) -> TestServerOptions {
    TestServerOptions {
        cloud_routes: true,
        cloud: Some(stripe_cloud(stub)),
        ..TestServerOptions::default()
    }
}

/// Answers the ID of the spec, which is no fallback.
fn insert_spec(world: &World, name: &str, os: &str, architecture: &str) -> i32 {
    let conn = &mut world.server.db_conn();
    let now = at(NOW);
    diesel::insert_into(schema::spec::table)
        .values((
            schema::spec::uuid.eq(SpecUuid::new()),
            schema::spec::name.eq(name),
            schema::spec::slug.eq(name.to_lowercase().replace(' ', "-")),
            schema::spec::os.eq(os),
            schema::spec::architecture.eq(architecture),
            schema::spec::cpu.eq(2),
            schema::spec::memory.eq(1i64),
            schema::spec::disk.eq(1i64),
            schema::spec::network.eq(false),
            schema::spec::created.eq(now),
            schema::spec::modified.eq(now),
        ))
        .execute(conn)
        .unwrap();
    diesel::select(last_insert_rowid())
        .get_result(conn)
        .unwrap()
}

/// The fallback spec, with a runner that serves it. Answers the ID of the spec.
fn bare_metal(world: &World, os: &str, architecture: &str) -> i32 {
    let spec_id = insert_spec(world, "Intel v1", os, architecture);
    let conn = &mut world.server.db_conn();
    let now = at(NOW);
    diesel::update(schema::spec::table.filter(schema::spec::id.eq(spec_id)))
        .set(schema::spec::fallback.eq(now))
        .execute(conn)
        .unwrap();
    diesel::insert_into(schema::runner::table)
        .values((
            schema::runner::uuid.eq("00000000-0000-0000-0000-000000000060"),
            schema::runner::name.eq("runner"),
            schema::runner::slug.eq("runner"),
            schema::runner::key_hash.eq("0".repeat(64)),
            schema::runner::created.eq(now),
            schema::runner::modified.eq(now),
        ))
        .execute(conn)
        .unwrap();
    let runner_id: i32 = diesel::select(last_insert_rowid())
        .get_result(conn)
        .unwrap();
    diesel::insert_into(schema::runner_spec::table)
        .values((
            schema::runner_spec::runner_id.eq(runner_id),
            schema::runner_spec::spec_id.eq(spec_id),
        ))
        .execute(conn)
        .unwrap();
    spec_id
}

// Kills a setup that somebody reads who cannot manage the project, a project that tells a stranger
// that it exists, and a credential of a user that cannot read one.
#[tokio::test]
async fn only_a_user_who_can_manage_a_project_reads_its_setup() {
    let world = World::new(&[]).await;
    let project = world.project("Widgets").await;
    let widgets = github_url("acme/widgets");

    world
        .view(&world.ada, &project, NOBODY)
        .await
        .assert_error(StatusCode::NOT_FOUND, "project_setup_not_found");
    world.set_up(&project, &widgets);

    let grant = seed_oauth_grant(
        &world.server,
        &world.ada,
        &"user".parse().unwrap(),
        &"http://localhost:6610".parse().unwrap(),
        None,
        world.clock.now(),
    );
    diesel::update(schema::oauth_grant::table.filter(schema::oauth_grant::uuid.eq(grant.uuid)))
        .set(schema::oauth_grant::client_id.eq(OAuthClientId::bencher_cli()))
        .execute(&mut world.server.db_conn())
        .unwrap();
    let cli: String = grant.access_token.into();
    let key: String = world.server.create_user_key(&world.ada, "key").await.into();
    for (credential, headers) in [
        ("a session", world.server.fresh_session(&world.ada)),
        ("a key", bearer(&key)),
        ("the CLI", bearer(&cli)),
    ] {
        let setup = world.get(&setup_path(&project), &[], headers.clone()).await;
        let list = world
            .get("/v0/setups", &named(&widgets).query(), headers)
            .await;
        assert_eq!(setup.status, StatusCode::OK, "{credential} {}", setup.body);
        assert_eq!(list.status, StatusCode::OK, "{credential} {}", list.body);
    }

    for (path, query) in [
        (setup_path(&project), NOBODY.query()),
        ("/v0/setups".to_owned(), named(&widgets).query()),
    ] {
        world
            .get(&path, &query, HeaderMap::new())
            .await
            .assert_error(StatusCode::UNAUTHORIZED, "authentication_required");
    }

    let grace = world.server.signup("Grace", "grace@example.com").await;
    let slug: &str = project.slug.as_ref();
    grant_project_role(&world.server, &grace, slug, Role::Developer);
    world
        .view(&grace, &project, NOBODY)
        .await
        .assert_error(StatusCode::FORBIDDEN, "permission_denied");
    assert_eq!(
        slugs(&world.list(&grace, named(&widgets)).await.ok()),
        [""; 0]
    );

    set_visibility(&world.server, &project, Visibility::Private);
    let ivan = world.server.signup("Ivan", "ivan@example.com").await;
    let requests = world.github.requests();
    for caller in [NOBODY, named(&github_url("acme/unknown"))] {
        let private = world.view(&ivan, &project, caller).await;
        private.assert_error(StatusCode::NOT_FOUND, "project_not_found");
    }
    // GitHub is asked only for whoever may read the setup
    assert_eq!(world.github.requests(), requests);

    let lin = world.server.signup("Lin", "lin@example.com").await;
    grant_project_role(&world.server, &lin, slug, Role::Maintainer);
    assert_eq!(
        world.view(&lin, &project, NOBODY).await.ok()["project"]["slug"],
        slug
    );
    assert_eq!(slugs(&world.list(&lin, named(&widgets)).await.ok()), [slug]);
}

// Kills a list that holds a project of somebody else, of a server admin with no role in it, one
// that was deleted, or one with no setup, a list in another order, and a limit that somebody else's
// projects fill.
#[tokio::test]
async fn a_list_holds_only_the_setups_that_its_reader_can_manage() {
    const MOST: usize = 64;
    let world = World::new(&[]).await;
    let widgets = github_url("acme/widgets");
    let grace = world.server.signup("Grace", "grace@example.com").await;
    let graces = world.server.create_org(&grace, "Grace").await;
    for i in 0..=MOST {
        let name = format!("Aa {i}");
        let project = world.server.create_project(&grace, &graces, &name).await;
        world.set_up(&project, &widgets);
    }

    let list = world.list(&world.ada, named(&widgets)).await;
    assert_eq!(list.ok(), json!([]));

    let first = world.project("First").await;
    let second = world.project("Second").await;
    let deleted = world.project("Deleted").await;
    let plain = world.project("Plain").await;
    for (project, approved) in [(&first, NOW), (&second, NOW + 1), (&deleted, NOW + 2)] {
        world.write(&QueryProjectSetup {
            approved: at(approved),
            ..world.approval(project, &widgets)
        });
    }
    world.link(&plain, 1, "acme/widgets");
    diesel::update(schema::project::table.filter(schema::project::uuid.eq(deleted.uuid)))
        .set(schema::project::deleted.eq(Some(at(NOW))))
        .execute(&mut world.server.db_conn())
        .unwrap();

    let list = world.list(&world.ada, named(&widgets)).await.ok();
    assert_eq!(slugs(&list), ["second", "first"]);
    assert_eq!(
        list[1],
        json!({
            "project": first.uuid,
            "slug": "first",
            "name": "First",
            "organization": world.org.slug,
            "directory": "services/gateway",
            "approved": at(NOW),
        })
    );

    // A server admin reads any 1 project, and lists only their own
    let slug: &str = second.slug.as_ref();
    grant_project_role(&world.server, &world.admin, slug, Role::Developer);
    assert_eq!(
        slugs(&world.list(&world.admin, named(&widgets)).await.ok()),
        [""; 0]
    );
    let read = world.view(&world.admin, &first, named(&widgets)).await.ok();
    assert_eq!(read["lookup"], "several");
    let admins = world.server.create_org(&world.admin, "Admin").await;
    let own = world
        .server
        .create_project(&world.admin, &admins, "Own")
        .await;
    world.set_up(&own, &widgets);
    for (project, lookup) in [(&own, "only"), (&first, "several")] {
        let read = world
            .view(&world.admin, project, named(&widgets))
            .await
            .ok();
        assert_eq!(read["lookup"], lookup);
    }

    let list = world.list(&grace, named(&widgets)).await.ok();
    assert_eq!(slugs(&list).len(), MOST);
}

// Kills a list that needs no repository, a refusal that quotes one with a credential in it, and a
// repository that a log line holds.
#[tokio::test]
async fn a_repository_in_a_query_is_told_to_nobody() {
    let log = LogCapture::default();
    let options = TestServerOptions {
        log: Some(log.logger()),
        ..TestServerOptions::default()
    };
    let world = World::with(&[], options).await;
    let project = world.project("Widgets").await;
    world.set_up(&project, &github_url("acme/zanzibar"));

    let none = world.list(&world.ada, NOBODY).await;
    assert_eq!(none.status, StatusCode::BAD_REQUEST, "{}", none.body);

    let credential = named("https://ada:zanzibar@github.com/acme/widgets");
    for answer in [
        world.list(&world.ada, credential).await,
        world.view(&world.ada, &project, credential).await,
    ] {
        assert_eq!(answer.status, StatusCode::BAD_REQUEST, "{}", answer.body);
        assert!(!answer.body.to_string().contains("zanzibar"));
    }

    let zanzibar = github_url("acme/zanzibar");
    world.setup(&project, named(&zanzibar)).await;
    assert_eq!(world.listed(named(&zanzibar)).await, ["widgets"]);
    let lines = log.lines();
    assert!(lines.iter().any(|line| line.contains("/v0/setups")));
    for line in lines {
        assert!(!line.contains("zanzibar"), "{line}");
    }
}

// Kills a renamed repository that does not find its setup, a new repository with the old name that
// finds it, and an endpoint that asks GitHub although the caller knows the ID, or does not ask
// although nobody does.
#[tokio::test]
async fn a_repository_is_found_by_its_id_after_a_rename() {
    let renamed = github_url("acme/renamed");
    let old = github_url("acme/widgets");
    for (case, linked, stored) in [
        // The rows have the old name, and GitHub follows it to the new one
        ("the caller has the new name", true, "acme/widgets"),
        ("the same with an access", false, "acme/widgets"),
        // The rows have the new name, and the checkout has the old one
        ("the caller has the old name", true, "acme/renamed"),
        ("the same with an access", false, "acme/renamed"),
    ] {
        let world = World::new(&[
            ("acme/renamed", 1, "acme/renamed"),
            ("acme/widgets", 1, "acme/renamed"),
        ])
        .await;
        let project = world.project("Widgets").await;
        world.set_up(&project, &github_url(stored));
        if linked {
            world.link(&project, 1, stored);
        } else {
            world.give_access(&project, 1, stored);
        }

        for repository in [&renamed, &old] {
            assert_eq!(world.listed(known(repository, "1")).await, ["widgets"]);
            // A new repository that took the name
            assert_eq!(world.listed(known(repository, "7")).await, [""; 0]);
            let setup = world.setup(&project, known(repository, "7")).await;
            assert_eq!(setup["lookup"], "held", "{case} {repository}");
        }
        assert_eq!(world.github.requests(), 0, "{case}");

        // Each endpoint asks GitHub itself, and the server holds the answer
        assert_eq!(world.listed(named(&renamed)).await, ["widgets"], "{case}");
        assert_eq!(world.github.requests(), 1, "{case}");
        let setup = world.setup(&project, named(&old)).await;
        assert_eq!(setup["lookup"], "only", "{case}");
        assert_eq!(world.github.requests(), 2, "{case}");
        assert_eq!(world.listed(named(&old)).await, ["widgets"], "{case}");
        assert_eq!(world.github.requests(), 2, "{case}");
        assert_eq!(setup["repository"], github_url(stored), "{case}");
    }

    // GitHub shows nothing at the name, so the name decides, without regard to case
    let world = World::new(&[]).await;
    let project = world.project("Widgets").await;
    world.set_up(&project, &old);
    world.link(&project, 1, "acme/widgets");
    let loud = github_url("ACME/Widgets");
    assert_eq!(world.listed(named(&loud)).await, ["widgets"]);
    assert_eq!(world.listed(named(&renamed)).await, [""; 0]);
}

// A checkout whose git remote has the approved name of a private repository that GitHub has renamed
// since, and nobody who says its ID. Kills a setup that this name does not find, or that takes it for
// another repository, and an approved name that counts for a repository with another ID or beside
// another one that holds the project.
#[tokio::test]
async fn the_approved_name_finds_a_renamed_repository() {
    let old = github_url("acme/widgets");
    let renamed = github_url("acme/renamed");
    for has_access in [false, true] {
        let world = World::new(&[]).await;
        let project = world.project("Widgets").await;
        world.write(&QueryProjectSetup {
            repository_url: Some(renamed.parse().unwrap()),
            repository_id: Some(1.try_into().unwrap()),
            ..world.approval(&project, &old)
        });
        if has_access {
            world.give_access(&project, 1, "acme/renamed");
        } else {
            world.link(&project, 1, "acme/renamed");
        }

        let setup = world.setup(&project, named(&old)).await;
        assert_eq!(setup["lookup"], "only", "{has_access}");
        assert_eq!(setup["repository"], renamed, "{has_access}");
        let by_id = world.setup(&project, known(&renamed, "1")).await;
        assert_eq!(setup, by_id, "{has_access}");
        assert_eq!(world.listed(named(&old)).await, ["widgets"], "{has_access}");

        let setup = world.setup(&project, known(&old, "7")).await;
        assert_eq!(setup["lookup"], "held", "{has_access}");
        assert_eq!(world.listed(known(&old, "7")).await, [""; 0]);
        if !has_access {
            world.link(&project, 2, "acme/other");
            let setup = world.setup(&project, named(&old)).await;
            assert_eq!(setup["lookup"], "held");
            assert_eq!(setup["ci"]["reason"], "other_repository", "{setup}");
            assert_eq!(world.listed(named(&old)).await, [""; 0]);
        }
    }
}

// Kills a person who uses up what GitHub lets the server read for everybody, and one who then has no
// answer although the name alone tells the repository.
#[tokio::test]
async fn a_person_can_make_the_server_read_only_so_many_ids() {
    /// The reads that 1 person can make in a minute.
    const READS: usize = 16;
    let options = TestServerOptions {
        rate_limiting: Some(RateLimiting::default()),
        ..TestServerOptions::default()
    };
    let world = World::with(&[], options).await;
    let project = world.project("Widgets").await;
    let widgets = github_url("acme/widgets");
    world.set_up(&project, &widgets);
    for i in 0..READS {
        let unknown = github_url(&format!("acme/unknown-{i}"));
        if i % 2 == 0 {
            world.listed(named(&unknown)).await;
        } else {
            world.setup(&project, named(&unknown)).await;
        }
    }
    assert_eq!(world.github.requests(), READS);
    assert_eq!(world.listed(named(&widgets)).await, ["widgets"]);
    let setup = world.setup(&project, named(&widgets)).await;
    assert_eq!(setup["lookup"], "only");
    // Nothing of these needs a read
    world.listed(named(&github_url("acme/unknown-0"))).await;
    world.listed(known(&widgets, "1")).await;
    world.listed(named(ELSEWHERE)).await;
    world.setup(&project, NOBODY).await;
    assert_eq!(world.github.requests(), READS);
}

// Kills a read that GitHub fails to answer and that each load of a page sends again, one that is
// never sent again, and one that somebody else then gets no answer for.
#[tokio::test]
async fn a_failed_read_is_held_for_a_minute_for_its_reader() {
    let options = TestServerOptions {
        rate_limiting: Some(RateLimiting::default()),
        ..TestServerOptions::default()
    };
    let failure = ("/repos/acme/widgets".to_owned(), (500, "{}".to_owned()));
    let world = Box::pin(World::with_answers([failure].into(), options)).await;
    let project = world.project("Widgets").await;
    let widgets = github_url("acme/widgets");
    world.set_up(&project, &widgets);
    for _ in 0..20 {
        assert_eq!(world.listed(named(&widgets)).await, ["widgets"]);
        let setup = world.setup(&project, named(&widgets)).await;
        assert_eq!(setup["lookup"], "only");
    }
    assert_eq!(world.github.requests(), 1);
    world.list(&world.admin, named(&widgets)).await.ok();
    assert_eq!(world.github.requests(), 2);
    world.clock.advance(59);
    world.listed(named(&widgets)).await;
    assert_eq!(world.github.requests(), 2);
    world.clock.advance(1);
    world.listed(named(&widgets)).await;
    assert_eq!(world.github.requests(), 3);
}

// Kills an ID that counts for a repository on another host, where it is the ID of another one.
#[tokio::test]
async fn an_id_counts_only_on_the_servers_github() {
    let world = World::new(&[]).await;
    let project = world.project("Widgets").await;
    world.set_up(&project, &github_url("acme/widgets"));
    world.link(&project, 1, "acme/widgets");
    assert_eq!(world.listed(known(ELSEWHERE, "1")).await, [""; 0]);
    let setup = world.setup(&project, known(ELSEWHERE, "1")).await;
    assert_eq!(setup["lookup"], "held");
    assert_eq!(setup["ci"]["access"], "key");
}

// Kills each value of `lookup` in the place of another one, for everything that can say which
// repository a project names.
#[tokio::test]
async fn a_lookup_says_how_the_repository_stands_to_the_project() {
    const WIDGETS: &str = "https://github.com/acme/widgets";
    const OTHER: &str = "https://github.com/acme/other";

    #[derive(Clone, Copy)]
    enum Names {
        Nothing,
        Link,
        Access,
        EndedAccess,
        AccessElsewhere,
    }

    let world = World::new(&[]).await;
    // `widgets` has the ID 1, and `other` has 2. What names `other` is beside a setup of `widgets`.
    for (i, (case, names, has_repository, widgets, other)) in [
        ("a setup alone", Names::Nothing, true, "only", "other"),
        (
            "one of no repository",
            Names::Nothing,
            false,
            "other",
            "other",
        ),
        ("a link", Names::Link, true, "held", "only"),
        ("a link alone", Names::Link, false, "held", "only"),
        ("an access", Names::Access, true, "held", "only"),
        (
            "an access that ended",
            Names::EndedAccess,
            true,
            "only",
            "other",
        ),
        (
            "one that ended alone",
            Names::EndedAccess,
            false,
            "other",
            "only",
        ),
        (
            "an access of another GitHub",
            Names::AccessElsewhere,
            true,
            "held",
            "held",
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let project = world.project(&format!("Case {i}")).await;
        if has_repository {
            world.set_up(&project, WIDGETS);
        } else {
            world.write(&world.least(&project));
        }
        match names {
            Names::Nothing => {},
            Names::Link => world.link(&project, 2, "acme/other"),
            Names::Access => world.give_access(&project, 2, "acme/other"),
            Names::EndedAccess => {
                world.give_access(&project, 2, "acme/other");
                world.end_access(&project, NOW);
            },
            Names::AccessElsewhere => world.give_access_by(
                "https://github.example.com/_services/token",
                &project,
                2,
                "acme/other",
            ),
        }
        for (caller, expected) in [(known(WIDGETS, "1"), widgets), (known(OTHER, "2"), other)] {
            let setup = world.setup(&project, caller).await;
            assert_eq!(setup["lookup"], expected, "{case} {caller:?}");
            let is_listed = !world.listed(caller).await.is_empty();
            assert_eq!(is_listed, expected == "only", "{case} {caller:?}");
        }
        assert!(world.setup(&project, NOBODY).await.get("lookup").is_none());
        diesel::update(schema::project::table.filter(schema::project::uuid.eq(project.uuid)))
            .set(schema::project::deleted.eq(Some(at(NOW))))
            .execute(&mut world.server.db_conn())
            .unwrap();
    }

    // Two projects of 1 repository, and then a third one that has no setup
    let gateway = world.project("Gateway").await;
    world.set_up(&gateway, WIDGETS);
    let plain = world.project("Plain").await;
    world.link(&plain, 1, "acme/widgets");
    let setup = world.setup(&gateway, known(WIDGETS, "1")).await;
    assert_eq!(setup["lookup"], "only");
    let parser = world.project("Parser").await;
    world.set_up(&parser, WIDGETS);
    for project in [&gateway, &parser] {
        let setup = world.setup(project, known(WIDGETS, "1")).await;
        assert_eq!(setup["lookup"], "several");
    }
}

// Kills a repository that waits and is not told from a third one, one that a rename or a missing ID
// hides, a new repository that took its name, and an answer that has its IDs.
#[tokio::test]
async fn a_repository_that_waits_is_wanted() {
    const ID: u64 = 987_654_321;
    let world = World::new(&[]).await;
    let project = world.project("Widgets").await;
    let id = &ID.to_string();
    let waits = &github_url("acme/waits");
    let renamed = &github_url("acme/renamed");
    world.link(&project, 2, "acme/holds");
    let holds = world.approval(&project, &github_url("acme/holds"));

    for (repository, repository_id, caller, expected) in [
        (waits, Some(ID), known(waits, id), "wanted"),
        (waits, Some(ID), known(renamed, id), "wanted"),
        (waits, Some(ID), named(waits), "wanted"),
        (waits, Some(ID), known(waits, "7"), "held"),
        (waits, Some(ID), named(renamed), "held"),
        (waits, None, known(waits, id), "wanted"),
        (waits, None, named(waits), "wanted"),
        (waits, None, known(renamed, id), "held"),
        (&ELSEWHERE.to_owned(), None, named(ELSEWHERE), "wanted"),
        (&ELSEWHERE.to_owned(), None, named(waits), "held"),
    ] {
        world.write(&QueryProjectSetup {
            wanted: Some(wanted(repository, repository_id)),
            ..holds.clone()
        });
        let setup = world.setup(&project, caller).await;
        assert_eq!(setup["lookup"], expected, "{repository_id:?} {caller:?}");
        assert_eq!(setup["wanted"], *repository);
        assert_eq!(setup["repository"], github_url("acme/holds"));
        assert_eq!(setup["default_branch"], "trunk");
        assert!(!setup.to_string().contains(id), "{setup}");
        assert_eq!(world.listed(caller).await, [""; 0]);
    }

    // Nothing holds the project now, so an approval can change it, and nothing waits
    world.write(&QueryProjectSetup {
        wanted: Some(wanted(waits, Some(ID))),
        ..holds.clone()
    });
    let project_id = world.project_id(&project);
    diesel::delete(
        schema::linked_repository::table
            .filter(schema::linked_repository::project_id.eq(project_id)),
    )
    .execute(&mut world.server.db_conn())
    .unwrap();
    let setup = world.setup(&project, known(waits, id)).await;
    assert_eq!(setup["lookup"], "other");
    world.write(&holds);
    assert!(world.setup(&project, NOBODY).await.get("wanted").is_none());
}

// Kills an answer for the project's repository where the caller has another one, for a caller on
// another host that is told to act on GitHub, and for nobody's repository where the caller gives
// none.
#[tokio::test]
async fn ci_is_that_of_the_callers_repository() {
    const WIDGETS: &str = "https://github.com/acme/widgets";
    let app = github::app("http://127.0.0.1:1".parse().unwrap());
    let options = TestServerOptions {
        github_app: Some(Arc::new(app)),
        ..TestServerOptions::default()
    };
    let world = World::with(&[], options).await;
    let project = world.project("Widgets").await;
    world.set_up(&project, WIDGETS);
    let ci = async |caller: Caller<'_>| world.setup(&project, caller).await["ci"].clone();
    let key = json!({ "access": "key", "proven": false, "job": "wait" });
    assert_eq!(ci(NOBODY).await, key);

    world.give_access(&project, 1, "acme/widgets");
    let granted = json!({
        "access": "granted",
        "repository": "acme/widgets",
        "proven": false,
        "job": "wait",
    });
    for caller in [NOBODY, known(WIDGETS, "1"), named(WIDGETS)] {
        assert_eq!(ci(caller).await, granted, "{caller:?}");
    }
    let other = json!({
        "access": "none",
        "reason": "other_repository",
        "repository": "acme/widgets",
        "proven": false,
        "job": "wait",
    });
    assert_eq!(ci(known(WIDGETS, "7")).await, other);
    assert_eq!(ci(named(ELSEWHERE)).await["access"], "key");

    // The link is what lets a job leave its results to Bencher
    world.link(&project, 1, "acme/widgets");
    assert_eq!(ci(NOBODY).await["job"], "detach");
    assert_eq!(ci(known(WIDGETS, "7")).await["job"], "wait");
}

// Kills a server that gives no job a token and says that one gets a token.
#[tokio::test]
async fn a_server_with_a_loopback_console_needs_a_key() {
    let options = TestServerOptions {
        console_url: Some("http://localhost:3000".parse().unwrap()),
        ..TestServerOptions::default()
    };
    let world = World::with(&[], options).await;
    let project = world.project("Widgets").await;
    world.set_up(&project, &github_url("acme/widgets"));
    world.give_access(&project, 1, "acme/widgets");
    let setup = world.setup(&project, NOBODY).await;
    assert_eq!(setup["ci"]["access"], "key");
}

// Kills a server with no GitHub App that offers a job what only the app can do, or that has no
// answer.
#[tokio::test]
async fn a_server_without_a_github_app_has_setups() {
    let world = World::new(&[]).await;
    let project = world.project("Widgets").await;
    world.set_up(&project, &github_url("acme/widgets"));
    world.link(&project, 1, "acme/widgets");
    let setup = world.setup(&project, NOBODY).await;
    assert_eq!(setup["ci"]["job"], "wait");
    assert!(setup["project"].get("github_link").is_none(), "{setup}");
}

// Kills a field of the approval that the answer loses, and what an approval said of 1 repository
// that the answer says of another one.
#[tokio::test]
async fn an_answer_says_what_the_person_approved() {
    const WIDGETS: &str = "https://github.com/acme/widgets";
    let world = World::new(&[]).await;
    let project = world.project("Widgets").await;
    let approval = world.approval(&project, WIDGETS);
    world.write(&approval);
    let setup = world.setup(&project, NOBODY).await;
    assert_eq!(setup["project"]["uuid"], json!(project.uuid));
    assert_eq!(setup["project"]["bmf_version"], 1);
    assert_eq!(setup["organization"], json!(world.org.slug));
    assert_eq!(setup["repository"], WIDGETS);
    assert_eq!(setup["default_branch"], "trunk");
    assert_eq!(setup["directory"], "services/gateway");
    assert_eq!(setup["push"], false);
    assert_eq!(setup["approved"], json!(at(NOW)));
    assert_eq!(
        setup["url"],
        format!("{CONSOLE_URL}/console/projects/widgets/setup")
    );
    for push in [Some(true), None] {
        world.write(&QueryProjectSetup {
            push,
            ..approval.clone()
        });
        assert_eq!(world.setup(&project, NOBODY).await["push"], json!(push));
    }

    // The branch and the directory of a checkout with no remote are of the project
    world.write(&QueryProjectSetup {
        repository: None,
        repository_url: None,
        ..approval.clone()
    });
    let setup = world.setup(&project, NOBODY).await;
    assert!(setup.get("repository").is_none(), "{setup}");
    assert_eq!(setup["directory"], "services/gateway");

    // The same repository by a new name, which only its ID tells
    world.write(&QueryProjectSetup {
        repository_url: Some(github_url("acme/renamed").parse().unwrap()),
        repository_id: Some(1.try_into().unwrap()),
        modified: at(NOW + 1),
        ..approval
    });
    world.give_access(&project, 1, "acme/renamed");
    let setup = world.setup(&project, NOBODY).await;
    assert_eq!(setup["repository"], github_url("acme/renamed"));
    assert_eq!(setup["default_branch"], "trunk");
    assert_eq!(setup["directory"], "services/gateway");
    assert_eq!(setup["push"], false);
    assert_eq!(setup["approved"], json!(at(NOW)));
    let renamed = github_url("acme/renamed");
    let list = world.list(&world.ada, known(&renamed, "1")).await.ok();
    assert_eq!(list[0]["directory"], "services/gateway", "{list}");
    assert_eq!(list[0]["approved"], json!(at(NOW)), "{list}");

    // A person linked another repository since
    world.end_access(&project, NOW + 1);
    world.link(&project, 2, "acme/other");
    let setup = world.setup(&project, NOBODY).await;
    assert_eq!(setup["repository"], github_url("acme/other"));
    for field in ["default_branch", "directory", "push"] {
        assert!(setup.get(field).is_none(), "{field} {setup}");
    }
    let other = github_url("acme/other");
    let list = world.list(&world.ada, named(&other)).await.ok();
    assert_eq!(slugs(&list), ["widgets"]);
    assert!(list[0].get("directory").is_none(), "{list}");
}

// Kills a branch, a directory, or a push claim that stands beside a repository which it is not of: one
// that this server does not know, and one that a person linked to the project of a checkout with no
// remote.
#[tokio::test]
async fn what_an_approval_says_is_of_its_own_repository() {
    let world = World::new(&[]).await;
    let facts = ["default_branch", "directory", "push"];

    let elsewhere = world.project("Elsewhere").await;
    world.set_up(&elsewhere, &github_url("acme/widgets"));
    world.give_access_by(
        "https://github.example.com/_services/token",
        &elsewhere,
        1,
        "acme/widgets",
    );
    let bare = world.project("Bare").await;
    world.write(&QueryProjectSetup {
        repository: None,
        repository_url: None,
        ..world.approval(&bare, ELSEWHERE)
    });
    world.link(&bare, 1, "acme/widgets");
    let mirrored = world.project("Mirrored").await;
    world.set_up(&mirrored, ELSEWHERE);
    world.link(&mirrored, 1, "acme/widgets");
    for (project, repository) in [
        (&elsewhere, Value::Null),
        (&bare, json!(github_url("acme/widgets"))),
        (&mirrored, json!(github_url("acme/widgets"))),
    ] {
        let setup = world.setup(project, NOBODY).await;
        assert_eq!(setup["repository"], repository, "{setup}");
        for field in facts {
            assert!(setup.get(field).is_none(), "{field} {setup}");
        }
    }
    let widgets = github_url("acme/widgets");
    let list = world.list(&world.ada, known(&widgets, "1")).await.ok();
    assert_eq!(slugs(&list), ["bare", "mirrored"]);
    for setup in list.as_array().unwrap() {
        assert!(setup.get("directory").is_none(), "{list}");
    }
}

// Kills a list that has another directory than the setup of the same project, because the two
// compare its repository with another one after a rename.
#[tokio::test]
async fn the_list_and_the_setup_say_the_same_of_a_renamed_repository() {
    let world = World::new(&[]).await;
    let old = github_url("acme/widgets");
    let new = github_url("acme/renamed");
    for (has_access, named_as, caller) in [
        (false, "acme/widgets", &new),
        (false, "acme/renamed", &old),
        (true, "acme/widgets", &new),
        (true, "acme/renamed", &old),
    ] {
        let case = format!("Case {has_access} {named_as}");
        // A name stays taken after a delete
        let name = case.replace('/', " ");
        let project = world.project(&name).await;
        world.write(&QueryProjectSetup {
            repository_id: Some(1.try_into().unwrap()),
            ..world.approval(&project, &old)
        });
        if has_access {
            world.give_access(&project, 1, named_as);
        } else {
            world.link(&project, 1, named_as);
        }

        let setup = world.setup(&project, known(caller, "1")).await;
        let list = world.list(&world.ada, known(caller, "1")).await.ok();

        assert_eq!(setup["lookup"], "only", "{case}");
        assert_eq!(list.as_array().map(Vec::len), Some(1), "{case}");
        assert_eq!(list[0].get("directory"), setup.get("directory"), "{case}");
        assert_eq!(setup["directory"], "services/gateway", "{case}");
        diesel::update(schema::project::table.filter(schema::project::uuid.eq(project.uuid)))
            .set(schema::project::deleted.eq(Some(at(NOW))))
            .execute(&mut world.server.db_conn())
            .unwrap();
    }
}

// Kills a plan of another organization of the server, for one that has none.
#[tokio::test]
async fn a_setup_has_the_plan_of_its_own_organization() {
    let stub = stripe(vec![cloud_plan(
        "sub_later",
        "active",
        pro_item(),
        ORGANIZATION,
    )])
    .await;
    let world = World::with(&[], cloud(&stub)).await;
    let project = world.project("Widgets").await;
    world.set_up(&project, &github_url("acme/widgets"));
    let later = world.server.create_org(&world.ada, "Later").await;
    insert_metered_plan(&world.server, &later, "sub_later");
    let setup = world.setup(&project, NOBODY).await;
    assert_eq!(setup["plan"]["level"], "free", "{setup}");
}

// Kills the limits of 1 plan for another one, and a plan that is shown although it ended.
#[tokio::test]
async fn a_setup_has_the_limits_of_its_plan() {
    let subscription = |id, status, item| cloud_plan(id, status, item, ORGANIZATION);
    let stub = stripe(vec![
        subscription("sub_active", "active", pro_item()),
        subscription("sub_trial", "trialing", pro_item()),
        subscription("sub_enterprise", "active", deal_item()),
        subscription("sub_late", "past_due", pro_item()),
        subscription("sub_unpaid", "unpaid", pro_item()),
        subscription("sub_paused", "paused", pro_item()),
        subscription("sub_incomplete", "incomplete", pro_item()),
        subscription("sub_canceled", "canceled", pro_item()),
        self_hosted_deal("sub_deal", "active", ORGANIZATION),
    ])
    .await;
    let world = World::with(&[], cloud(&stub)).await;
    let limited =
        |level: &str| json!({ "level": level, "job_timeout_seconds": 300, "concurrent_jobs": 1 });
    let paid = |level: &str| json!({ "level": level, "job_timeout_seconds": 3600 });
    for (i, (subscription, plan)) in [
        (None, limited("free")),
        (Some("sub_active"), paid("pro")),
        (Some("sub_trial"), paid("pro")),
        (Some("sub_enterprise"), paid("enterprise")),
        // The job limits are those of an active plan alone
        (Some("sub_late"), limited("pro")),
        (Some("sub_unpaid"), limited("pro")),
        (Some("sub_paused"), limited("pro")),
        (Some("sub_incomplete"), limited("pro")),
        (Some("sub_canceled"), limited("free")),
        (Some("sub_gone"), limited("free")),
        // The plan is for the organization of another server
        (Some("sub_deal"), limited("enterprise")),
    ]
    .into_iter()
    .enumerate()
    {
        let org = world
            .server
            .create_org(&world.ada, &format!("Org {i}"))
            .await;
        let project = world
            .server
            .create_project(&world.ada, &org, &format!("Project {i}"))
            .await;
        world.set_up(&project, &github_url("acme/widgets"));
        match subscription {
            Some("sub_deal") => {
                let license = sign_license(org.uuid, 500, at(NOW), at(NOW + 365 * DAY));
                insert_licensed_plan(&world.server, &org, "sub_deal", &license);
            },
            Some(subscription) => insert_metered_plan(&world.server, &org, subscription),
            None => {},
        }
        let setup = world.setup(&project, NOBODY).await;
        assert_eq!(setup["plan"], plan, "{subscription:?}");
    }
}

// Kills a server that sells no plan and shows one.
#[tokio::test]
async fn a_server_that_sells_no_plans_shows_none() {
    let world = World::new(&[]).await;
    let project = world.project("Widgets").await;
    world.set_up(&project, &github_url("acme/widgets"));
    let setup = world.setup(&project, NOBODY).await;
    assert!(setup.get("plan").is_none(), "{setup}");
}

// Kills a plan that is shown as gone when Stripe does not say, and an answer that never comes. Time
// is paused, so the wait passes in virtual time. A list needs no plan.
#[tokio::test]
async fn a_setup_needs_an_answer_from_stripe() {
    const STALL: Duration = Duration::from_mins(10);
    // A subscription that is no plan
    let broken = cloud_plan("sub_broken", "active", bare_metal_item(), ORGANIZATION);
    let stub = stripe(vec![broken]).await;
    let world = World::with(&[], cloud(&stub)).await;
    let project = world.project("Widgets").await;
    let widgets = github_url("acme/widgets");
    world.set_up(&project, &widgets);
    insert_metered_plan(&world.server, &world.org, "sub_broken");
    world
        .view(&world.ada, &project, NOBODY)
        .await
        .assert_error(StatusCode::SERVICE_UNAVAILABLE, "billing_unavailable");

    stub.delay(STALL);
    assert_eq!(world.listed(known(&widgets, "1")).await, ["widgets"]);
    tokio::time::pause();
    let started = Instant::now();
    let answer = world.view(&world.ada, &project, NOBODY).await;
    let waited = started.elapsed();
    tokio::time::resume();
    answer.assert_error(StatusCode::SERVICE_UNAVAILABLE, "billing_unavailable");
    assert!(waited < STALL, "{waited:?}");
}

// Kills a bare metal run that nothing could take: on a server with no fallback spec, with one of
// another platform, or with no runner for it. Kills an image of a registry without its port.
#[tokio::test]
async fn bare_metal_needs_a_runner_of_the_fallback_spec() {
    let widgets = github_url("acme/widgets");
    let read = async |world: &World, project: &TestProject| {
        world
            .setup(project, NOBODY)
            .await
            .get("bare_metal")
            .cloned()
    };

    let world = World::new(&[]).await;
    let project = world.project("Widgets").await;
    world.set_up(&project, &widgets);
    assert_eq!(read(&world, &project).await, None);

    let spec_id = bare_metal(&world, "linux", "x86_64");
    let shown = json!({
        "registry": "localhost:6610",
        "image": "localhost:6610/widgets",
        "platform": "linux/amd64",
        "spec": "intel-v1",
        "testbed": "Intel v1",
    });
    assert_eq!(read(&world, &project).await, Some(shown.clone()));

    let archive_runner = |archived: Option<DateTime>| {
        diesel::update(schema::runner::table)
            .set(schema::runner::archived.eq(archived))
            .execute(&mut world.server.db_conn())
            .unwrap();
    };
    archive_runner(Some(at(NOW)));
    assert_eq!(read(&world, &project).await, None);
    archive_runner(None);
    assert_eq!(read(&world, &project).await, Some(shown.clone()));

    // The runner takes the jobs of another spec
    let serve = |spec_id: i32| {
        diesel::update(schema::runner_spec::table)
            .set(schema::runner_spec::spec_id.eq(spec_id))
            .execute(&mut world.server.db_conn())
            .unwrap();
    };
    serve(insert_spec(&world, "Intel v2", "linux", "x86_64"));
    assert_eq!(read(&world, &project).await, None);
    serve(spec_id);
    assert_eq!(read(&world, &project).await, Some(shown));

    diesel::update(schema::spec::table.filter(schema::spec::id.eq(spec_id)))
        .set(schema::spec::fallback.eq(None::<DateTime>))
        .execute(&mut world.server.db_conn())
        .unwrap();
    assert_eq!(read(&world, &project).await, None);

    for (os, architecture) in [("linux", "aarch64"), ("macos", "x86_64")] {
        let world = World::new(&[]).await;
        let project = world.project("Widgets").await;
        world.set_up(&project, &widgets);
        bare_metal(&world, os, architecture);
        assert_eq!(read(&world, &project).await, None, "{os} {architecture}");
    }
}

// Kills a link that the app has lost and that still lets a job leave its results to Bencher.
#[tokio::test]
async fn a_link_that_ended_holds_the_project_and_posts_nothing() {
    const WIDGETS: &str = "https://github.com/acme/widgets";
    let app = github::app("http://127.0.0.1:1".parse().unwrap());
    let options = TestServerOptions {
        github_app: Some(Arc::new(app)),
        ..TestServerOptions::default()
    };
    let world = World::with(&[], options).await;
    let project = world.project("Widgets").await;
    world.set_up(&project, WIDGETS);
    let link = QueryLinkedRepository {
        status: LinkedRepositoryStatus::Disconnected,
        reason: Some(LinkedRepositoryReason::Uninstalled),
        ..world
            .server
            .link_repository(&project, &world.ada, INSTALLATION, 1, "acme/widgets")
    };
    link.replace(&mut world.server.db_conn()).unwrap();
    let setup = world.setup(&project, known(WIDGETS, "1")).await;
    assert_eq!(setup["lookup"], "only");
    assert_eq!(setup["ci"]["job"], "wait");
    let setup = world.setup(&project, known(WIDGETS, "7")).await;
    assert_eq!(setup["lookup"], "held");
}
