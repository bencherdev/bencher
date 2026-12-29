#![cfg(feature = "plus")]
#![expect(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::tests_outside_test_module,
    reason = "integration test file"
)]
//! Integration tests for what the runs of a project say of its setup.

use std::{
    collections::HashMap,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use bencher_api_tests::{
    TestClock, TestProject, TestServer, TestServerOptions, TestUser, bearer,
    github::{self, GitHubServer, Issuer, key_set},
    helpers::{
        grant_organization_role, grant_project_role, seed_cli_grant, seed_token, setup_approval,
    },
};
use bencher_json::{
    CiToken, CiTokenHash, DateTime, GitHubRepositoryId, JsonReport, ProjectKeyHash, ReportUuid,
    project::report::ParseOutcome, system::config::JsonRateLimiting,
};
use bencher_rbac::{organization::Role as OrganizationRole, project::Role};
use bencher_schema::{
    context::RateLimiting,
    model::{
        project::{
            ProjectId,
            ci_access::{CiAccessId, CiGrant, InsertCiAccess, InsertCiToken, QueryCiAccess},
            key::ProjectKeyId,
            linked_repository::QueryLinkedRepository,
            project_setup::{
                QueryProjectSetup, SetupProgress, SetupRefusal, SetupRequest, SetupWanted,
            },
            report::ReportId,
        },
        stored_json::StoredJson,
        user::UserId,
    },
    schema,
};
use diesel::{
    Connection as _, ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _,
    connection::{InstrumentationEvent, SimpleConnection as _},
};
use http::StatusCode;

/// Long past, so only the server's own clock can say when a report was made.
const NOW: i64 = 1_789_344_000;
const CONSOLE_URL: &str = "https://bencher.example.com";
const OWNER: u64 = 1024;
const WIDGETS: Repository = Repository(1, "acme/widgets");
const RENAMED: Repository = Repository(1, "acme/renamed");
/// The repository that holds the project while [`WIDGETS`] waits.
const OLD: Repository = Repository(2, "acme/old");
/// Another repository with the name of [`WIDGETS`], such as one that was made after a rename.
const RECREATED: Repository = Repository(3, "acme/widgets");
const WIDGETS_URL: &str = "https://github.com/acme/widgets";
const OLD_URL: &str = "https://github.com/acme/old";
/// A repository on a GitLab, whose web pages are at another host and port than its git remote.
const GITLAB_REMOTE: &str = "https://git.acme.dev/acme/widgets";
const GITLAB_WEB: &str = "https://gitlab.acme.dev:8443/Acme/Widgets";

/// The ID and the name of a repository on GitHub.
#[derive(Debug, Clone, Copy)]
struct Repository(u64, &'static str);

impl Repository {
    fn id(self) -> GitHubRepositoryId {
        let Self(id, _) = self;
        id.try_into().expect("Invalid ID")
    }
}

struct Setup {
    server: TestServer,
    clock: TestClock,
    /// Who approves the setup.
    leader: TestUser,
    /// Another member, who can send runs.
    member: TestUser,
    project: TestProject,
    /// It answers for as long as it lives.
    _github: GitHubServer,
}

/// A server whose GitHub gives its signing keys and shows no repository, and a project with no setup.
async fn setup() -> Setup {
    Box::pin(setup_with(TestServerOptions::default())).await
}

async fn setup_with(options: TestServerOptions) -> Setup {
    let answers = vec![
        key_set(&[Issuer::new("key").jwk()]),
        (404, r#"{"message":"Not Found"}"#.to_owned()),
    ];
    let github = GitHubServer::start(answers).await;
    let clock = TestClock::new(at(NOW));
    let server = TestServer::new_with_options(TestServerOptions {
        clock: Some(clock.clock()),
        console_url: Some(CONSOLE_URL.parse().expect("Invalid console URL")),
        github_actions: Some(Arc::new(github::actions(github.base()))),
        ..options
    })
    .await;
    // The first user is a server admin, who may do anything.
    server.signup("Admin User", "admin@example.com").await;
    let leader = server.signup("Leader User", "leader@example.com").await;
    let member = server.signup("Member User", "member@example.com").await;
    let org = server.create_org(&leader, "Setup Org").await;
    let project = server.create_project(&leader, &org, "Setup Project").await;
    grant_organization_role(&server, &member, &org, OrganizationRole::Member);
    grant_project_role(&server, &member, project.slug.as_ref(), Role::Maintainer);
    Setup {
        server,
        clock,
        leader,
        member,
        project,
        _github: github,
    }
}

impl Setup {
    fn project_id(&self) -> ProjectId {
        schema::project::table
            .filter(schema::project::uuid.eq(self.project.uuid))
            .select(schema::project::id)
            .first(&mut self.server.db_conn())
            .expect("No project")
    }

    fn user_id(&self, user: &TestUser) -> UserId {
        schema::user::table
            .filter(schema::user::uuid.eq(user.uuid))
            .select(schema::user::id)
            .first(&mut self.server.db_conn())
            .expect("No user")
    }

    /// The setup that the leader approves now.
    fn approval(&self, repository: Option<&str>) -> QueryProjectSetup {
        setup_approval(&self.server, &self.project, &self.leader, repository)
    }

    fn write(&self, setup: &QueryProjectSetup) {
        setup
            .replace(&mut self.server.db_conn())
            .expect("Failed to write the setup");
    }

    /// The leader approves [`WIDGETS`] now, whose ID the approval knows.
    fn approve(&self) -> QueryProjectSetup {
        let setup = QueryProjectSetup {
            repository_id: Some(WIDGETS.id()),
            ..self.approval(Some(WIDGETS_URL))
        };
        self.write(&setup);
        setup
    }

    /// The leader approves [`WIDGETS`] now, while [`OLD`] holds the project.
    fn approve_waiting(&self) -> QueryProjectSetup {
        let setup = QueryProjectSetup {
            repository_id: Some(OLD.id()),
            wanted: Some(StoredJson(SetupWanted {
                repository: WIDGETS_URL.parse().expect("Invalid repository"),
                repository_id: Some(WIDGETS.id()),
                owner_id: Some(OWNER.try_into().expect("Invalid ID")),
                default_branch: Some("main".parse().expect("Invalid branch")),
                directory: None,
                push: Some(true),
            })),
            ..self.approval(Some(OLD_URL))
        };
        self.write(&setup);
        setup
    }

    fn stored(&self) -> Option<QueryProjectSetup> {
        QueryProjectSetup::get(&mut self.server.db_conn(), self.project_id())
            .expect("Failed to read the setup")
    }

    /// When the baseline and Checked were reached, and by which reports.
    fn reached(&self) -> Reached {
        let SetupProgress {
            baseline,
            baseline_report_id,
            checked,
            checked_report_id,
            ..
        } = self.stored().expect("No setup").progress;
        Reached {
            baseline: (baseline, baseline_report_id),
            checked: (checked, checked_report_id),
        }
    }

    /// A link of the project, connected.
    fn link(&self, Repository(id, name): Repository) {
        self.server
            .link_repository(&self.project, &self.leader, 2048, id, name);
    }

    /// Give the link the name that a mint for it has returned.
    fn rename_link(&self, Repository(_, name): Repository) {
        let conn = &mut self.server.db_conn();
        let link = QueryLinkedRepository::get(conn, self.project_id()).expect("Failed to read");
        let host = self.server.context().github_actions.host();
        link.expect("No link")
            .write_full_name(conn, host, &name.parse().expect("Invalid name"))
            .expect("Failed to write the name");
    }

    /// Give the repository the project's CI access, in place of any other, and get a token of its job.
    fn job_of(&self, Repository(id, name): Repository) -> Credential {
        let conn = &mut self.server.db_conn();
        let now = self.clock.now();
        QueryCiAccess::remove(conn, self.project_id(), now).expect("Failed to end the access");
        let grant = CiGrant {
            user_id: self.user_id(&self.leader),
            issuer: self.server.context().github_actions.issuer().clone(),
            repository_id: id.try_into().expect("Invalid ID"),
            owner_id: OWNER.try_into().expect("Invalid ID"),
            full_name: name.parse().expect("Invalid name"),
        };
        diesel::insert_into(schema::ci_access::table)
            .values(InsertCiAccess::new(self.project_id(), grant, None, now))
            .execute(conn)
            .expect("Failed to insert the access");
        let access: CiAccessId = schema::ci_access::table
            .order(schema::ci_access::id.desc())
            .select(schema::ci_access::id)
            .first(conn)
            .expect("No access");
        let token = CiToken::generate();
        diesel::insert_into(schema::ci_token::table)
            .values(InsertCiToken {
                ci_access_id: access,
                token_hash: CiTokenHash::from(&token),
                pull_request: None,
                created: now,
                expiration: at(now.timestamp() + 900),
            })
            .execute(conn)
            .expect("Failed to insert the token");
        Credential(token.as_ref().to_owned())
    }

    /// A key of the project.
    async fn key(&self, name: &str) -> (Credential, ProjectKeyId) {
        let key = self
            .server
            .create_project_key(&self.leader, &self.project, name)
            .await
            .key;
        let id = schema::project_key::table
            .filter(schema::project_key::key_hash.eq(ProjectKeyHash::from(&key)))
            .select(schema::project_key::id)
            .first(&mut self.server.db_conn())
            .expect("No key");
        (Credential(key.as_ref().to_owned()), id)
    }

    /// The leader's sign-in of the Bencher CLI.
    fn cli_sign_in(&self) -> Credential {
        let scopes = "user".parse().expect("Invalid scope");
        let grant = seed_cli_grant(&self.server, &self.leader, &scopes, None, self.clock.now());
        Credential(grant.access_token.as_ref().to_owned())
    }

    fn leader(&self) -> Credential {
        Credential(self.leader.token.clone())
    }

    fn member(&self) -> Credential {
        Credential(self.member.token.clone())
    }

    /// What the API answers a run of the project.
    async fn send(&self, credential: &Credential, run: &Run) -> (StatusCode, String) {
        let Credential(credential) = credential;
        let response = self
            .server
            .client
            .post(self.server.api_url("/v0/run"))
            .header(
                bencher_json::AUTHORIZATION,
                bencher_json::bearer_header(credential),
            )
            .json(&run.body(&self.project))
            .send()
            .await
            .expect("Request failed");
        let status = response.status();
        (status, response.text().await.expect("Failed to read"))
    }

    /// Send the run a second after what came before it.
    async fn run(&self, credential: &Credential, run: &Run) -> Landed {
        self.clock.advance(1);
        let (status, body) = self.send(credential, run).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        let report: JsonReport = serde_json::from_str(&body).expect("Invalid report");
        let alerts = report.alerts.as_ref().map_or(0, Vec::len);
        Landed {
            at: self.clock.now(),
            report: self.report_id(report.uuid),
            alerts,
        }
    }

    /// Send a run that the server refuses, and get the status and the code of its answer.
    async fn refused(&self, credential: &Credential, run: &Run) -> (StatusCode, String) {
        let (status, body) = self.send(credential, run).await;
        assert!(!status.is_success(), "{body}");
        let body: serde_json::Value = serde_json::from_str(&body).expect("Invalid error");
        let code = body["error_code"].as_str().expect("No code");
        (status, code.to_owned())
    }

    /// The newest refusal, as its column holds it.
    fn refusal(&self) -> Option<serde_json::Value> {
        let stored: Option<String> = schema::project_setup::table
            .select(schema::project_setup::refusal)
            .first(&mut self.server.db_conn())
            .expect("No setup");
        stored.map(|stored| serde_json::from_str(&stored).expect("Invalid refusal"))
    }

    /// The setup has kept a refused run with this code now, and nothing else has changed.
    fn assert_kept(&self, before: &QueryProjectSetup, code: &str, case: &str) {
        let now = self.clock.now();
        let refusal = serde_json::json!({
            "request": "run",
            "code": code,
            "at": now,
            "repository": null,
        });
        assert_eq!(self.refusal().as_ref(), Some(&refusal), "{case}");
        let refusal = serde_json::from_value(refusal).expect("Invalid refusal");
        let kept = QueryProjectSetup {
            progress: SetupProgress {
                refusal: Some(StoredJson(refusal)),
                ..before.progress.clone()
            },
            modified: now,
            ..before.clone()
        };
        assert_eq!(self.stored(), Some(kept), "{case}");
    }

    fn report_id(&self, report: ReportUuid) -> ReportId {
        schema::report::table
            .filter(schema::report::uuid.eq(report))
            .select(schema::report::id)
            .first(&mut self.server.db_conn())
            .expect("No report")
    }

    /// Send a run whose second iteration cannot be written, and get the report that it leaves.
    async fn run_half(&self, credential: &Credential, run: &Run) -> Landed {
        self.clock.advance(1);
        let conn = &mut self.server.db_conn();
        conn.batch_execute(FAIL_SECOND)
            .expect("Failed to break the write");
        let (status, body) = self.send(credential, run).await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
        conn.batch_execute("DROP TRIGGER fail_second")
            .expect("Failed to mend the write");
        Landed {
            at: self.clock.now(),
            report: schema::report::table
                .order(schema::report::id.desc())
                .select(schema::report::id)
                .first(conn)
                .expect("No report"),
            alerts: 0,
        }
    }
}

const FAIL_SECOND: &str = "CREATE TRIGGER fail_second BEFORE INSERT ON report_benchmark \
    WHEN NEW.iteration = 1 BEGIN SELECT RAISE(ABORT, 'injected'); END";

#[derive(Debug, Clone)]
struct Credential(String);

/// A report that the API took.
#[derive(Debug, Clone, Copy)]
struct Landed {
    at: DateTime,
    report: ReportId,
    alerts: usize,
}

impl Landed {
    fn reached(self) -> (Option<DateTime>, Option<ReportId>) {
        (Some(self.at), Some(self.report))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Reached {
    baseline: (Option<DateTime>, Option<ReportId>),
    checked: (Option<DateTime>, Option<ReportId>),
}

const NOTHING: (Option<DateTime>, Option<ReportId>) = (None, None);

/// A run as the CLI sends it.
#[derive(Debug, Clone)]
struct Run {
    branch: &'static str,
    start_point: Option<&'static str>,
    /// Whether the branch starts from there again, and forgets its earlier results.
    resets: bool,
    pull_request: Option<u64>,
    repository: Option<&'static str>,
    model: Option<serde_json::Value>,
    bmf_version: u8,
    results: Vec<serde_json::Value>,
    measures: Vec<&'static str>,
}

impl Run {
    /// A run of `main` with no threshold.
    fn base() -> Self {
        Self {
            branch: "main",
            start_point: None,
            resets: true,
            pull_request: None,
            repository: None,
            model: None,
            bmf_version: 1,
            results: vec![latency(100.0)],
            measures: Vec::new(),
        }
    }

    /// A run of a pull request, whose results are compared with those of `main`.
    fn pull_request() -> Self {
        Self {
            branch: "feature",
            start_point: Some("main"),
            pull_request: Some(7),
            model: Some(percentage()),
            ..Self::base()
        }
    }

    /// A run of a branch that does not exist, by its UUID.
    fn no_branch() -> Self {
        Self {
            branch: "4a7e9f1c-0d5b-4c5e-9a55-3f0b8f6f0c11",
            ..Self::base()
        }
    }

    /// A run at BMF version 0 whose thresholds are in the form of version 1.
    fn bad_thresholds() -> Self {
        Self {
            bmf_version: 0,
            ..Self::pull_request()
        }
    }

    fn of(self, repository: Option<&'static str>) -> Self {
        Self { repository, ..self }
    }

    fn body(&self, project: &TestProject) -> serde_json::Value {
        let Self {
            branch,
            start_point,
            resets,
            pull_request,
            repository,
            model,
            bmf_version,
            results,
            measures,
        } = self;
        let results: Vec<_> = results.iter().map(ToString::to_string).collect();
        let context: HashMap<_, _> = [
            (
                "bencher.dev/v0/ci/repository",
                repository.map(ToOwned::to_owned),
            ),
            (
                "bencher.dev/v0/ci/pull_request",
                pull_request.map(|number| number.to_string()),
            ),
        ]
        .into_iter()
        .filter_map(|(key, value)| value.map(|value| (key, value)))
        .collect();
        serde_json::json!({
            "project": project.slug,
            "branch": branch,
            "start_point": start_point.map(|branch| {
                serde_json::json!({ "branch": branch, "reset": resets })
            }),
            "testbed": "localhost",
            "thresholds": model.as_ref().map(|model| serde_json::json!({
                "models": [{ "measure": "latency", "metric": "value", "model": model }]
            })),
            "start_time": "2024-01-01T00:00:00Z",
            "end_time": "2024-01-01T00:01:00Z",
            "results": results,
            "bmf_version": bmf_version,
            "settings": { "measures": measures },
            "context": context,
        })
    }
}

fn latency(value: f64) -> serde_json::Value {
    metric("value", value)
}

fn metric(name: &str, value: f64) -> serde_json::Value {
    serde_json::json!({ "bench": [{ "measures": { "latency": { name: value } } }] })
}

fn percentage() -> serde_json::Value {
    serde_json::json!({ "test": "percentage", "upper_boundary": 0.05 })
}

fn fixed() -> serde_json::Value {
    serde_json::json!({ "test": "static", "upper_boundary": 1000.0 })
}

fn at(timestamp: i64) -> DateTime {
    DateTime::try_from(timestamp).expect("Invalid timestamp")
}

/// Send a base run and then a pull request that is compared with it, and say what each reached.
async fn both(
    setup: &Setup,
    credential: &Credential,
    repository: Option<&'static str>,
) -> [bool; 2] {
    let before = setup.reached();
    let base = setup.run(credential, &Run::base().of(repository)).await;
    let pull_request = setup
        .run(credential, &Run::pull_request().of(repository))
        .await;
    let after = setup.reached();
    if after == before {
        return [false, false];
    }
    [
        after.baseline == base.reached(),
        after.checked == pull_request.reached(),
    ]
}

/// Whose runs a setup takes for its own, by what they say of their repository.
#[derive(Debug, Clone, Copy)]
enum Sender {
    Job(Repository),
    Leader(Option<&'static str>),
    Member(Option<&'static str>),
    SetupKey(Option<&'static str>),
    OtherKey(Option<&'static str>),
}

/// What a person approved, and what holds the project.
#[derive(Debug, Clone, Copy)]
enum Approved {
    /// Nothing holds the project yet.
    Widgets,
    /// The same, and nobody knows the ID.
    Unknown,
    /// The app has given the link the new name of [`WIDGETS`] since.
    Renamed,
    /// [`OLD`] holds the project by its link.
    Waits,
    /// It holds the project by its CI access.
    WaitsForAccess,
    /// The same, and nobody knows the ID of [`WIDGETS`].
    WaitsUnknown,
    /// A repository on GitLab, beside a link to its mirror on GitHub.
    GitLab,
    NoRepository,
}

impl Approved {
    fn write(self, setup: &Setup, key: ProjectKeyId) {
        let approval = match self {
            Self::Widgets => setup.approve(),
            Self::Unknown => setup.approval(Some(WIDGETS_URL)),
            Self::Renamed => {
                setup.link(WIDGETS);
                setup.approve();
                setup.rename_link(RENAMED);
                setup.stored().expect("No setup")
            },
            Self::Waits => {
                setup.link(OLD);
                setup.approve_waiting()
            },
            Self::WaitsForAccess => {
                setup.job_of(OLD);
                setup.approve_waiting()
            },
            Self::WaitsUnknown => {
                setup.link(OLD);
                let mut approval = setup.approve_waiting();
                if let Some(StoredJson(wanted)) = &mut approval.wanted {
                    wanted.repository_id = None;
                    wanted.owner_id = None;
                }
                approval
            },
            Self::GitLab => {
                setup.link(WIDGETS);
                setup.approval(Some(GITLAB_REMOTE))
            },
            Self::NoRepository => setup.approval(None),
        };
        setup.write(&QueryProjectSetup {
            progress: SetupProgress {
                project_key_id: Some(key),
                ..approval.progress.clone()
            },
            ..approval
        });
    }
}

// Kills a run of another repository that reaches the baseline or Checked, a new repository with the old
// name among them, a run of the setup's own that does not under any name that it had, and a run that
// names no repository and counts for the one that waits although the holder's CI can have sent it.
#[tokio::test]
async fn only_a_run_of_the_setups_own_repository_reaches_a_step() {
    use Approved::{
        GitLab, NoRepository, Renamed, Unknown, Waits, WaitsForAccess, WaitsUnknown, Widgets,
    };
    use Sender::{Job, Leader, Member, OtherKey, SetupKey};

    let renamed_url = "https://github.com/acme/renamed";
    for (approved, sender, is_own) in [
        // An access counts by its ID, whatever its name is
        (Renamed, Job(WIDGETS), true),
        (Renamed, Job(RENAMED), true),
        (Renamed, Job(RECREATED), false),
        (Widgets, Job(RENAMED), true),
        (Widgets, Job(RECREATED), false),
        (Unknown, Job(WIDGETS), true),
        (Unknown, Job(RENAMED), false),
        (Waits, Job(RENAMED), true),
        (Waits, Job(OLD), false),
        (Waits, Job(RECREATED), false),
        (WaitsUnknown, Job(OLD), false),
        (GitLab, Job(WIDGETS), false),
        // Any other run counts by the name that its CI says
        (
            Widgets,
            Member(Some("https://github.com/ACME/Widgets")),
            true,
        ),
        (Widgets, OtherKey(Some(WIDGETS_URL)), true),
        (Widgets, Leader(Some(OLD_URL)), false),
        (Widgets, SetupKey(Some(OLD_URL)), false),
        (Widgets, SetupKey(Some("https://github.com/")), false),
        (
            Widgets,
            SetupKey(Some("https://gitlab.com/acme/widgets")),
            false,
        ),
        (Renamed, OtherKey(Some(WIDGETS_URL)), true),
        (Renamed, OtherKey(Some(renamed_url)), true),
        (Widgets, OtherKey(Some(renamed_url)), false),
        (Waits, OtherKey(Some(WIDGETS_URL)), true),
        (Waits, Leader(Some(OLD_URL)), false),
        (Waits, SetupKey(Some(OLD_URL)), false),
        (WaitsForAccess, SetupKey(Some(OLD_URL)), false),
        // On another host the path alone counts
        (GitLab, Member(Some(GITLAB_WEB)), true),
        (
            GitLab,
            Member(Some("https://gitlab.acme.dev:8443/acme/other")),
            false,
        ),
        // A run that says nothing counts while the setup's own repository holds the project
        (Widgets, Member(None), true),
        (Widgets, OtherKey(None), true),
        (Waits, Leader(None), true),
        (Waits, SetupKey(None), true),
        (Waits, Member(None), false),
        (Waits, OtherKey(None), false),
        // A checkout with no remote has no repository to compare with
        (NoRepository, Job(OLD), true),
        (NoRepository, Member(Some(OLD_URL)), true),
        (NoRepository, OtherKey(None), true),
    ] {
        let setup = setup().await;
        let (setup_key, key_id) = setup.key("setup").await;
        let (other_key, _) = setup.key("other").await;
        approved.write(&setup, key_id);
        let (credential, repository) = match sender {
            Job(repository) => (setup.job_of(repository), None),
            Leader(repository) => (setup.leader(), repository),
            Member(repository) => (setup.member(), repository),
            SetupKey(repository) => (setup_key, repository),
            OtherKey(repository) => (other_key, repository),
        };
        let reached = both(&setup, &credential, repository).await;
        assert_eq!(reached, [is_own; 2], "{approved:?} {sender:?}");
    }
}

// A setup that nobody's key made has none. Kills a run by no key that then counts for its key.
#[tokio::test]
async fn a_setup_with_no_key_takes_no_run_for_its_own() {
    let setup = setup().await;
    setup.link(OLD);
    setup.approve_waiting();
    assert_eq!(both(&setup, &setup.member(), None).await, [false; 2]);
}

// Kills the baseline or Checked of the repository that holds the project, before or after the one that
// waited gets the project, and a repository that reaches neither once it has it.
#[tokio::test]
async fn the_runs_of_the_holder_reach_nothing() {
    let setup = setup().await;
    let old = setup.job_of(OLD);
    setup.approve_waiting();
    assert_eq!(both(&setup, &old, None).await, [false; 2]);

    let Repository(id, name) = WIDGETS;
    let response = setup
        .server
        .client
        .put(
            setup
                .server
                .api_url(&format!("/v0/projects/{}/ci", setup.project.slug)),
        )
        .headers(setup.server.fresh_session(&setup.leader))
        .json(&serde_json::json!({
            "repository": name,
            "repository_id": id,
            "owner_id": OWNER,
            "replace": true,
        }))
        .send()
        .await
        .expect("Request failed");
    assert_eq!(response.status(), StatusCode::OK, "Change repository");
    let after = setup.stored().expect("No setup");
    assert_eq!(after.wanted, None);
    assert_eq!(after.progress.started, at(NOW), "the setup goes on");

    assert_eq!(
        both(&setup, &setup.member(), Some(OLD_URL)).await,
        [false; 2]
    );
    let widgets = setup.job_of(WIDGETS);
    assert_eq!(both(&setup, &widgets, None).await, [true; 2]);
}

/// Whether the run is what checks a setup, after a base run or none, and how many alerts it has.
async fn checks(has_base_run: bool, run: &Run) -> (bool, usize) {
    let setup = setup().await;
    setup.approve();
    if has_base_run {
        setup.run(&setup.member(), &Run::base()).await;
    }
    let landed = setup.run(&setup.member(), run).await;
    let checked = setup.reached().checked;
    let is_by_run = checked == landed.reached();
    assert!(checked == NOTHING || is_by_run, "{checked:?} {landed:?}");
    (checked != NOTHING, landed.alerts)
}

// Kills a pull request that is compared and is not checked, with an alert too.
#[tokio::test]
async fn a_pull_request_is_checked_once_it_is_compared() {
    let run = Run::pull_request();
    assert_eq!(checks(true, &run).await, (true, 0));
    let slow = Run {
        results: vec![latency(200.0)],
        ..run.clone()
    };
    assert_eq!(checks(true, &slow).await, (true, 1));
    let two = Run {
        results: vec![latency(100.0), latency(101.0)],
        ..run.clone()
    };
    assert_eq!(checks(true, &two).await, (true, 0));
    let lower = serde_json::json!({ "test": "static", "lower_boundary": 1.0 });
    for model in [fixed(), lower] {
        let model = Some(model);
        let run = Run {
            model,
            ..run.clone()
        };
        assert_eq!(checks(true, &run).await, (true, 0));
    }
}

// Kills a pull request that is checked with no comparison: with no number, with no threshold, with one
// that has no history, or with its own earlier iteration alone. Kills a base run with a number that is.
#[tokio::test]
async fn a_pull_request_that_is_not_compared_is_not_checked() {
    let run = Run::pull_request();
    let two = Run {
        results: vec![latency(100.0), latency(101.0)],
        ..run.clone()
    };
    // Even a limit that needs no history waits for some
    let fixed_limit = Run {
        model: Some(fixed()),
        ..run.clone()
    };
    for (case, run) in [("no history", &run), ("2", &two), ("fixed", &fixed_limit)] {
        assert_eq!(checks(false, run).await, (false, 0), "{case}");
    }
    let no_number = Run {
        pull_request: None,
        ..run.clone()
    };
    let no_threshold = Run {
        model: None,
        ..run.clone()
    };
    let no_check = Run {
        results: vec![metric("p99", 1.0)],
        ..run
    };
    let base = Run {
        pull_request: Some(7),
        model: Some(fixed()),
        ..Run::base()
    };
    for (case, run) in [
        ("no number", no_number),
        ("no threshold", no_threshold),
        ("no result that the threshold checks", no_check),
        ("the base branch", base),
    ] {
        assert_eq!(checks(true, &run).await, (false, 0), "{case}");
    }
}

// Without a baseline, a second push of a pull request is compared with the first one if its branch was
// not reset. Kills Checked that waits for the baseline although the person sees a comparison.
#[tokio::test]
async fn a_pull_request_that_is_compared_with_its_earlier_push_is_checked() {
    for resets in [true, false] {
        let setup = setup().await;
        setup.approve();
        let run = Run {
            resets,
            ..Run::pull_request()
        };
        setup.run(&setup.member(), &run).await;
        assert_eq!(setup.reached().checked, NOTHING, "{resets}");
        let second = setup.run(&setup.member(), &run).await;
        let expected = Reached {
            baseline: NOTHING,
            checked: if resets { NOTHING } else { second.reached() },
        };
        assert_eq!(setup.reached(), expected, "{resets}");
    }
}

/// What makes a write to the setup fail: a trigger, or a value that does not read.
const BREAKS: [&str; 2] = [
    "CREATE TRIGGER fail_setup BEFORE UPDATE ON project_setup BEGIN SELECT RAISE(ABORT, 'injected'); END",
    r#"UPDATE project_setup SET refusal = '{"request":"unknown","code":"rate_limited","at":0}'"#,
];

// Kills a run that is refused, or whose report loses its results, because its setup cannot be written.
#[tokio::test]
async fn a_setup_that_fails_costs_no_report() {
    for (i, broken) in BREAKS.into_iter().enumerate() {
        let setup = setup().await;
        setup.approve();
        let conn = &mut setup.server.db_conn();
        conn.batch_execute(broken)
            .expect("Failed to break the setup");
        for run in [Run::base(), Run::pull_request()] {
            let landed = setup.run(&setup.member(), &run).await;
            let metrics: i64 = schema::metric::table
                .inner_join(schema::report_benchmark::table)
                .filter(schema::report_benchmark::report_id.eq(landed.report))
                .count()
                .get_result(conn)
                .expect("Failed to count the metrics");
            assert_eq!(metrics, 1, "{i} {}", run.branch);
            let parsed: Option<ParseOutcome> = schema::report::table
                .filter(schema::report::id.eq(landed.report))
                .select(schema::report::parse_outcome)
                .first(conn)
                .expect("No report");
            assert_eq!(parsed, Some(ParseOutcome::Parsed), "{i} {}", run.branch);
        }
        let reached: (Option<DateTime>, Option<DateTime>) = schema::project_setup::table
            .select((
                schema::project_setup::baseline,
                schema::project_setup::checked,
            ))
            .first(conn)
            .expect("No setup");
        assert_eq!(reached, (None, None), "{i}");
    }
}

// Kills Checked by a report that a later iteration's failure leaves in part, although what it wrote was
// compared.
#[tokio::test]
async fn a_pull_request_in_part_is_not_checked() {
    let setup = setup().await;
    setup.approve();
    setup.run(&setup.member(), &Run::base()).await;
    let run = Run {
        results: vec![latency(100.0), latency(101.0)],
        ..Run::pull_request()
    };
    setup.run_half(&setup.member(), &run).await;
    assert_eq!(setup.reached().checked, NOTHING);
    let landed = setup.run(&setup.member(), &run).await;
    assert_eq!(setup.reached().checked, landed.reached());
}

// Kills a second pull request that moves Checked, a base run that moves the baseline, a report that
// takes a step with it when it is deleted, and a setup that Checked leaves refused. Checked is what
// ends a setup, so a baseline that comes later is none.
#[tokio::test]
async fn a_step_is_reached_once_and_stays() {
    let setup = setup().await;
    let approval = setup.approve();
    let member = setup.member();
    let base = setup.run(&member, &Run::base()).await;
    let modified = |setup: &Setup| setup.stored().expect("No setup").modified;
    assert_eq!(modified(&setup), base.at);
    setup.run(&member, &Run::base()).await;
    assert_eq!(setup.reached().baseline, base.reached());

    let refusal = serde_json::from_value(serde_json::json!({
        "request": "exchange",
        "code": "ci_access_not_found",
        "at": setup.clock.now(),
    }));
    let before = setup.stored().expect("No setup");
    setup.write(&QueryProjectSetup {
        progress: SetupProgress {
            refusal: Some(StoredJson(refusal.expect("Invalid refusal"))),
            closed: Some(at(NOW)),
            closed_by: Some(approval.user_id),
            ..before.progress
        },
        ..before
    });
    let checked = setup.run(&member, &Run::pull_request()).await;
    let expected = QueryProjectSetup {
        progress: SetupProgress {
            baseline: Some(base.at),
            baseline_report_id: Some(base.report),
            checked: Some(checked.at),
            checked_report_id: Some(checked.report),
            closed: Some(at(NOW)),
            closed_by: Some(approval.user_id),
            ..approval.progress
        },
        modified: checked.at,
        ..approval
    };
    assert_eq!(setup.stored().as_ref(), Some(&expected));
    setup.run(&member, &Run::pull_request()).await;
    assert_eq!(setup.stored(), Some(expected));

    diesel::delete(schema::report::table.filter(schema::report::id.eq(checked.report)))
        .execute(&mut setup.server.db_conn())
        .expect("Failed to delete the report");
    setup.run(&member, &Run::pull_request()).await;
    assert_eq!(
        setup.reached(),
        Reached {
            baseline: base.reached(),
            checked: (Some(checked.at), None),
        }
    );
}

// Kills a report from before the setup started that reaches a step, and one of the same second that does
// not.
#[tokio::test]
async fn a_report_from_before_the_setup_reaches_nothing() {
    for (early, is_reached) in [(1, false), (0, true)] {
        let setup = setup().await;
        let approval = setup.approve();
        // Each run comes a second after the last
        let started = |seconds: i64| QueryProjectSetup {
            progress: SetupProgress::start(at(NOW + seconds + early)),
            ..approval.clone()
        };
        setup.write(&started(1));
        let base = setup.run(&setup.member(), &Run::base()).await;
        let baseline = if is_reached { base.reached() } else { NOTHING };
        assert_eq!(setup.reached().baseline, baseline, "{early}");
        setup.write(&started(2));
        let landed = setup.run(&setup.member(), &Run::pull_request()).await;
        let checked = if is_reached {
            landed.reached()
        } else {
            NOTHING
        };
        assert_eq!(setup.reached().checked, checked, "{early}");
    }
}

// Kills a baseline with no result, one that a failed later iteration takes from a report which keeps the
// first, a base run that counts as the pull request because it has a number, and one of another branch.
#[tokio::test]
async fn a_base_run_with_a_result_is_the_baseline() {
    let base = Run::base();
    for (case, run, is_baseline) in [
        ("a result", base.clone(), true),
        (
            "a result and then none",
            Run {
                results: vec![latency(100.0), serde_json::json!({})],
                ..base.clone()
            },
            true,
        ),
        (
            "a metric with another name",
            Run {
                results: vec![metric("p99", 1.0)],
                ..base.clone()
            },
            true,
        ),
        (
            "a number",
            Run {
                pull_request: Some(7),
                ..base.clone()
            },
            true,
        ),
        (
            "another branch",
            Run {
                branch: "other",
                ..base.clone()
            },
            false,
        ),
        (
            "no iteration",
            Run {
                results: Vec::new(),
                ..base.clone()
            },
            false,
        ),
        (
            "an empty output",
            Run {
                results: vec![serde_json::json!({})],
                ..base.clone()
            },
            false,
        ),
        (
            "an empty benchmark at version 0",
            Run {
                bmf_version: 0,
                results: vec![serde_json::json!({ "bench": {} })],
                ..base.clone()
            },
            false,
        ),
        (
            "a filter that keeps nothing",
            Run {
                measures: vec!["throughput"],
                ..base
            },
            false,
        ),
    ] {
        let setup = setup().await;
        setup.approve();
        let landed = setup.run(&setup.member(), &run).await;
        let baseline = if is_baseline {
            landed.reached()
        } else {
            NOTHING
        };
        let expected = Reached {
            baseline,
            checked: NOTHING,
        };
        assert_eq!(setup.reached(), expected, "{case}");
    }

    let setup = setup().await;
    setup.approve();
    let run = Run {
        results: vec![latency(100.0), latency(101.0)],
        ..Run::base()
    };
    let landed = setup.run_half(&setup.member(), &run).await;
    assert_eq!(setup.reached().baseline, landed.reached());
}

// A run with an idempotency key is sent again after a server error, and the server then clears the part
// that it has. Kills a baseline that is only a part, and one that a repeat moves or never reaches.
#[tokio::test]
async fn a_run_that_is_sent_again_is_the_baseline_once_it_is_whole() {
    let setup = setup().await;
    setup.approve();
    let run = Run {
        results: vec![latency(100.0), latency(101.0)],
        ..Run::base()
    };
    let mut body = run.body(&setup.project);
    body["idempotency_key"] = "7f1f1c3a-4d7e-4b0a-9a53-0f2f6f0f1b33".into();
    let send = async || {
        setup.clock.advance(1);
        let request = setup.server.client.post(setup.server.api_url("/v0/run"));
        let request = request.bearer_auth(&setup.leader.token).json(&body);
        request.send().await.expect("Request failed").status()
    };
    let conn = &mut setup.server.db_conn();
    conn.batch_execute(FAIL_SECOND)
        .expect("Failed to break the write");
    assert_eq!(send().await, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(setup.reached().baseline, NOTHING);

    conn.batch_execute("DROP TRIGGER fail_second")
        .expect("Failed to mend the write");
    assert_eq!(send().await, StatusCode::CREATED);
    let reached = setup.reached().baseline;
    assert_eq!(reached.0, Some(setup.clock.now()));
    assert!(reached.1.is_some());
    assert_eq!(send().await, StatusCode::CREATED);
    assert_eq!(setup.reached().baseline, reached);
}

// With no known default branch, the start point tells the 2 runs apart, since both can have a number.
// Kills a base run that a number makes the pull request, and a run with a start point and no number that
// is either. Kills the branch of the holder for the one that waits.
#[tokio::test]
async fn the_base_branch_is_the_one_that_the_approval_named() {
    let setup = setup().await;
    let approval = QueryProjectSetup {
        default_branch: None,
        ..setup.approve()
    };
    setup.write(&approval);
    let member = setup.member();
    let first = Run {
        pull_request: Some(7),
        ..Run::base()
    };
    let base = setup.run(&member, &first).await;
    let compared = Run {
        pull_request: None,
        ..Run::pull_request()
    };
    setup.run(&member, &compared).await;
    assert_eq!(setup.reached().checked, NOTHING);
    // It is no base either, for a setup that has none
    setup.write(&approval);
    setup.run(&member, &compared).await;
    assert_eq!(setup.stored().as_ref(), Some(&approval));
    setup.write(&QueryProjectSetup {
        progress: SetupProgress {
            baseline: Some(base.at),
            baseline_report_id: Some(base.report),
            ..approval.progress.clone()
        },
        ..approval.clone()
    });
    let pull_request = setup.run(&member, &Run::pull_request()).await;
    assert_eq!(
        setup.reached(),
        Reached {
            baseline: base.reached(),
            checked: pull_request.reached(),
        }
    );

    let waits = self::setup().await;
    waits.link(OLD);
    let mut approval = waits.approve_waiting();
    if let Some(StoredJson(wanted)) = &mut approval.wanted {
        wanted.default_branch = Some("trunk".parse().expect("Invalid branch"));
    }
    waits.write(&approval);
    let leader = waits.leader();
    waits.run(&leader, &Run::base()).await;
    assert_eq!(waits.reached().baseline, NOTHING);
    let trunk = Run {
        branch: "trunk",
        ..Run::base()
    };
    let base = waits.run(&leader, &trunk).await;
    assert_eq!(waits.reached().baseline, base.reached());
}

// Kills a run that sets a project up which nobody approved.
#[tokio::test]
async fn a_run_makes_no_setup() {
    let setup = setup().await;
    setup.run(&setup.member(), &Run::base()).await;
    setup.run(&setup.member(), &Run::pull_request()).await;
    assert_eq!(setup.stored(), None);
}

const NO_BRANCH: (StatusCode, &str) = (StatusCode::NOT_FOUND, "branch_not_found");

// Kills a refused run of the setup's own sender that leaves nothing, or its message, and one of anybody
// else, of a browser, or of another repository that leaves its code. Kills an answer that shows that
// the project has a setup.
#[tokio::test]
async fn a_refused_run_of_the_setup_is_kept() {
    let setup = setup().await;
    let answer = |(status, body): (StatusCode, String)| {
        let mut body: serde_json::Value = serde_json::from_str(&body).expect("Invalid error");
        body["request_id"].take();
        (status, body)
    };
    let before = answer(setup.send(&setup.leader(), &Run::no_branch()).await);
    assert_eq!(before.0, NO_BRANCH.0);
    assert_eq!(before.1["error_code"], NO_BRANCH.1);

    let (setup_key, key_id) = setup.key("setup").await;
    let (other_key, _) = setup.key("other").await;
    let mut approval = setup.approve();
    approval.progress.project_key_id = Some(key_id);
    let api_token = seed_token(&setup.server, &setup.leader, "token").token;
    let api_token = Credential(api_token.as_ref().to_owned());
    let job = setup.job_of(RENAMED);
    for (case, credential, repository, is_kept) in [
        ("a user key", setup.leader(), None, true),
        ("a sign-in of the CLI", setup.cli_sign_in(), None, true),
        ("the setup's key", setup_key.clone(), None, true),
        ("a job", job, None, true),
        (
            "its own repository",
            setup_key.clone(),
            Some(WIDGETS_URL),
            true,
        ),
        ("another repository", setup_key, Some(OLD_URL), false),
        ("another one's person", setup.leader(), Some(OLD_URL), false),
        ("another key", other_key, Some(WIDGETS_URL), false),
        ("another member", setup.member(), Some(WIDGETS_URL), false),
        ("a user API token", api_token, None, false),
    ] {
        setup.clock.advance(1);
        setup.write(&approval);
        let run = Run::no_branch().of(repository);
        assert_eq!(
            answer(setup.send(&credential, &run).await),
            before,
            "{case}"
        );
        if is_kept {
            setup.assert_kept(&approval, NO_BRANCH.1, case);
        } else {
            assert_eq!(setup.stored().as_ref(), Some(&approval), "{case}");
        }
    }

    // A checkout with no remote has no other repository
    setup.write(&setup.approval(None));
    let run = Run::no_branch().of(Some(OLD_URL));
    setup.refused(&setup.leader(), &run).await;
    assert!(setup.refusal().is_some());

    // A run with no credential, one from a browser, and 2 that the project does not take
    let server = &setup.server;
    let outsider = server.signup("Outsider", "outsider@example.com").await;
    let org = server.create_org(&outsider, "Other Org").await;
    let project = server.create_project(&outsider, &org, "Other").await;
    let foreign = server.create_project_key(&outsider, &project, "foreign");
    setup.write(&approval);
    let run = Run::no_branch().body(&setup.project);
    for headers in [
        http::HeaderMap::new(),
        server.fresh_session(&setup.leader),
        bearer(&outsider.token),
        bearer(foreign.await.key.as_ref()),
    ] {
        let response = setup
            .server
            .client
            .post(setup.server.api_url("/v0/run"))
            .headers(headers)
            .json(&run)
            .send()
            .await
            .expect("Request failed");
        assert!(response.status().is_client_error());
        assert_eq!(setup.stored().as_ref(), Some(&approval));
    }
}

// Kills a refused run of the repository that holds the project that is kept for the one that waits, and
// one of the person who approved that is not.
#[tokio::test]
async fn a_refused_run_of_the_holder_is_not_kept() {
    let setup = setup().await;
    let old = setup.job_of(OLD);
    let before = setup.approve_waiting();
    for (credential, repository) in [
        (&old, None),
        (&setup.leader(), Some(OLD_URL)),
        (&setup.member(), None),
    ] {
        let run = Run::no_branch().of(repository);
        assert_eq!(setup.refused(credential, &run).await.1, NO_BRANCH.1);
        assert_eq!(setup.stored().as_ref(), Some(&before));
    }
    setup.refused(&setup.leader(), &Run::no_branch()).await;
    setup.assert_kept(&before, NO_BRANCH.1, "the person who approved");
}

// Kills a server's own failure that is kept, one that hides an older code, and a setup that is over and
// still keeps one.
#[tokio::test]
async fn only_a_refusal_with_a_page_is_kept_while_the_setup_is_open() {
    let setup = setup().await;
    let approval = setup.approve();
    let conn = &mut setup.server.db_conn();
    conn.batch_execute(
        "CREATE TRIGGER fail BEFORE INSERT ON threshold \
         BEGIN SELECT RAISE(ABORT, 'injected'); END",
    )
    .expect("Failed to break the write");
    let (status, body) = setup.send(&setup.leader(), &Run::pull_request()).await;
    assert!(status.is_server_error(), "{status} {body}");
    assert_eq!(setup.stored().as_ref(), Some(&approval));

    let now = Some(setup.clock.now());
    for (checked, closed) in [(now, None), (None, now)] {
        let over = QueryProjectSetup {
            progress: SetupProgress {
                checked,
                closed,
                closed_by: closed.map(|_| approval.user_id),
                ..approval.progress.clone()
            },
            ..approval.clone()
        };
        setup.write(&over);
        setup.refused(&setup.leader(), &Run::no_branch()).await;
        assert_eq!(setup.stored(), Some(over));
    }
}

// Kills a refusal that writes at each request, whether its code is the same or 2 take turns, an old one
// that stays once its time is over, and a second one with the same code that never takes its place.
#[tokio::test]
async fn a_setup_keeps_the_newest_refusal_once_in_a_while() {
    let setup = setup().await;
    let approval = setup.approve();
    let leader = setup.leader();
    let (one, two) = (Run::no_branch(), Run::bad_thresholds());
    let code = |setup: &Setup| {
        let refusal = setup.refusal().expect("No refusal");
        let code = refusal["code"].as_str().expect("No code").to_owned();
        (code, refusal["at"].clone())
    };
    setup.refused(&leader, &one).await;
    let first = code(&setup);
    let (_, second) = setup.refused(&leader, &two).await;
    assert_ne!(second, first.0);
    setup.clock.advance(9);
    setup.refused(&leader, &two).await;
    assert_eq!(code(&setup), first);
    setup.clock.advance(1);
    setup.refused(&leader, &two).await;
    setup.assert_kept(&approval, &second, "another code after 10 seconds");
    let kept = code(&setup);
    setup.clock.advance(59);
    setup.refused(&leader, &two).await;
    assert_eq!(code(&setup), kept);
    setup.clock.advance(1);
    setup.refused(&leader, &two).await;
    setup.assert_kept(&approval, &second, "the same code after a minute");

    setup.write(&approval);
    let mut times = std::collections::HashSet::new();
    for second in 0..60 {
        let run = if second % 2 == 0 { &one } else { &two };
        setup.refused(&leader, run).await;
        times.insert(code(&setup).1.to_string());
        setup.clock.advance(1);
    }
    assert_eq!(times.len(), 6, "{times:?}");
}

// Kills a refused run that waits for the writer, or for another process with the database, and one whose
// answer the failed note changes.
#[tokio::test]
async fn a_busy_writer_holds_up_no_refusal() {
    let setup = setup().await;
    let approval = setup.approve();
    let hold = setup.server.hold_the_writer().await;
    let refused = setup.refused(&setup.leader(), &Run::no_branch()).await;
    assert_eq!((refused.0, refused.1.as_str()), NO_BRANCH);
    drop(hold);
    assert_eq!(setup.stored().as_ref(), Some(&approval));
    let lock = setup.server.hold_the_write_lock();
    let started = Instant::now();
    let refused = setup.refused(&setup.leader(), &Run::no_branch()).await;
    assert_eq!((refused.0, refused.1.as_str()), NO_BRANCH);
    // A write waits 5 seconds for another process with the database
    assert!(started.elapsed() < Duration::from_secs(3));
    drop(lock);
    assert_eq!(setup.stored().as_ref(), Some(&approval));

    setup
        .server
        .db_conn()
        .batch_execute(
            "CREATE TRIGGER fail BEFORE UPDATE ON project_setup \
             BEGIN SELECT RAISE(ABORT, 'injected'); END",
        )
        .expect("Failed to break the note");
    let refused = setup.refused(&setup.leader(), &Run::no_branch()).await;
    assert_eq!((refused.0, refused.1.as_str()), NO_BRANCH);
    assert_eq!(setup.stored(), Some(approval));
}

// The report of such a run says itself what failed. Kills a refusal that is kept beside it, and an
// answer that is not the one of today.
#[tokio::test]
async fn a_run_whose_report_is_there_is_no_refusal() {
    let setup = setup().await;
    let base = Run::base();
    let unreadable = Run {
        results: vec![serde_json::json!("no benchmark")],
        ..base.clone()
    };
    let other_version = Run {
        results: vec![serde_json::json!({ "bench": { "latency": { "value": 1.0 } } })],
        ..base.clone()
    };
    let deleted = Run {
        results: vec![latency(100.0), latency(101.0)],
        ..base
    };
    setup.approve();
    for (run, code) in [
        (unreadable, "adapter_failed"),
        (other_version, "bmf_version_mismatch"),
        (deleted, "resource_deleted"),
    ] {
        let conn = &mut setup.server.db_conn();
        if code == "resource_deleted" {
            conn.batch_execute(
                "CREATE TRIGGER deletes BEFORE INSERT ON report_benchmark WHEN NEW.iteration = 1 \
                 BEGIN DELETE FROM report WHERE id = NEW.report_id; END",
            )
            .expect("Failed to create the trigger");
        }
        let reports = |conn: &mut _| -> i64 {
            schema::report::table
                .count()
                .get_result(conn)
                .expect("Failed to count the reports")
        };
        let before = reports(conn);
        let (status, refused) = setup.refused(&setup.leader(), &run).await;
        assert!(status.is_client_error(), "{status}");
        assert_eq!(refused, code);
        // The write that failed is rolled back, with its delete
        assert_eq!(reports(conn), before + 1, "{code}");
        assert_eq!(setup.refusal(), None, "{code}");
        setup.clock.advance(60);
    }
}

// Kills a refused run that spends a limit twice, and one over a limit that is not kept.
#[tokio::test]
async fn a_refused_run_spends_each_limit_once() {
    for limits in ["user", "project"] {
        let rate_limiting: JsonRateLimiting =
            serde_json::from_value(serde_json::json!({ limits: { "runs": { "minute": 2 } } }))
                .expect("Invalid rate limits");
        let setup = setup_with(TestServerOptions {
            rate_limiting: Some(RateLimiting::from(rate_limiting)),
            ..TestServerOptions::default()
        })
        .await;
        let approval = setup.approve();
        for _ in 0..2 {
            let refused = setup.refused(&setup.leader(), &Run::no_branch()).await;
            assert_eq!((refused.0, refused.1.as_str()), NO_BRANCH, "{limits}");
        }
        setup.clock.advance(10);
        let (status, code) = setup.refused(&setup.leader(), &Run::no_branch()).await;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{limits}");
        if limits == "project" {
            setup.assert_kept(&approval, &code, limits);
        }
    }
}

// 2 runs are refused at once, and each has read that a refusal is due before the other one writes. Kills
// the second one that takes the place of the first within 10 seconds.
#[tokio::test]
async fn a_refusal_that_came_at_the_same_time_stays() {
    let setup = setup().await;
    let approval = setup.approve();
    let refusal = SetupRefusal {
        request: SetupRequest::Push,
        code: "rate_limited".to_owned(),
        at: setup.clock.now(),
        repository: None,
    };
    let kept = QueryProjectSetup {
        progress: SetupProgress {
            refusal: Some(StoredJson(refusal)),
            ..approval.progress.clone()
        },
        ..approval
    };
    // The other one writes once a connection of the server's pool has read the setup
    let pool = &setup.server.context().database.public_pool;
    let mut connections = Vec::new();
    let written = Arc::new(AtomicUsize::new(0));
    for _ in 0..pool.max_size() {
        let mut conn = pool.get().expect("No connection");
        let (kept, written) = (kept.clone(), Arc::clone(&written));
        let mut other = setup.server.db_conn();
        let mut has_read = false;
        conn.set_instrumentation(move |event: InstrumentationEvent<'_>| {
            let InstrumentationEvent::StartQuery { query, .. } = event else {
                return;
            };
            if has_read && written.fetch_add(1, Ordering::SeqCst) == 0 {
                kept.replace(&mut other).expect("Failed to write the setup");
            }
            has_read = query.to_string().contains("FROM `project_setup`");
        });
        connections.push(conn);
    }
    drop(connections);

    setup.refused(&setup.leader(), &Run::no_branch()).await;

    assert!(written.load(Ordering::SeqCst) > 0, "both have read");
    assert_eq!(setup.stored(), Some(kept));
}

// Kills a retry that is kept as a refused run although the report with its idempotency key is there:
// one that is refused again for what the report says already, and one over a limit.
#[tokio::test]
async fn a_retry_whose_report_is_there_is_no_refusal() {
    let rate_limiting: JsonRateLimiting =
        serde_json::from_value(serde_json::json!({ "project": { "runs": { "minute": 2 } } }))
            .expect("Invalid rate limits");
    let setup = Box::pin(setup_with(TestServerOptions {
        rate_limiting: Some(RateLimiting::from(rate_limiting)),
        ..TestServerOptions::default()
    }))
    .await;
    setup.approve();
    let unreadable = Run {
        results: vec![serde_json::json!("no benchmark")],
        ..Run::base()
    };
    let request = |key: &str| {
        let mut run = unreadable.body(&setup.project);
        run["idempotency_key"] = key.into();
        let request = setup.server.client.post(setup.server.api_url("/v0/run"));
        request.bearer_auth(&setup.leader.token).json(&run)
    };
    let key = "7f1f1c3a-4d7e-4b0a-9a53-0f2f6f0f1b11";
    for attempt in ["first", "second"] {
        let answer = request(key).send().await.expect("Request failed");
        assert_eq!(answer.status(), StatusCode::BAD_REQUEST, "{attempt}");
        assert_eq!(setup.refusal(), None, "{attempt}");
    }

    let retry = request(key).send().await.expect("Request failed");
    assert_eq!(retry.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(setup.refusal(), None);
    let other = request("7f1f1c3a-4d7e-4b0a-9a53-0f2f6f0f1b22").send().await;
    assert_eq!(
        other.expect("Request failed").status(),
        StatusCode::TOO_MANY_REQUESTS
    );
    assert!(setup.refusal().is_some());
}
