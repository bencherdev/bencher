#![cfg(feature = "plus")]
#![expect(
    clippy::expect_used,
    clippy::tests_outside_test_module,
    reason = "integration test file"
)]
//! Integration tests for the steps of a project's setup: which steps there are, the stored fact
//! that makes each state, who sees what of them, and how a person closes them.

use std::{
    collections::HashMap,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

use bencher_api_tests::{
    TestClock, TestOrg, TestProject, TestServer, TestServerOptions, TestUser, bearer,
    github::{self, GitHubByPath},
    helpers::{
        create_empty_variant, create_metric, get_project_id, github_client, github_client_on,
        grant_organization_role, grant_project_role, insert_metered_plan, seed_cli_grant,
        seed_token, set_visibility, setup_approval,
    },
    license::stripe_cloud,
    stripe_stub::{StripeStub, StubObjects},
};
use bencher_github_client::GitHubHost;
use bencher_json::{
    BenchmarkUuid, BranchUuid, CiToken, CiTokenHash, DateTime, HeadUuid, JobStatus, JobUuid,
    JsonProjectKeyCreated, JsonReport, MeasureUuid, MetricUuid, Priority, ProjectKeyUuid,
    ReportUuid, RepositoryUrl, SpecUuid, TestbedUuid, VersionUuid,
    project::{
        Visibility,
        alert::AlertStatus,
        ci::{CiAccessEnd, SetupCiAccess, SetupCiReason},
        console::ConsoleJobStatus,
        github::{LinkedRepositoryReason, LinkedRepositoryStatus},
        report::ParseOutcome,
        setup::{
            JsonProjectSteps, JsonSetupLimit, JsonSetupStep, JsonSetupSteps, SetupChange,
            SetupProvider, SetupStepName, SetupStepReason, SetupStepState,
        },
    },
    system::config::JsonRateLimiting,
};
use bencher_rbac::{organization::Role as OrganizationRole, project::Role};
use bencher_schema::{
    RateLimiting,
    macros::sql::last_insert_rowid,
    model::{
        project::{
            QueryProject,
            ci_access::{CiAccessId, CiGrant, InsertCiAccess, InsertCiToken, QueryCiAccess},
            github_link::GitHubLinking,
            key::ProjectKeyId,
            linked_repository::QueryLinkedRepository,
            project_setup::{
                QueryProjectSetup, SetupProgress, SetupRefusal, SetupRequest, SetupWanted,
            },
            report::ReportId,
            setup_steps::SetupStepsReader,
        },
        stored_json::StoredJson,
        user::UserId,
    },
    schema,
};
use diesel::{
    Connection as _, ExpressionMethods as _, OptionalExtension as _, QueryDsl as _,
    RunQueryDsl as _,
    connection::{InstrumentationEvent, SimpleConnection as _},
};
use http::{HeaderMap, StatusCode};
use reqwest::Method;
use serde_json::{Value, json};

use SetupStepName::{Approved, Baseline, Checked, CiAccess, Key, PullRequest, RepositoryLinked};
use SetupStepReason::{
    Administrator, AfterMerge, Created, Disconnected, FromFork, InPullRequest, Installed,
    NeedsPush, NoResults, NotCompared, NotCreated, NotLinked, Replaced,
};
use SetupStepState::{Active, Done, Failed, Person, Todo, Waiting};

/// When each setup is approved. Long past, so only the server's own clock can say what is fresh.
const NOW: i64 = 1_789_344_000;
const MINUTE: i64 = 60;
const DAY: i64 = 24 * 60 * MINUTE;
const CONSOLE_URL: &str = "https://bencher.example.com";
const OWNER: u64 = 1024;
const INSTALLATION: u64 = 2048;
const WIDGETS: Repository = Repository(1, "acme/widgets");
const RENAMED: Repository = Repository(1, "acme/renamed");
/// The repository that holds the project while [`WIDGETS`] waits.
const OLD: Repository = Repository(2, "acme/old");
const WIDGETS_URL: &str = "https://github.com/acme/widgets";
const OLD_URL: &str = "https://github.com/acme/old";
const GITLAB_URL: &str = "https://gitlab.acme.dev/acme/widgets";
const OTHER_URL: &str = "https://git.example.com/acme/widgets";
const ENTERPRISE: &str = "https://github.acme.dev";
const ENTERPRISE_URL: &str = "https://github.acme.dev/acme/widgets";

/// The ID and the name of a repository on GitHub.
#[derive(Debug, Clone, Copy)]
struct Repository(u64, &'static str);

/// A server with the GitHub App whose GitHub knows nothing, and a project of `leader`.
struct World {
    server: TestServer,
    clock: TestClock,
    github: GitHubByPath,
    /// A server admin, who may do anything.
    admin: TestUser,
    /// Who approves the setup, and leads the organization.
    leader: TestUser,
    /// Who can look at the project and send runs, and cannot manage it.
    viewer: TestUser,
    stranger: TestUser,
    org: TestOrg,
    project: TestProject,
}

/// What a server is told of its GitHub.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum App {
    There,
    Missing,
    /// On a GitHub Enterprise Server at [`ENTERPRISE`].
    Enterprise,
}

impl World {
    async fn new() -> Self {
        Self::with(App::There, TestServerOptions::default()).await
    }

    async fn with(app: App, options: TestServerOptions) -> Self {
        Box::pin(Self::build(app, options)).await
    }

    async fn build(app: App, options: TestServerOptions) -> Self {
        let github = GitHubByPath::start(HashMap::new()).await;
        let clock = TestClock::new(at(NOW));
        let has_app = app == App::There;
        let enterprise = GitHubHost::new(ENTERPRISE.parse().expect("Invalid URL"));
        let (github_client, github_app, github_actions) = match app {
            App::There | App::Missing => (
                has_app.then(|| github_client().with_base_url(github.base())),
                has_app.then(|| Arc::new(github::app(github.base()))),
                github::actions(github.base()),
            ),
            App::Enterprise => (
                Some(github_client_on(&enterprise)),
                Some(Arc::new(github::app_on(enterprise.clone()))),
                github::actions_on(enterprise),
            ),
        };
        let server = TestServer::new_with_options(TestServerOptions {
            clock: Some(clock.clock()),
            console_url: options
                .console_url
                .or_else(|| Some(CONSOLE_URL.parse().expect("Invalid console URL"))),
            github_client,
            github_app,
            github_actions: Some(Arc::new(github_actions)),
            ..options
        })
        .await;
        let admin = server.signup("Admin User", "admin@example.com").await;
        let leader = server.signup("Leader User", "leader@example.com").await;
        let viewer = server.signup("Viewer User", "viewer@example.com").await;
        let stranger = server.signup("Stranger User", "stranger@example.com").await;
        let org = server.create_org(&leader, "Steps Org").await;
        let project = server.create_project(&leader, &org, "Steps Project").await;
        grant_organization_role(&server, &viewer, &org, OrganizationRole::Member);
        grant_project_role(&server, &viewer, project.slug.as_ref(), Role::Viewer);
        Self {
            server,
            clock,
            github,
            admin,
            leader,
            viewer,
            stranger,
            org,
            project,
        }
    }

    fn user_id(&self, user: &TestUser) -> UserId {
        schema::user::table
            .filter(schema::user::uuid.eq(user.uuid))
            .select(schema::user::id)
            .first(&mut self.server.db_conn())
            .expect("No user")
    }

    fn project_id(&self) -> i32 {
        get_project_id(&self.server, self.project.slug.as_ref())
    }

    /// The leader approves the repository now.
    fn approve(&self, repository: Option<&str>) {
        self.write(&setup_approval(
            &self.server,
            &self.project,
            &self.leader,
            repository,
        ));
    }

    /// The leader approves [`WIDGETS`] now, while [`OLD`] holds the project.
    fn approve_waiting(&self) {
        self.approve(Some(OLD_URL));
        self.change(|setup| QueryProjectSetup {
            wanted: Some(StoredJson(wanted(WIDGETS_URL, Some(WIDGETS)))),
            ..setup
        });
    }

    fn write(&self, setup: &QueryProjectSetup) {
        setup
            .replace(&mut self.server.db_conn())
            .expect("Failed to write the setup");
    }

    fn stored(&self) -> QueryProjectSetup {
        let id = setup_approval(&self.server, &self.project, &self.leader, None).project_id;
        QueryProjectSetup::get(&mut self.server.db_conn(), id)
            .expect("Failed to read the setup")
            .expect("No setup")
    }

    fn change<F>(&self, change: F)
    where
        F: FnOnce(QueryProjectSetup) -> QueryProjectSetup,
    {
        self.write(&change(self.stored()));
    }

    fn progress<F>(&self, change: F)
    where
        F: FnOnce(SetupProgress) -> SetupProgress,
    {
        self.change(|setup| QueryProjectSetup {
            progress: change(setup.progress.clone()),
            ..setup
        });
    }

    /// The baseline is reached now, by the report.
    fn reach_baseline(&self, report: Option<Report>) {
        let now = self.clock.now();
        self.progress(|progress| SetupProgress {
            baseline: Some(now),
            baseline_report_id: report.map(|report| report.id),
            ..progress
        });
    }

    /// A pull request is compared now, by the report.
    fn reach_checked(&self, report: Option<Report>) {
        let now = self.clock.now();
        self.progress(|progress| SetupProgress {
            checked: Some(now),
            checked_report_id: report.map(|report| report.id),
            ..progress
        });
    }

    /// The server refuses a request of the setup now.
    fn refuse(&self, request: SetupRequest, code: &str) {
        let now = self.clock.now();
        self.progress(|progress| SetupProgress {
            refusal: Some(StoredJson(SetupRefusal {
                request,
                code: code.to_owned(),
                at: now,
                repository: None,
            })),
            ..progress
        });
    }

    /// Link the project now by the leader.
    fn link(&self, repository: Repository) {
        self.link_by(repository, &self.leader);
    }

    fn link_by(&self, Repository(id, name): Repository, user: &TestUser) {
        let link = self
            .server
            .link_repository(&self.project, user, INSTALLATION, id, name);
        QueryLinkedRepository {
            linked: self.clock.now(),
            ..link
        }
        .replace(&mut self.server.db_conn())
        .expect("Failed to date the link");
        self.know(Repository(id, name));
    }

    /// The setup knows the ID of its own repository once that has a link or the access, as each of the
    /// two writes it.
    fn know(&self, Repository(id, name): Repository) {
        let own = RepositoryUrl::from_remote(&format!("https://github.com/{name}"));
        diesel::update(schema::project_setup::table)
            .filter(schema::project_setup::repository.eq(own.map(|own| own.key())))
            .set(schema::project_setup::repository_id.eq(i64::try_from(id).expect("Invalid ID")))
            .execute(&mut self.server.db_conn())
            .expect("Failed to write the ID");
    }

    fn disconnect(&self, reason: LinkedRepositoryReason) {
        diesel::update(schema::linked_repository::table)
            .set((
                schema::linked_repository::status.eq(LinkedRepositoryStatus::Disconnected),
                schema::linked_repository::reason.eq(reason),
            ))
            .execute(&mut self.server.db_conn())
            .expect("Failed to disconnect the link");
    }

    fn unlink(&self) {
        diesel::delete(schema::linked_repository::table)
            .execute(&mut self.server.db_conn())
            .expect("Failed to unlink");
    }

    /// Give the repository the project's CI access now, in place of any other.
    fn give(&self, Repository(id, name): Repository) -> CiAccessId {
        let conn = &mut self.server.db_conn();
        let now = self.clock.now();
        let project_id = self.stored().project_id;
        QueryCiAccess::remove(conn, project_id, now).expect("Failed to end the access");
        let grant = CiGrant {
            user_id: self.user_id(&self.leader),
            issuer: self.server.context().github_actions.issuer().clone(),
            repository_id: id.try_into().expect("Invalid ID"),
            owner_id: OWNER.try_into().expect("Invalid ID"),
            full_name: name.parse().expect("Invalid name"),
        };
        diesel::insert_into(schema::ci_access::table)
            .values(InsertCiAccess::new(project_id, grant, None, now))
            .execute(conn)
            .expect("Failed to insert the access");
        let access = diesel::select(last_insert_rowid())
            .get_result(conn)
            .expect("No access");
        self.know(Repository(id, name));
        access
    }

    /// A job gets a token through the access now.
    fn exchange(&self, access: CiAccessId) {
        diesel::update(schema::ci_access::table.find(access))
            .set(schema::ci_access::last_used.eq(self.clock.now()))
            .execute(&mut self.server.db_conn())
            .expect("Failed to use the access");
    }

    fn end_access(&self, access: CiAccessId, reason: CiAccessEnd) {
        diesel::update(schema::ci_access::table.find(access))
            .set((
                schema::ci_access::ended.eq(self.clock.now()),
                schema::ci_access::end_reason.eq(reason),
            ))
            .execute(&mut self.server.db_conn())
            .expect("Failed to end the access");
    }

    /// A key that the leader makes now.
    async fn key(&self, name: &str) -> ProjectKey {
        let response = self
            .server
            .client
            .post(self.server.api_url(&self.path("/keys")))
            .headers(self.server.fresh_session(&self.leader))
            .json(&json!({ "name": name }))
            .send()
            .await
            .expect("Request failed");
        assert_eq!(response.status(), StatusCode::CREATED, "{name}");
        let JsonProjectKeyCreated { uuid, key, .. } =
            response.json().await.expect("Invalid project key");
        ProjectKey {
            id: schema::project_key::table
                .filter(schema::project_key::uuid.eq(uuid))
                .select(schema::project_key::id)
                .first(&mut self.server.db_conn())
                .expect("No key"),
            uuid,
            key: key.as_ref().to_owned(),
        }
    }

    /// A key that the setup makes now.
    async fn setup_key(&self) -> ProjectKey {
        let key = self.key("BENCHER_API_KEY").await;
        self.progress(|progress| SetupProgress {
            project_key_id: Some(key.id),
            key_used: None,
            ..progress
        });
        key
    }

    fn revoke(&self, key: &ProjectKey) {
        diesel::update(schema::project_key::table.find(key.id))
            .set(schema::project_key::revoked.eq(self.clock.now()))
            .execute(&mut self.server.db_conn())
            .expect("Failed to revoke the key");
    }

    fn expire(&self, key: &ProjectKey) {
        diesel::update(schema::project_key::table.find(key.id))
            .set(schema::project_key::expiration.eq(self.clock.now()))
            .execute(&mut self.server.db_conn())
            .expect("Failed to expire the key");
    }

    fn path(&self, path: &str) -> String {
        let slug: &str = self.project.slug.as_ref();
        format!("/v0/projects/{slug}{path}")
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

    /// What the setup page of the user reads, in a browser.
    async fn read_as(&self, user: &TestUser) -> (StatusCode, String) {
        let session = self.server.fresh_session(user);
        self.answer(Method::GET, &self.path("/setup/steps"), session, None)
            .await
    }

    async fn steps_as(&self, user: &TestUser) -> JsonSetupSteps {
        let (status, body) = self.read_as(user).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        steps(&body)
    }

    /// What the leader's setup page reads.
    async fn steps(&self) -> JsonSetupSteps {
        self.steps_as(&self.leader).await
    }

    /// The step as the leader sees it.
    async fn step(&self, name: SetupStepName) -> Shown {
        shown(&self.steps().await, name)
    }

    async fn close(&self, user: &TestUser, closed: bool) -> (StatusCode, String) {
        let session = self.server.fresh_session(user);
        self.close_with(session, closed).await
    }

    async fn close_with(&self, headers: HeaderMap, closed: bool) -> (StatusCode, String) {
        let body = json!({ "closed": closed });
        self.answer(Method::PATCH, &self.path("/setup"), headers, Some(&body))
            .await
    }

    /// A report that came now, as the database holds it.
    fn report(&self, sent: Sent) -> Report {
        let conn = &mut self.server.db_conn();
        let project_id = self.project_id();
        let now = self.clock.now();
        let Sent {
            branch,
            start_point,
            number,
            repository,
            by,
            outcome,
            has_metric,
            job,
        } = sent;
        let start_point = start_point.map(|start_point| {
            let head = self.head(start_point, None);
            schema::head_version::table
                .filter(schema::head_version::head_id.eq(head))
                .select(schema::head_version::id)
                .first::<i32>(conn)
                .expect("No version")
        });
        let head = self.head(branch, start_point);
        let version: i32 = schema::head_version::table
            .filter(schema::head_version::head_id.eq(head))
            .select(schema::head_version::version_id)
            .first(conn)
            .expect("No version");
        let (user, key, access) = match by {
            By::User(user) => (Some(user), None, None),
            By::Key(key) => (None, Some(key), None),
            By::Access(access) => (None, None, Some(access)),
        };
        let uuid = ReportUuid::new();
        diesel::insert_into(schema::report::table)
            .values((
                schema::report::uuid.eq(uuid),
                schema::report::user_id.eq(user),
                schema::report::project_key_id.eq(key),
                schema::report::ci_access_id.eq(access),
                schema::report::repository.eq(repository),
                schema::report::pull_request
                    .eq(number.map(|number| i64::try_from(number).expect("Invalid number"))),
                schema::report::project_id.eq(project_id),
                schema::report::head_id.eq(head),
                schema::report::version_id.eq(version),
                schema::report::testbed_id.eq(self.testbed()),
                schema::report::adapter.eq(0),
                schema::report::parse_outcome.eq(outcome),
                schema::report::start_time.eq(now),
                schema::report::end_time.eq(now),
                schema::report::created.eq(now),
            ))
            .execute(conn)
            .expect("Failed to insert the report");
        let id: ReportId = diesel::select(last_insert_rowid())
            .get_result(conn)
            .expect("No report");
        if let Some(key) = key {
            let project_id = self.stored().project_id;
            QueryProjectSetup::use_key(conn, project_id, key, now).expect("Failed to use the key");
        }
        let report = Report {
            id,
            uuid,
            created: now,
        };
        if has_metric {
            self.measure(report);
        }
        if let Some(job) = job {
            self.job(report, job);
        }
        report
    }

    /// The newest head of the branch if it has this start point, or else a new one.
    fn head(&self, name: &str, start_point: Option<i32>) -> i32 {
        let conn = &mut self.server.db_conn();
        let project_id = self.project_id();
        let now = self.clock.now();
        let branch: Option<i32> = schema::branch::table
            .filter(schema::branch::project_id.eq(project_id))
            .filter(schema::branch::name.eq(name))
            .select(schema::branch::id)
            .first(conn)
            .optional()
            .expect("Failed to read the branch");
        let branch = branch.unwrap_or_else(|| {
            diesel::insert_into(schema::branch::table)
                .values((
                    schema::branch::uuid.eq(BranchUuid::new()),
                    schema::branch::project_id.eq(project_id),
                    schema::branch::name.eq(name),
                    schema::branch::slug.eq(name),
                    schema::branch::created.eq(now),
                    schema::branch::modified.eq(now),
                ))
                .execute(conn)
                .expect("Failed to insert the branch");
            diesel::select(last_insert_rowid())
                .get_result(conn)
                .expect("No branch")
        });
        let head: Option<(i32, Option<i32>)> = schema::head::table
            .filter(schema::head::branch_id.eq(branch))
            .order(schema::head::id.desc())
            .select((schema::head::id, schema::head::start_point_id))
            .first(conn)
            .optional()
            .expect("Failed to read the head");
        if let Some((head, _)) = head.filter(|(_, stored)| *stored == start_point) {
            return head;
        }
        self.new_head(branch, start_point)
    }

    fn new_head(&self, branch: i32, start_point: Option<i32>) -> i32 {
        let conn = &mut self.server.db_conn();
        diesel::insert_into(schema::head::table)
            .values((
                schema::head::uuid.eq(HeadUuid::new()),
                schema::head::branch_id.eq(branch),
                schema::head::start_point_id.eq(start_point),
                schema::head::created.eq(self.clock.now()),
            ))
            .execute(conn)
            .expect("Failed to insert the head");
        let head: i32 = diesel::select(last_insert_rowid())
            .get_result(conn)
            .expect("No head");
        diesel::insert_into(schema::version::table)
            .values((
                schema::version::uuid.eq(VersionUuid::new()),
                schema::version::project_id.eq(self.project_id()),
                schema::version::number.eq(0),
                schema::version::hash.eq(HASH),
            ))
            .execute(conn)
            .expect("Failed to insert the version");
        let version: i32 = diesel::select(last_insert_rowid())
            .get_result(conn)
            .expect("No version");
        diesel::insert_into(schema::head_version::table)
            .values((
                schema::head_version::head_id.eq(head),
                schema::head_version::version_id.eq(version),
            ))
            .execute(conn)
            .expect("Failed to insert the head version");
        head
    }

    fn testbed(&self) -> i32 {
        let conn = &mut self.server.db_conn();
        let testbeds = schema::testbed::table
            .filter(schema::testbed::project_id.eq(self.project_id()))
            .select(schema::testbed::id);
        if let Some(testbed) = testbeds
            .first(conn)
            .optional()
            .expect("Failed to read the testbed")
        {
            return testbed;
        }
        let now = self.clock.now();
        diesel::insert_into(schema::testbed::table)
            .values((
                schema::testbed::uuid.eq(TestbedUuid::new()),
                schema::testbed::project_id.eq(self.project_id()),
                schema::testbed::name.eq("localhost"),
                schema::testbed::slug.eq("localhost"),
                schema::testbed::created.eq(now),
                schema::testbed::modified.eq(now),
            ))
            .execute(conn)
            .expect("Failed to insert the testbed");
        testbeds.first(conn).expect("No testbed")
    }

    /// Give the report a result.
    fn measure(&self, report: Report) {
        let conn = &mut self.server.db_conn();
        let project_id = self.project_id();
        let now = self.clock.now();
        let name = report.uuid.to_string();
        diesel::insert_into(schema::benchmark::table)
            .values((
                schema::benchmark::uuid.eq(BenchmarkUuid::new()),
                schema::benchmark::project_id.eq(project_id),
                schema::benchmark::name.eq(&name),
                schema::benchmark::slug.eq(&name),
                schema::benchmark::created.eq(now),
                schema::benchmark::modified.eq(now),
            ))
            .execute(conn)
            .expect("Failed to insert the benchmark");
        let benchmark: i32 = diesel::select(last_insert_rowid())
            .get_result(conn)
            .expect("No benchmark");
        let variant = create_empty_variant(conn, benchmark);
        diesel::insert_into(schema::measure::table)
            .values((
                schema::measure::uuid.eq(MeasureUuid::new()),
                schema::measure::project_id.eq(project_id),
                schema::measure::name.eq(&name),
                schema::measure::slug.eq(&name),
                schema::measure::units.eq("ns"),
                schema::measure::scale.eq("[]"),
                schema::measure::created.eq(now),
                schema::measure::modified.eq(now),
            ))
            .execute(conn)
            .expect("Failed to insert the measure");
        let measure: i32 = diesel::select(last_insert_rowid())
            .get_result(conn)
            .expect("No measure");
        diesel::insert_into(schema::report_benchmark::table)
            .values((
                schema::report_benchmark::uuid.eq(ReportUuid::new().to_string()),
                schema::report_benchmark::report_id.eq(report.id),
                schema::report_benchmark::iteration.eq(0),
                schema::report_benchmark::benchmark_id.eq(benchmark),
                schema::report_benchmark::variant_id.eq(variant),
            ))
            .execute(conn)
            .expect("Failed to insert the result");
        let result: i32 = diesel::select(last_insert_rowid())
            .get_result(conn)
            .expect("No result");
        create_metric(conn, &MetricUuid::new(), result, measure, 1.0, None, None);
    }

    /// Delete the results of the report, as the end of a job that failed does.
    fn clear(&self, report: Report) {
        diesel::delete(
            schema::report_benchmark::table
                .filter(schema::report_benchmark::report_id.eq(report.id)),
        )
        .execute(&mut self.server.db_conn())
        .expect("Failed to clear the report");
    }

    fn delete(&self, report: Report) {
        diesel::delete(schema::report::table.find(report.id))
            .execute(&mut self.server.db_conn())
            .expect("Failed to delete the report");
    }

    /// Give the report a job, which is submitted with it, starts [`STARTED`] later, and ends
    /// [`COMPLETED`] later.
    fn job(&self, report: Report, status: JobStatus) {
        let conn = &mut self.server.db_conn();
        let organization: i32 = schema::project::table
            .find(self.project_id())
            .select(schema::project::organization_id)
            .first(conn)
            .expect("No project");
        let has_started = !matches!(status, JobStatus::Pending | JobStatus::Claimed);
        let config = json!({
            "registry": "https://registry.bencher.dev",
            "project": self.project.uuid,
            "digest": format!("sha256:{}", "0".repeat(64)),
            "timeout": 3600
        });
        let time = |seconds| at(report.created.timestamp() + seconds);
        diesel::insert_into(schema::job::table)
            .values((
                schema::job::uuid.eq(JobUuid::new()),
                schema::job::report_id.eq(report.id),
                schema::job::project_id.eq(self.project_id()),
                schema::job::organization_id.eq(organization),
                schema::job::source_ip.eq("127.0.0.1"),
                schema::job::spec_id.eq(self.spec()),
                schema::job::config.eq(config.to_string()),
                schema::job::timeout.eq(3600),
                schema::job::priority.eq(Priority::Plus),
                schema::job::status.eq(status),
                schema::job::created.eq(report.created),
                schema::job::started.eq(has_started.then(|| time(STARTED))),
                schema::job::completed.eq(status.has_run().then(|| time(COMPLETED))),
                schema::job::modified.eq(report.created),
            ))
            .execute(conn)
            .expect("Failed to insert the job");
    }

    /// End the report's job for want of time, of which it had this many seconds.
    fn run_out_of_time(&self, report: Report, timeout: i32) {
        self.set_code(report, 1);
        diesel::update(schema::job::table.filter(schema::job::report_id.eq(report.id)))
            .set(schema::job::timeout.eq(timeout))
            .execute(&mut self.server.db_conn())
            .expect("Failed to write the timeout");
    }

    /// Store the code that the report's job ended with.
    fn set_code(&self, report: Report, code: i32) {
        diesel::update(schema::job::table.filter(schema::job::report_id.eq(report.id)))
            .set(schema::job::error_code.eq(code))
            .execute(&mut self.server.db_conn())
            .expect("Failed to write the code");
    }

    fn version(&self, report: Report) -> VersionUuid {
        schema::report::table
            .inner_join(schema::version::table)
            .filter(schema::report::id.eq(report.id))
            .select(schema::version::uuid)
            .first(&mut self.server.db_conn())
            .expect("No version")
    }

    fn set_job(&self, report: Report, status: JobStatus) {
        diesel::update(schema::job::table.filter(schema::job::report_id.eq(report.id)))
            .set((
                schema::job::status.eq(status),
                schema::job::completed.eq(status
                    .has_run()
                    .then(|| at(report.created.timestamp() + COMPLETED))),
            ))
            .execute(&mut self.server.db_conn())
            .expect("Failed to move the job");
    }

    fn spec(&self) -> i32 {
        let conn = &mut self.server.db_conn();
        let specs = schema::spec::table.select(schema::spec::id);
        if let Some(spec) = specs
            .first(conn)
            .optional()
            .expect("Failed to read the spec")
        {
            return spec;
        }
        let now = self.clock.now();
        diesel::insert_into(schema::spec::table)
            .values((
                schema::spec::uuid.eq(SpecUuid::new()),
                schema::spec::name.eq("Intel v1"),
                schema::spec::slug.eq("intel-v1"),
                schema::spec::os.eq("linux"),
                schema::spec::architecture.eq("x86_64"),
                schema::spec::cpu.eq(2),
                schema::spec::memory.eq(1i64),
                schema::spec::disk.eq(1i64),
                schema::spec::network.eq(false),
                schema::spec::created.eq(now),
                schema::spec::modified.eq(now),
            ))
            .execute(conn)
            .expect("Failed to insert the spec");
        specs.first(conn).expect("No spec")
    }

    /// Bencher posts the results of the report's job to the repository.
    fn post_to(&self, report: Report, Repository(repository, _): Repository) {
        let conn = &mut self.server.db_conn();
        let job: i32 = schema::job::table
            .filter(schema::job::report_id.eq(report.id))
            .select(schema::job::id)
            .first(conn)
            .expect("No job");
        let now = self.clock.now();
        diesel::insert_into(schema::job_github::table)
            .values((
                schema::job_github::job_id.eq(job),
                schema::job_github::repository_id
                    .eq(i64::try_from(repository).expect("Invalid ID")),
                schema::job_github::head_sha.eq(HASH),
                schema::job_github::ci_only_thresholds.eq(false),
                schema::job_github::ci_only_on_alert.eq(false),
                schema::job_github::state.eq(0),
                schema::job_github::attempts.eq(0),
                schema::job_github::created.eq(now),
                schema::job_github::modified.eq(now),
            ))
            .execute(conn)
            .expect("Failed to insert the post");
    }

    fn unpost(&self, report: Report) {
        let conn = &mut self.server.db_conn();
        let jobs: Vec<i32> = schema::job::table
            .filter(schema::job::report_id.eq(report.id))
            .select(schema::job::id)
            .load(conn)
            .expect("Failed to read the job");
        diesel::delete(schema::job_github::table.filter(schema::job_github::job_id.eq_any(jobs)))
            .execute(conn)
            .expect("Failed to delete the post");
    }

    /// Send a run to the API as the CLI does, a second after what came before it.
    async fn send(&self, credential: &str, run: &Run) -> (StatusCode, String) {
        self.clock.advance(1);
        let slug: &str = self.project.slug.as_ref();
        let body = run.body(slug);
        self.answer(Method::POST, "/v0/run", bearer(credential), Some(&body))
            .await
    }

    async fn run(&self, credential: &str, run: &Run) -> JsonReport {
        let (status, body) = self.send(credential, run).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        serde_json::from_str(&body).expect("Invalid report")
    }

    fn newest_report(&self) -> Report {
        let (id, uuid, created) = schema::report::table
            .order(schema::report::id.desc())
            .select((
                schema::report::id,
                schema::report::uuid,
                schema::report::created,
            ))
            .first(&mut self.server.db_conn())
            .expect("No report");
        Report { id, uuid, created }
    }

    /// A token of a job of the access, as the server gives it.
    fn ci_token(&self, access: CiAccessId) -> String {
        let token = CiToken::generate();
        diesel::insert_into(schema::ci_token::table)
            .values(InsertCiToken {
                ci_access_id: access,
                token_hash: CiTokenHash::from(&token),
                pull_request: None,
                created: self.clock.now(),
                expiration: at(self.clock.now().timestamp() + 15 * MINUTE),
            })
            .execute(&mut self.server.db_conn())
            .expect("Failed to insert the token");
        token.as_ref().to_owned()
    }

    /// The same server and project with nothing in it but a new approval at [`NOW`].
    fn restart(&self, repository: Option<&str>) {
        self.clock.advance(NOW - self.clock.now().timestamp());
        let conn = &mut self.server.db_conn();
        for statement in [
            "DELETE FROM report",
            "UPDATE threshold SET model_id = NULL",
            "DELETE FROM model",
            "DELETE FROM threshold",
            "DELETE FROM branch",
            "DELETE FROM linked_repository",
            "DELETE FROM ci_access",
            "DELETE FROM project_key",
        ] {
            diesel::sql_query(statement).execute(conn).expect(statement);
        }
        self.approve(repository);
    }

    /// The steps with what decides which ones there are.
    async fn kind(&self) -> (Vec<SetupStepName>, SetupCiAccess, SetupProvider, bool) {
        let steps = self.steps().await;
        (
            names(&steps),
            steps.ci.access,
            steps.provider,
            steps.server_github,
        )
    }

    fn leader(&self) -> By {
        By::User(self.user_id(&self.leader))
    }

    /// Let time pass, in seconds.
    fn wait(&self, seconds: i64) {
        self.clock.advance(seconds);
    }
}

const HASH: &str = "0123456789abcdef0123456789abcdef01234567";
const STARTED: i64 = 10;
const COMPLETED: i64 = 20;

struct ProjectKey {
    id: ProjectKeyId,
    uuid: ProjectKeyUuid,
    key: String,
}

#[derive(Debug, Clone, Copy)]
struct Report {
    id: ReportId,
    uuid: ReportUuid,
    created: DateTime,
}

#[derive(Debug, Clone, Copy)]
enum By {
    User(UserId),
    Key(ProjectKeyId),
    Access(CiAccessId),
}

/// A report as the database holds it.
#[derive(Debug, Clone, Copy)]
struct Sent {
    branch: &'static str,
    start_point: Option<&'static str>,
    number: Option<u64>,
    repository: Option<&'static str>,
    by: By,
    outcome: Option<ParseOutcome>,
    has_metric: bool,
    job: Option<JobStatus>,
}

impl Sent {
    /// A run of `main` that was sent with a result.
    fn base(by: By) -> Self {
        Self {
            branch: "main",
            start_point: None,
            number: None,
            repository: None,
            by,
            outcome: Some(ParseOutcome::Parsed),
            has_metric: true,
            job: None,
        }
    }

    /// A run of a pull request that starts from `main` and was sent with a result.
    fn pull_request(by: By) -> Self {
        Self {
            branch: "feature",
            start_point: Some("main"),
            number: Some(7),
            ..Self::base(by)
        }
    }

    fn of(self, repository: &'static str) -> Self {
        Self {
            repository: Some(repository),
            ..self
        }
    }

    /// The run in the state of a job, which has results only once it is processed.
    fn job(self, status: JobStatus) -> Self {
        let is_processed = status == JobStatus::Processed;
        Self {
            outcome: is_processed.then_some(ParseOutcome::Parsed),
            has_metric: is_processed,
            job: Some(status),
            ..self
        }
    }

    fn ended(self, outcome: Option<ParseOutcome>) -> Self {
        Self {
            outcome,
            has_metric: false,
            ..self
        }
    }
}

/// A run as the CLI sends it.
#[derive(Debug, Clone)]
struct Run {
    testbed: &'static str,
    branch: &'static str,
    start_point: Option<&'static str>,
    pull_request: Option<u64>,
    repository: Option<&'static str>,
    models: Value,
    results: Vec<String>,
    measures: Vec<&'static str>,
}

impl Run {
    fn base() -> Self {
        Self {
            testbed: "localhost",
            branch: "main",
            start_point: None,
            pull_request: None,
            repository: None,
            models: Value::Null,
            results: vec![results(100.0)],
            measures: Vec::new(),
        }
    }

    /// A run of a pull request that alerts at 5 percent above `main`.
    fn pull_request(value: f64) -> Self {
        Self {
            branch: "feature",
            start_point: Some("main"),
            pull_request: Some(7),
            models: json!([model("latency", "percentage", 0.05)]),
            results: vec![results(value)],
            ..Self::base()
        }
    }

    fn body(&self, project: &str) -> Value {
        let Self {
            testbed,
            branch,
            start_point,
            pull_request,
            repository,
            models,
            results,
            measures,
        } = self;
        let mut context = HashMap::new();
        if let Some(repository) = repository {
            context.insert("bencher.dev/v0/ci/repository", (*repository).to_owned());
        }
        if let Some(number) = pull_request {
            context.insert("bencher.dev/v0/ci/pull_request", number.to_string());
        }
        json!({
            "project": project,
            "branch": branch,
            "start_point": start_point.map(|branch| json!({ "branch": branch, "reset": true })),
            "testbed": testbed,
            "thresholds": (!models.is_null()).then(|| json!({ "models": models })),
            "start_time": "2024-01-01T00:00:00Z",
            "end_time": "2024-01-01T00:01:00Z",
            "results": results,
            "bmf_version": 1,
            "settings": { "measures": measures },
            "context": context,
        })
    }
}

fn results(value: f64) -> String {
    json!({ "bench": [{ "measures": { "latency": { "value": value } } }] }).to_string()
}

fn model(measure: &str, test: &str, upper_boundary: f64) -> Value {
    json!({
        "measure": measure,
        "metric": "value",
        "model": { "test": test, "upper_boundary": upper_boundary },
    })
}

fn at(timestamp: i64) -> DateTime {
    DateTime::try_from(timestamp).expect("Invalid timestamp")
}

fn wanted(url: &str, repository: Option<Repository>) -> SetupWanted {
    SetupWanted {
        repository: url.parse().expect("Invalid repository"),
        repository_id: repository.map(|Repository(id, _)| id.try_into().expect("Invalid ID")),
        owner_id: repository.map(|_| OWNER.try_into().expect("Invalid ID")),
        default_branch: Some("main".parse().expect("Invalid branch")),
        directory: None,
        push: Some(true),
    }
}

/// A step as a test names it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Shown {
    state: SetupStepState,
    reason: Option<SetupStepReason>,
    /// In seconds since [`NOW`].
    time: Option<i64>,
    run: Option<ReportUuid>,
    error: Option<String>,
}

impl Shown {
    fn new(state: SetupStepState, time: impl Into<Option<i64>>) -> Self {
        Self {
            state,
            reason: None,
            time: time.into(),
            run: None,
            error: None,
        }
    }

    fn why(self, reason: SetupStepReason) -> Self {
        Self {
            reason: Some(reason),
            ..self
        }
    }

    fn run(self, report: Report) -> Self {
        Self {
            run: Some(report.uuid),
            ..self
        }
    }

    fn error(self, code: &str) -> Self {
        Self {
            error: Some(code.to_owned()),
            ..self
        }
    }
}

fn steps(body: &str) -> JsonSetupSteps {
    let JsonProjectSteps { setup } = serde_json::from_str(body).expect("Invalid steps");
    setup.expect("No setup")
}

fn find(steps: &JsonSetupSteps, name: SetupStepName) -> &JsonSetupStep {
    steps
        .steps
        .iter()
        .find(|step| step.step == name)
        .expect("No such step")
}

fn shown(steps: &JsonSetupSteps, name: SetupStepName) -> Shown {
    let JsonSetupStep {
        step: _,
        state,
        reason,
        time,
        run,
        error,
    } = find(steps, name);
    Shown {
        state: *state,
        reason: *reason,
        time: time.map(|time| time.timestamp() - NOW),
        run: run.as_ref().map(|run| run.report),
        error: error.clone(),
    }
}

fn names(steps: &JsonSetupSteps) -> Vec<SetupStepName> {
    steps.steps.iter().map(|step| step.step).collect()
}

fn error_code(body: &str) -> String {
    let body: Value = serde_json::from_str(body).expect("Invalid error");
    body.get("error_code")
        .and_then(Value::as_str)
        .expect("No code")
        .to_owned()
}

// Kills a step that is there for the kind of a setup and not for its facts, one that is missing, a
// wrong order, a server with no app that offers a link, a link on a GitHub Enterprise Server with
// no license, and a repository on github.com that counts for the GitHub of an Enterprise Server.
#[tokio::test]
async fn each_kind_of_setup_has_its_steps() {
    let end = [Baseline, PullRequest, Checked];
    let kind = |first: &[SetupStepName], access, provider, server_github| {
        let names = [&[Approved], first, end.as_slice()].concat();
        (names, access, provider, server_github)
    };
    let (granted, key, none) = (
        SetupCiAccess::Granted,
        SetupCiAccess::Key,
        SetupCiAccess::None,
    );
    let (hub, lab, other) = (
        SetupProvider::GitHub,
        SetupProvider::GitLab,
        SetupProvider::Other,
    );

    let world = World::new().await;
    world.approve(Some(WIDGETS_URL));
    let no_id = kind(&[Key, RepositoryLinked], key, hub, true);
    assert_eq!(world.kind().await, no_id, "no ID known");
    let access = world.give(WIDGETS);
    let with_access = kind(&[RepositoryLinked], granted, hub, true);
    assert_eq!(world.kind().await, with_access, "CI access");
    world.link(WIDGETS);
    assert_eq!(world.kind().await, with_access, "the app");
    world.end_access(access, CiAccessEnd::Removed);
    let ended = kind(&[CiAccess, RepositoryLinked], none, hub, true);
    assert_eq!(world.kind().await, ended, "the access ended");
    world.setup_key().await;
    let ended = kind(&[Key, CiAccess, RepositoryLinked], none, hub, true);
    assert_eq!(world.kind().await, ended, "the access ended, with a key");

    world.restart(Some(GITLAB_URL));
    let with_key = |provider| kind(&[Key], key, provider, false);
    assert_eq!(world.kind().await, with_key(lab), "GitLab");
    // The link to a mirror says nothing of it
    world.link(WIDGETS);
    assert_eq!(world.kind().await, with_key(lab), "GitLab with a mirror");
    world.restart(Some("https://notgitlab.com/acme/widgets"));
    assert_eq!(world.kind().await, with_key(other), "a name like GitLab's");
    world.restart(Some(OTHER_URL));
    assert_eq!(world.kind().await, with_key(other), "another host");
    world.restart(None);
    let no_key = kind(&[], key, other, false);
    assert_eq!(world.kind().await, no_key, "no repository");
    world.setup_key().await;
    assert_eq!(
        world.kind().await,
        with_key(other),
        "no repository, with a key"
    );

    world.restart(Some(OLD_URL));
    world.link(OLD);
    world.approve_waiting();
    let held = kind(&[CiAccess, RepositoryLinked], none, hub, true);
    assert_eq!(world.kind().await, held, "a held project");

    let world = World::with(App::Missing, TestServerOptions::default()).await;
    world.approve(Some(WIDGETS_URL));
    world.give(WIDGETS);
    assert_eq!(world.kind().await, kind(&[], granted, hub, true), "no app");
    let world = World::with(App::Missing, local()).await;
    world.approve(Some(WIDGETS_URL));
    let needs_key = kind(&[Key], key, hub, true);
    assert_eq!(world.kind().await, needs_key, "a local console");

    let world = World::with(App::Enterprise, TestServerOptions::default()).await;
    world.approve(Some(ENTERPRISE_URL));
    assert_eq!(world.kind().await, needs_key, "no license");
    world.server.license_org(&world.leader, &world.org).await;
    assert_eq!(world.kind().await, no_id, "a license");
    world.approve(Some(WIDGETS_URL));
    assert_eq!(world.kind().await, with_key(hub), "the other GitHub");
}

/// A server whose own console is on a loopback address, which GitHub cannot reach.
fn local() -> TestServerOptions {
    TestServerOptions {
        console_url: Some("http://localhost:3000".parse().expect("Invalid URL")),
        ..TestServerOptions::default()
    }
}

// Kills each row of the link's states, a wrong order of what says that the app is there, a link
// that needs push to be done, and a time that is not the fact's own.
#[tokio::test]
async fn a_link_says_what_it_waits_for() {
    let world = World::new().await;
    world.approve(Some(WIDGETS_URL));
    world.give(WIDGETS);
    let link = || world.step(RepositoryLinked);

    // Nobody knows whether the person can push, as for each private repository with no `gh`
    for push in [Some(true), None] {
        world.change(|setup| QueryProjectSetup { push, ..setup });
        assert_eq!(link().await, Shown::new(Person, 0).why(NotLinked));
    }
    world.change(|setup| QueryProjectSetup {
        push: Some(false),
        ..setup
    });
    assert_eq!(link().await, Shown::new(Waiting, 0).why(NeedsPush));
    world.change(|setup| QueryProjectSetup {
        install_requested: Some(at(NOW + 60)),
        ..setup
    });
    assert_eq!(link().await, Shown::new(Waiting, 60).why(Administrator));
    world.change(|setup| QueryProjectSetup {
        installed: Some(at(NOW + 120)),
        ..setup
    });
    assert_eq!(link().await, Shown::new(Person, 120).why(Installed));

    // Somebody else can push, and their link proves nothing of who approved the setup
    world.wait(180);
    world.link_by(WIDGETS, &world.admin);
    assert_eq!(link().await, Shown::new(Done, 180));
    assert_eq!(world.steps().await.push, Some(false));
    world.link(WIDGETS);
    assert_eq!(world.steps().await.push, Some(true));

    world.disconnect(LinkedRepositoryReason::Suspended);
    let steps = world.steps().await;
    let suspended = Shown::new(Waiting, 0).why(Disconnected);
    assert_eq!(shown(&steps, RepositoryLinked), suspended);
    assert_eq!(steps.ci.reason, Some(SetupCiReason::Suspended));
    for reason in [
        LinkedRepositoryReason::Removed,
        LinkedRepositoryReason::Uninstalled,
    ] {
        world.disconnect(reason);
        let gone = Shown::new(Person, 0).why(Disconnected);
        assert_eq!(link().await, gone, "{reason:?}");
    }

    // The link of the holder is not the setup's own, and one comes only after the change
    world.restart(Some(OLD_URL));
    world.link(OLD);
    world.approve_waiting();
    world.change(|setup| QueryProjectSetup {
        installed: Some(at(NOW)),
        ..setup
    });
    assert_eq!(link().await, Shown::new(Todo, None));
}

// Kills an app that nobody finds although another project of the organization uses it, one that is
// found in somebody else's organization, through a dead link, in a deleted project, or for a new
// repository with the old name, a name that is compared with its case, and the time of a later link.
#[tokio::test]
async fn the_app_is_there_when_a_sibling_is_linked() {
    let world = World::new().await;
    let sibling = world
        .server
        .create_project(&world.leader, &world.org, "Sibling Project")
        .await;
    let older = world
        .server
        .create_project(&world.leader, &world.org, "Older Project")
        .await;
    let id_of = |project: &TestProject| get_project_id(&world.server, project.slug.as_ref());
    let other_org = world.server.create_org(&world.stranger, "Other Org").await;
    let other = world
        .server
        .create_project(&world.stranger, &other_org, "Other Project")
        .await;
    let installed = Shown::new(Person, DateTime::TEST.timestamp() - NOW).why(Installed);
    let not_linked = Shown::new(Person, 0).why(NotLinked);
    let link = |project: &TestProject, Repository(id, name): Repository| {
        world
            .server
            .link_repository(project, &world.leader, INSTALLATION, id, name);
    };

    for has_id in [false, true] {
        world.restart(Some(WIDGETS_URL));
        if has_id {
            world.give(WIDGETS);
        }
        link(&other, WIDGETS);
        assert_eq!(world.step(RepositoryLinked).await, not_linked, "{has_id}");
        link(&sibling, OLD);
        assert_eq!(world.step(RepositoryLinked).await, not_linked, "{has_id}");
        let same = if has_id {
            RENAMED
        } else {
            Repository(9, "Acme/Widgets")
        };
        link(&sibling, same);
        assert_eq!(world.step(RepositoryLinked).await, installed, "{has_id}");
        if has_id {
            link(&sibling, Repository(9, "acme/widgets"));
            assert_eq!(world.step(RepositoryLinked).await, not_linked, "recreated");
            link(&sibling, same);
        }
        // Another one linked it before
        link(&older, same);
        diesel::update(schema::linked_repository::table)
            .filter(schema::linked_repository::project_id.eq(id_of(&older)))
            .set(schema::linked_repository::linked.eq(at(DateTime::TEST.timestamp() - DAY)))
            .execute(&mut world.server.db_conn())
            .expect("Failed to date the link");
        let first = Shown {
            time: installed.time.map(|time| time - DAY),
            ..installed.clone()
        };
        assert_eq!(world.step(RepositoryLinked).await, first, "{has_id}");
        diesel::delete(
            schema::linked_repository::table
                .filter(schema::linked_repository::project_id.eq(id_of(&older))),
        )
        .execute(&mut world.server.db_conn())
        .expect("Failed to unlink");
        world.disconnect(LinkedRepositoryReason::Suspended);
        assert_eq!(world.step(RepositoryLinked).await, not_linked, "{has_id}");
        link(&sibling, same);
        set_deleted(&world, &sibling, Some(at(NOW)));
        assert_eq!(world.step(RepositoryLinked).await, not_linked, "{has_id}");
        set_deleted(&world, &sibling, None);
    }
}

fn set_deleted(world: &World, project: &TestProject, deleted: Option<DateTime>) {
    diesel::update(schema::project::table.filter(schema::project::uuid.eq(project.uuid)))
        .set(schema::project::deleted.eq(deleted))
        .execute(&mut world.server.db_conn())
        .expect("Failed to delete the project");
}

// Kills each row of the key's states: a key that is done with no report, one that stays done once
// it was revoked or has expired, a credential of CI that counts although it no longer works, a run
// from a person's machine that counts or that takes Done back, and a CI token that counts for a
// credential.
#[tokio::test]
async fn a_key_is_done_once_ci_has_a_credential_that_works() {
    let world = World::new().await;
    let not_created = Shown::new(Person, 0).why(NotCreated);
    let step = || world.step(Key);

    world.approve(Some(GITLAB_URL));
    assert_eq!(step().await, not_created);
    world.wait(60);
    let key = world.setup_key().await;
    assert_eq!(step().await, Shown::new(Active, 60).why(Created));
    let unused = world.steps().await.key.expect("No key");
    assert_eq!((unused.uuid, unused.creation), (key.uuid, at(NOW + 60)));
    assert_eq!(unused.last_report, None);
    world.wait(30);
    world.report(Sent::pull_request(world.leader()).of(GITLAB_URL));
    world.wait(30);
    world.report(Sent::base(By::Key(key.id)));
    world.wait(60);
    world.report(Sent::base(By::Key(key.id)));
    let steps = world.steps().await;
    assert_eq!(shown(&steps, Key), Shown::new(Done, 120));
    let used = steps.key.expect("No key");
    assert_eq!(used.last_report, Some(at(NOW + 180)));
    // A person can delete every report of the key, and CI still has it
    let by_key = schema::report::table.filter(schema::report::project_key_id.eq(key.id));
    diesel::delete(by_key)
        .execute(&mut world.server.db_conn())
        .expect("Failed to delete the reports");
    let steps = world.steps().await;
    assert_eq!(shown(&steps, Key), Shown::new(Done, 120));
    let used = steps.key.expect("No key");
    assert_eq!(used.last_report, Some(at(NOW + 120)));
    world.report(Sent::base(By::Key(key.id)));

    // CI fails with a dead key, which an older report with another credential does not hide
    world.revoke(&key);
    let steps = world.steps().await;
    assert_eq!(shown(&steps, Key), not_created);
    assert_eq!(steps.key, None);
    world.wait(60);
    let other = world.key("other").await;
    world.report(Sent::base(By::Key(other.id)));
    assert_eq!(step().await, Shown::new(Done, 240));
    // No run of a person's machine takes it back
    world.wait(60);
    world.report(Sent::base(world.leader()));
    assert_eq!(step().await, Shown::new(Done, 240));
    world.revoke(&other);
    assert_eq!(step().await, not_created);
    world.reach_checked(None);
    assert_eq!(step().await, Shown::new(Done, 300));

    world.restart(Some(GITLAB_URL));
    let key = world.setup_key().await;
    world.report(Sent::base(By::Key(key.id)));
    world.expire(&key);
    assert_eq!(step().await, not_created);

    for sent in [
        Sent::base(world.leader()).of(GITLAB_URL),
        Sent::pull_request(world.leader()),
    ] {
        world.restart(Some(GITLAB_URL));
        world.report(Sent::base(world.leader()));
        assert_eq!(step().await, not_created, "{sent:?}");
        world.wait(60);
        world.report(sent);
        assert_eq!(step().await, Shown::new(Done, 60), "{sent:?}");
        world.wait(60);
        world.report(Sent::base(world.leader()));
        assert_eq!(step().await, Shown::new(Done, 60), "{sent:?}");
    }
}

// Kills a server that gives no access any more and still says that the access came in place of the
// key, and a run with a CI token that counts for a credential of a person.
#[tokio::test]
async fn a_server_that_gives_no_access_needs_the_key() {
    let world = World::with(App::There, local()).await;
    world.approve(Some(WIDGETS_URL));
    world.report(Sent::base(world.leader()).of(WIDGETS_URL));
    assert_eq!(world.step(Key).await, Shown::new(Done, 0));
    world.wait(60);
    let access = world.give(WIDGETS);
    world.report(Sent::base(By::Access(access)));
    assert_eq!(world.step(Key).await, Shown::new(Person, 0).why(NotCreated));

    world.setup_key().await;
    world.wait(60);
    world.give(WIDGETS);
    assert_eq!(world.step(Key).await, Shown::new(Active, 60).why(Created));
}

// Kills a key that waits for a use that never comes, a CI access that nobody can give again because
// a key exists, one that is asked for although CI uses the key, and a key that hides the holder.
#[tokio::test]
async fn a_ci_access_beside_a_key() {
    let world = World::new().await;
    let ci_access = |steps: &JsonSetupSteps| {
        names(steps)
            .contains(&CiAccess)
            .then(|| (shown(steps, CiAccess), steps.ci.reason))
    };
    let waits = |time, reason| Some((Shown::new(Person, time), Some(reason)));

    world.approve(Some(WIDGETS_URL));
    world.wait(60);
    let key = world.setup_key().await;
    world.wait(60);
    let access = world.give(WIDGETS);
    let replaced = Shown::new(Done, 60).why(Replaced);
    let steps = world.steps().await;
    assert_eq!(shown(&steps, Key), replaced);
    assert_eq!(ci_access(&steps), None);

    // The key stays done however the access ends, and the access can be given again
    world.link(WIDGETS);
    world.disconnect(LinkedRepositoryReason::Suspended);
    let steps = world.steps().await;
    assert_eq!(shown(&steps, Key), replaced);
    assert_eq!(ci_access(&steps), waits(60, SetupCiReason::Suspended));
    world.unlink();
    world.wait(60);
    world.end_access(access, CiAccessEnd::Removed);
    let steps = world.steps().await;
    assert_eq!(shown(&steps, Key), replaced);
    assert_eq!(ci_access(&steps), waits(60, SetupCiReason::Removed));
    let access = world.give(WIDGETS);
    assert_eq!(ci_access(&world.steps().await), None);
    world.wait(7 * DAY);
    let steps = world.steps().await;
    assert_eq!(shown(&steps, Key), replaced);
    assert_eq!(ci_access(&steps), waits(60, SetupCiReason::Unused));

    // A key that was used, and then an access that was
    world.report(Sent::base(By::Key(key.id)));
    let used = 7 * DAY + 180;
    assert_eq!(ci_access(&world.steps().await), None, "CI uses the key");
    world.wait(60);
    world.exchange(access);
    world.end_access(access, CiAccessEnd::Removed);
    let steps = world.steps().await;
    assert_eq!(shown(&steps, Key), Shown::new(Done, used));
    assert_eq!(ci_access(&steps), waits(used, SetupCiReason::Removed));
    world.wait(60);
    world.report(Sent::base(By::Key(key.id)));
    assert_eq!(
        ci_access(&world.steps().await),
        None,
        "CI uses the key again"
    );
    // The access that was given after the last use of the key, and no job used
    world.wait(60);
    let access = world.give(WIDGETS);
    world.end_access(access, CiAccessEnd::Removed);
    let steps = world.steps().await;
    assert_eq!(ci_access(&steps), waits(used, SetupCiReason::Removed));

    // A key from after the access that ended waits for its first use
    world.restart(Some(WIDGETS_URL));
    let access = world.give(WIDGETS);
    world.wait(60);
    world.end_access(access, CiAccessEnd::Removed);
    world.wait(60);
    world.setup_key().await;
    let steps = world.steps().await;
    assert_eq!(shown(&steps, Key), Shown::new(Active, 120).why(Created));
    assert_eq!(ci_access(&steps), waits(0, SetupCiReason::Removed));

    // The change of the repository comes first, whatever key CI has
    world.restart(Some(OLD_URL));
    world.link(OLD);
    world.approve_waiting();
    let key = world.setup_key().await;
    world.report(Sent::base(By::Key(key.id)));
    let steps = world.steps().await;
    assert_eq!(shown(&steps, Key), Shown::new(Done, 0));
    assert_eq!(ci_access(&steps), waits(0, SetupCiReason::OtherRepository));
}

// Kills a second place that asks for the app: a link that waits for a suspended app, while CI has
// the key.
#[tokio::test]
async fn a_suspended_link_beside_a_used_key_waits_alone() {
    let world = World::new().await;
    for has_old_access in [false, true] {
        world.restart(Some(WIDGETS_URL));
        if has_old_access {
            let access = world.give(WIDGETS);
            world.end_access(access, CiAccessEnd::Removed);
        }
        let key = world.setup_key().await;
        world.wait(60);
        world.report(Sent::base(By::Key(key.id)));
        world.link(WIDGETS);
        world.disconnect(LinkedRepositoryReason::Suspended);

        let steps = world.steps().await;

        assert_eq!(
            names(&steps),
            [
                Approved,
                Key,
                RepositoryLinked,
                Baseline,
                PullRequest,
                Checked
            ],
            "{has_old_access}"
        );
        assert_eq!(
            shown(&steps, RepositoryLinked),
            Shown::new(Waiting, 60).why(Disconnected),
            "{has_old_access}"
        );
    }
}

/// How a run looks in the step that it belongs to, by what the database holds of it.
fn attempts(sent: Sent) -> [(Sent, Option<Shown>); 14] {
    use JobStatus::{Canceled, Claimed, Completed, Pending, Processed, Running, Unknown};

    let is_running = |time| Some(Shown::new(Active, time));
    let failed = |time, code| Some(Shown::new(Failed, time).error(code));
    let no_results = |time| Some(Shown::new(Failed, time).why(NoResults));
    [
        (sent.job(Pending), is_running(0)),
        (sent.job(Claimed), is_running(0)),
        (sent.job(Running), is_running(STARTED)),
        (sent.job(Unknown), is_running(STARTED)),
        // Its results are not in yet, or not all of them
        (sent.job(Completed), is_running(STARTED)),
        (
            Sent {
                has_metric: true,
                ..sent.job(Completed)
            },
            is_running(STARTED),
        ),
        (sent.job(JobStatus::Failed), failed(COMPLETED, "job_failed")),
        (sent.job(Canceled), failed(COMPLETED, "job_canceled")),
        (
            sent.job(Processed).ended(Some(ParseOutcome::Empty)),
            no_results(COMPLETED),
        ),
        (sent.ended(None), is_running(0)),
        (
            sent.ended(Some(ParseOutcome::Failed)),
            failed(0, "adapter_failed"),
        ),
        (sent.ended(Some(ParseOutcome::Empty)), no_results(0)),
        // Its measure filter kept nothing
        (sent.ended(Some(ParseOutcome::Parsed)), no_results(0)),
        (sent, None),
    ]
}

// Kills each row of the baseline's states: a run that is done before all of its results are in, a
// failure with no code or a wrong time, a run with no result that reads as a success, and a
// baseline that is taken from the newest run and not from the stored one.
#[tokio::test]
async fn a_baseline_shows_the_newest_run_until_it_is_reached() {
    let world = World::new().await;
    for (sent, expected) in attempts(Sent::base(world.leader())) {
        world.restart(Some(WIDGETS_URL));
        // A second approval moves the approval, and not the start
        world.wait(60);
        world.change(|setup| QueryProjectSetup {
            approved: at(NOW + 60),
            ..setup
        });
        let not_reached = Shown::new(Active, 0);
        assert_eq!(world.step(Baseline).await, not_reached, "no run");
        world.wait(-60);
        let report = world.report(sent);
        let expected = expected.map_or(not_reached, |shown| shown.run(report));
        assert_eq!(world.step(Baseline).await, expected, "{sent:?}");
        // The baseline is what counts from then on, and not the newest run
        world.wait(60);
        world.reach_baseline(Some(report));
        world.wait(60);
        world.report(sent);
        let reached = Shown::new(Done, 60);
        let with_run = reached.clone().run(report);
        assert_eq!(world.step(Baseline).await, with_run, "{sent:?}");
        world.delete(report);
        assert_eq!(world.step(Baseline).await, reached, "{sent:?}");
    }

    // Checked needs no baseline
    world.restart(Some(WIDGETS_URL));
    world.wait(60);
    let report = world.report(Sent::pull_request(world.leader()));
    world.wait(60);
    world.reach_checked(Some(report));
    assert_eq!(world.step(Baseline).await, Shown::new(Done, 120));
}

// Kills a step that hides why its job failed or was canceled, from a member too, one that tells it
// only of the baseline, and a code of a later version that fails the page.
#[tokio::test]
async fn a_job_that_ended_badly_has_its_code() {
    let world = World::new().await;
    let runs = [
        (Sent::base(world.leader()), Baseline),
        (Sent::pull_request(world.leader()), PullRequest),
    ];
    for ((sent, step), (status, other)) in runs.into_iter().flat_map(|run| {
        [
            (run, (JobStatus::Failed, "job_failed")),
            (run, (JobStatus::Canceled, "job_canceled")),
        ]
    }) {
        world.restart(Some(WIDGETS_URL));
        let report = world.report(sent.job(status));
        for (stored, code) in [
            (0, "image_pull_refused"),
            (1, "job_timeout"),
            (1_000, other),
        ] {
            world.set_code(report, stored);
            for user in [&world.leader, &world.viewer] {
                let expected = Shown::new(Failed, COMPLETED).error(code).run(report);
                assert_eq!(shown(&world.steps_as(user).await, step), expected);
            }
        }
    }
}

// Kills a limit that goes with the next run, one that a job reached which ended for another reason or
// before the setup started again, one of an older run, one that a member sees, and one that stays
// when the setup is done.
#[tokio::test]
async fn a_run_out_of_time_says_how_long_it_had() {
    let world = World::new().await;
    let limit = async || {
        let JsonSetupLimit { version, timeout } = world.steps().await.limit?;
        Some((version, u32::from(timeout)))
    };
    for (first, second) in [
        (JobStatus::Failed, JobStatus::Canceled),
        (JobStatus::Canceled, JobStatus::Failed),
    ] {
        world.restart(Some(WIDGETS_URL));
        assert_eq!(limit().await, None);
        world.wait(60);
        let base = Sent::base(world.leader());
        let report = world.report(base.job(first));
        assert_eq!(limit().await, None, "it had time left");
        world.set_code(report, 0);
        assert_eq!(limit().await, None, "its image was refused");
        world.run_out_of_time(report, 300);
        let base_limit = Some((world.version(report), 300));
        assert_eq!(limit().await, base_limit);
        assert_eq!(world.steps_as(&world.viewer).await.limit, None);

        // A shorter run lands, and others fail with time left
        world.wait(60);
        world.reach_baseline(Some(world.report(base.job(JobStatus::Processed))));
        let pull_request = Sent::pull_request(world.leader());
        for _ in 0..3 {
            world.report(pull_request.job(first));
            world.report(pull_request.job(second));
        }
        assert_eq!(limit().await, base_limit);

        // Of 2 that come in the same second, the later one is the newest
        world.run_out_of_time(world.report(base.job(first)), 400);
        let report = world.report(pull_request.job(second));
        world.run_out_of_time(report, 600);
        assert_eq!(limit().await, Some((world.version(report), 600)));
        assert_ne!(base_limit, limit().await);

        world.wait(60);
        world.progress(|progress| SetupProgress {
            started: world.clock.now(),
            ..progress
        });
        assert_eq!(limit().await, None, "it is from before the new start");
        let report = world.report(pull_request.job(first));
        world.run_out_of_time(report, 700);
        assert_eq!(limit().await, Some((world.version(report), 700)));
        world.reach_checked(None);
        assert_eq!(limit().await, None);
    }
}

// Kills a limit that is looked for among the oldest jobs, among fewer than the newest 64, and among
// all of them.
#[tokio::test]
async fn a_limit_is_found_after_many_other_failures() {
    let world = World::new().await;
    world.approve(Some(WIDGETS_URL));
    let failed = Sent::base(world.leader()).job(JobStatus::Failed);
    for _ in 0..64 {
        world.report(failed);
    }
    assert_eq!(world.steps().await.limit, None);
    world.run_out_of_time(world.report(failed), 300);
    for _ in 1..64 {
        world.report(failed);
    }
    assert!(world.steps().await.limit.is_some());
    world.report(failed);
    assert_eq!(world.steps().await.limit, None);
}

// Kills a limit of another project that is set up from the same repository, as in a monorepo.
#[tokio::test]
async fn a_limit_is_of_the_project_itself() {
    let mut world = World::new().await;
    let other = world
        .server
        .create_project(&world.leader, &world.org, "Other Project")
        .await;
    let failed = Sent::base(world.leader()).job(JobStatus::Failed);
    let own = std::mem::replace(&mut world.project, other);
    world.approve(Some(WIDGETS_URL));
    world.run_out_of_time(world.report(failed), 300);
    assert!(world.steps().await.limit.is_some());

    world.project = own;
    world.approve(Some(WIDGETS_URL));
    assert_eq!(world.steps().await.limit, None);
    world.report(failed);
    assert_eq!(world.steps().await.limit, None);
}

// Kills a limit that a later job of the repository which holds the project hides.
#[tokio::test]
async fn a_limit_is_found_behind_those_of_the_holder() {
    let world = World::new().await;
    world.approve(Some(OLD_URL));
    let old = world.give(OLD);
    world.approve_waiting();
    let own = world.report(
        Sent::base(world.leader())
            .of(WIDGETS_URL)
            .job(JobStatus::Failed),
    );
    world.run_out_of_time(own, 300);
    world.wait(60);
    for status in [JobStatus::Failed, JobStatus::Canceled] {
        let other = world.report(Sent::pull_request(By::Access(old)).job(status));
        world.run_out_of_time(other, 600);
    }
    let limit = JsonSetupLimit {
        version: world.version(own),
        timeout: 300u32.try_into().expect("Invalid timeout"),
    };
    assert_eq!(world.steps().await.limit, Some(limit));
}

// Kills a base run of the setup pull request that nobody recognizes, and one that counts for the
// pull request.
#[tokio::test]
async fn a_baseline_can_come_with_the_pull_request() {
    let world = World::new().await;
    world.approve(Some(WIDGETS_URL));
    world.wait(60);
    let base = Sent {
        number: Some(7),
        ..Sent::base(world.leader())
    };
    let report = world.report(base.job(JobStatus::Running));
    let steps = world.steps().await;
    let running = Shown::new(Active, 60 + STARTED).run(report);
    assert_eq!(shown(&steps, Baseline), running.why(InPullRequest));
    assert_eq!(shown(&steps, PullRequest), Shown::new(Todo, None));

    // The pull request has come, and its base run has not
    world.restart(Some(WIDGETS_URL));
    world.wait(60);
    world.report(Sent::pull_request(world.leader()));
    // Since the key was done, with the credential of that run
    let waits = Shown::new(Active, 60).why(InPullRequest);
    assert_eq!(world.step(Baseline).await, waits);
}

// Kills each row of the pull request's states, an older run that hides the newest one, a run of
// another branch that counts for one, and a step that waits for nothing in a fork.
#[tokio::test]
async fn a_pull_request_shows_its_newest_run_until_it_is_compared() {
    let world = World::new().await;
    for (sent, expected) in attempts(Sent::pull_request(world.leader())) {
        world.restart(Some(WIDGETS_URL));
        world.report(Sent {
            number: None,
            ..Sent::pull_request(world.leader())
        });
        assert_eq!(world.step(PullRequest).await, Shown::new(Todo, None));
        world.wait(-30);
        // An older run says nothing beside the newest one
        world.progress(|progress| SetupProgress {
            started: at(NOW - 60),
            ..progress
        });
        world.report(Sent::pull_request(world.leader()));
        world.wait(30);
        let report = world.report(sent);

        let shown = world.step(PullRequest).await;

        let expected = expected.unwrap_or(Shown::new(Done, 0)).run(report);
        assert_eq!(shown, expected, "{sent:?}");
        world.wait(60);
        world.reach_checked(Some(report));
        let compared = Shown::new(Done, 0).run(report);
        assert_eq!(world.step(PullRequest).await, compared, "{sent:?}");
        world.delete(report);
        assert_eq!(
            world.step(PullRequest).await,
            Shown::new(Done, 60),
            "{sent:?}"
        );
    }

    world.restart(Some(WIDGETS_URL));
    let processed = world.report(Sent::pull_request(world.leader()).job(JobStatus::Processed));
    let done = Shown::new(Done, COMPLETED).run(processed);
    assert_eq!(world.step(PullRequest).await, done);
    world.restart(Some(WIDGETS_URL));
    world.wait(60);
    world.reach_baseline(None);
    assert_eq!(world.step(PullRequest).await, Shown::new(Active, 60));
    world.change(|setup| QueryProjectSetup {
        push: Some(false),
        ..setup
    });
    let from_fork = Shown::new(Waiting, 60).why(FromFork);
    assert_eq!(world.step(PullRequest).await, from_fork);
    world.progress(|progress| SetupProgress {
        baseline: None,
        ..progress
    });
    let from_fork = Shown::new(Waiting, 0).why(FromFork);
    assert_eq!(world.step(PullRequest).await, from_fork, "no baseline yet");
}

// Kills a pull request that ran and was not compared, and of which nobody learns, and a fork that
// waits for something else than its merge.
#[tokio::test]
async fn checked_says_why_it_waits() {
    let world = World::new().await;
    world.approve(Some(WIDGETS_URL));
    assert_eq!(world.step(Checked).await, Shown::new(Todo, None));
    world.change(|setup| QueryProjectSetup {
        push: Some(false),
        ..setup
    });
    let after_merge = Shown::new(Waiting, 0).why(AfterMerge);
    assert_eq!(world.step(Checked).await, after_merge);
    world.wait(60);
    let report = world.report(Sent::pull_request(world.leader()));
    let not_compared = Shown::new(Active, 60).why(NotCompared);
    assert_eq!(world.step(Checked).await, not_compared);
    world.wait(60);
    world.reach_checked(Some(report));
    let steps = world.steps().await;
    assert_eq!(shown(&steps, Checked), Shown::new(Done, 120).run(report));
    assert_eq!(steps.checked, Some(at(NOW + 120)));
}

// Kills a refusal that no step shows, one of the wrong step, one that is over, one that hides a run
// that came after it or that has not ended, and a failure after Checked.
#[tokio::test]
async fn the_newest_refusal_fails_its_step() {
    use SetupRequest::{Exchange, Push, Run};

    const CODE: &str = "ci_event_refused";
    let world = World::new().await;
    let failed = |time| Shown::new(Failed, time).error(CODE);
    for (request, baseline, pull_request) in [
        (Run, true, false),
        (Push, true, false),
        (Exchange, false, true),
    ] {
        world.restart(Some(WIDGETS_URL));
        world.wait(60);
        world.refuse(request, CODE);
        let steps = world.steps().await;
        let shows = |name| shown(&steps, name) == failed(60);
        assert_eq!(shows(Baseline), baseline, "{request:?}");
        assert_eq!(shows(PullRequest), pull_request, "{request:?}");

        // Once the baseline is there, every request is of the pull request
        world.reach_baseline(None);
        let steps = world.steps().await;
        assert_eq!(shown(&steps, Baseline), Shown::new(Done, 60), "{request:?}");
        assert_eq!(shown(&steps, PullRequest), failed(60), "{request:?}");
        assert_eq!(shown(&steps, Checked), Shown::new(Todo, None));

        // A run that came with it does not end it, and a newer one does, on either branch
        world.report(Sent::pull_request(world.leader()));
        assert_eq!(world.step(PullRequest).await, failed(60), "{request:?}");
        world.wait(60);
        world.report(Sent::base(world.leader()));
        let step = world.step(PullRequest).await;
        assert_eq!(step.state, Done, "{request:?}");

        // A later one fails the run that was done
        world.wait(60);
        world.refuse(request, CODE);
        assert_eq!(world.step(PullRequest).await, failed(180), "{request:?}");
        // An exchange that worked says nothing of a run or a push
        let access = world.give(WIDGETS);
        world.exchange(access);
        assert_eq!(world.step(PullRequest).await, failed(180), "{request:?}");
        world.wait(60);
        world.exchange(access);
        let is_over = world.step(PullRequest).await.state == Done;
        assert_eq!(is_over, request == Exchange, "{request:?}");

        world.reach_checked(None);
        let steps = world.steps().await;
        assert!(
            steps
                .steps
                .iter()
                .all(|step| step.state == Done || step.step == RepositoryLinked),
            "{request:?}"
        );
    }

    // The access of another repository ends none of the setup's refusals
    world.restart(Some(OLD_URL));
    let access = world.give(OLD);
    world.approve_waiting();
    world.refuse(Exchange, CODE);
    world.wait(60);
    world.exchange(access);
    assert_eq!(world.step(PullRequest).await, failed(0));

    // A run that has not ended is what the person waits for, and one that failed is not
    world.restart(Some(WIDGETS_URL));
    let report = world.report(Sent::base(world.leader()).job(JobStatus::Running));
    world.wait(60);
    world.refuse(Run, CODE);
    let running = Shown::new(Active, STARTED).run(report);
    assert_eq!(world.step(Baseline).await, running);
    world.set_job(report, JobStatus::Failed);
    assert_eq!(world.step(Baseline).await, failed(60));
}

// Kills a job that is done while its later iterations still run, and one that stays done once they
// have failed and its results are gone.
#[tokio::test]
async fn a_job_in_part_is_never_done() {
    let world = World::new().await;
    world.approve(Some(WIDGETS_URL));
    let base = world.report(Sent::base(world.leader()).job(JobStatus::Completed));
    let pull_request = world.report(Sent::pull_request(world.leader()).job(JobStatus::Completed));
    let states = async || {
        let steps = world.steps().await;
        [Baseline, PullRequest, Checked].map(|name| shown(&steps, name).state)
    };
    assert_eq!(states().await, [Active, Active, Todo]);
    for report in [base, pull_request] {
        world.measure(report);
    }
    assert_eq!(states().await, [Active, Active, Todo]);
    for report in [base, pull_request] {
        world.set_job(report, JobStatus::Failed);
    }
    assert_eq!(states().await, [Failed, Failed, Todo]);
    for report in [base, pull_request] {
        world.clear(report);
    }
    assert_eq!(states().await, [Failed, Failed, Todo]);
}

// Kills a base branch that is guessed from a number or from the newest run, when the approval named
// none and every report of the setup pull request has a number.
#[tokio::test]
async fn an_unknown_base_branch_is_the_one_with_no_start_point() {
    let world = World::new().await;
    world.approve(Some(WIDGETS_URL));
    world.change(|setup| QueryProjectSetup {
        default_branch: None,
        ..setup
    });
    let base = Sent {
        number: Some(7),
        ..Sent::base(world.leader())
    };
    let base = world.report(base.job(JobStatus::Running));
    let pull_request = world.report(Sent::pull_request(world.leader()).job(JobStatus::Running));

    let steps = world.steps().await;

    assert_eq!(steps.default_branch, None);
    let running = |report| Shown::new(Active, STARTED).run(report);
    assert_eq!(shown(&steps, Baseline), running(base).why(InPullRequest));
    assert_eq!(shown(&steps, PullRequest), running(pull_request));
}

// Kills a base run that a new head of the branch hides, or one that is none because its branch started
// from another one.
#[tokio::test]
async fn a_new_head_hides_no_run() {
    let world = World::new().await;
    world.approve(Some(WIDGETS_URL));
    let report = world.report(Sent::base(world.leader()).job(JobStatus::Failed));
    let branch = schema::branch::table
        .select(schema::branch::id)
        .first(&mut world.server.db_conn())
        .expect("No branch");
    world.new_head(branch, None);
    let failed = Shown::new(Failed, COMPLETED).error("job_failed");
    assert_eq!(world.step(Baseline).await, failed.clone().run(report));

    world.restart(Some(WIDGETS_URL));
    let report = world.report(Sent {
        start_point: Some("trunk"),
        ..Sent::base(world.leader()).job(JobStatus::Failed)
    });
    assert_eq!(world.step(Baseline).await, failed.run(report));
}

// Kills a run, an exchange, or a job of the repository that holds the project and that says
// anything of the setup, also once the setup's own repository has taken its place.
#[tokio::test]
async fn the_holder_changes_nothing() {
    let world = World::new().await;
    world.approve(Some(OLD_URL));
    let old = world.give(OLD);
    world.approve_waiting();
    let without = world.read_as(&world.leader).await;
    let reports = async || {
        for sent in [
            Sent::base(By::Access(old)),
            Sent::pull_request(By::Access(old)),
            Sent::base(By::Access(old)).job(JobStatus::Failed),
            Sent::base(By::Access(old)).job(JobStatus::Running),
            Sent::base(By::User(world.user_id(&world.viewer))).of(OLD_URL),
            // It says nothing of its repository, and it is not the person who approved the setup
            Sent::base(By::User(world.user_id(&world.viewer))),
            Sent::pull_request(world.leader()).of(OLD_URL),
        ] {
            let report = world.report(sent);
            world.run_out_of_time(report, 300);
        }
        world.exchange(old);
    };
    world.wait(60);
    reports().await;
    world.wait(-60);
    assert_eq!(world.read_as(&world.leader).await, without);

    // The change of the repository, as the grant in Connections writes it
    world.wait(120);
    world.give(WIDGETS);
    world.change(|setup| QueryProjectSetup {
        repository: Some(WIDGETS_URL.parse::<RepositoryUrl>().expect("Invalid").key()),
        repository_url: Some(WIDGETS_URL.parse().expect("Invalid repository")),
        repository_id: Some(1u64.try_into().expect("Invalid ID")),
        wanted: None,
        ..setup
    });
    // A run of the holder with no repository cannot be told from one of the setup's own any more
    let nameless = schema::report::table
        .filter(schema::report::repository.is_null())
        .filter(schema::report::ci_access_id.is_null());
    diesel::delete(nameless)
        .execute(&mut world.server.db_conn())
        .expect("Failed to delete the runs");
    let steps = world.steps().await;
    assert_eq!(shown(&steps, Baseline), Shown::new(Active, 0));
    assert_eq!(shown(&steps, PullRequest), Shown::new(Todo, None));
    assert_eq!(steps.limit, None);
    assert_eq!(steps.last_request, at(NOW + 120), "the grant");

    // Its own runs count, and are found behind those of the holder
    let report = world.report(
        Sent::base(world.leader())
            .of(WIDGETS_URL)
            .job(JobStatus::Failed),
    );
    world.wait(60);
    for _ in 0..3 {
        world.report(Sent::base(By::Access(old)));
    }
    let failed = Shown::new(Failed, 120 + COMPLETED).error("job_failed");
    assert_eq!(world.step(Baseline).await, failed.run(report));
}

// Kills a baseline that many later reports of the holder hide, and a read of all of a project's
// reports.
#[tokio::test]
async fn a_busy_holder_hides_no_step_that_is_done() {
    let world = World::new().await;
    world.approve(Some(WIDGETS_URL));
    let base = world.report(Sent::base(world.leader()).of(WIDGETS_URL));
    world.reach_baseline(Some(base));
    world.wait(1);
    let holder = world.report(Sent::base(world.leader()).of(OLD_URL));
    let copy = |count: u32| {
        diesel::sql_query(format!(
            "WITH RECURSIVE number(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM number WHERE n < {count})
            INSERT INTO report (uuid, user_id, repository, project_id, head_id, version_id,
                testbed_id, adapter, parse_outcome, start_time, end_time, created)
            SELECT lower(hex(randomblob(4))) || '-0000-4000-8000-' || lower(hex(randomblob(6))),
                user_id, repository, project_id, head_id, version_id, testbed_id, adapter,
                parse_outcome, start_time, end_time, created
            FROM report, number WHERE uuid = '{}'",
            holder.uuid
        ))
        .execute(&mut world.server.db_conn())
        .expect("Failed to copy the report");
    };
    copy(1022);
    let pull_request = world.report(Sent::pull_request(world.leader()).of(WIDGETS_URL));
    copy(1);
    assert_eq!(world.step(Baseline).await, Shown::new(Done, 0).run(base));
    let done = Shown::new(Done, 1).run(pull_request);
    assert_eq!(world.step(PullRequest).await, done);
    copy(1100);
    assert_eq!(world.step(Baseline).await, Shown::new(Done, 0).run(base));
    // What the bound costs: a run with so many newer reports is not found
    assert_eq!(world.step(PullRequest).await, Shown::new(Active, 0));
}

// Kills a run that did not reach the baseline when it was written and reads as one that failed, or
// as the baseline.
#[tokio::test]
async fn a_base_run_that_reached_nothing_is_not_shown() {
    let world = World::new().await;
    world.approve(Some(WIDGETS_URL));
    world.wait(60);
    // The run of a branch that a later approval names as the default one
    world
        .run(
            &world.leader.token,
            &Run {
                branch: "trunk",
                ..Run::base()
            },
        )
        .await;
    world.change(|setup| QueryProjectSetup {
        default_branch: Some("trunk".parse().expect("Invalid branch")),
        ..setup
    });
    assert_eq!(world.step(Baseline).await, Shown::new(Active, 0));
    world
        .run(
            &world.leader.token,
            &Run {
                branch: "trunk",
                ..Run::base()
            },
        )
        .await;
    let report = world.newest_report();
    assert_eq!(world.step(Baseline).await, Shown::new(Done, 62).run(report));
}

// The runs of the CLI, from the first one to Checked. Kills a step that the last write of a report
// does not reach, alerts that nobody counts or that a person has dismissed, and a boundary that not
// every threshold shares.
#[tokio::test]
async fn the_runs_of_the_cli_reach_each_step() {
    let world = World::new().await;
    let token = &world.leader.token;
    for (models, boundary) in [
        (json!([model("latency", "percentage", 0.05)]), Some(0.05)),
        (
            json!([
                model("latency", "percentage", 0.05),
                model("size", "percentage", 0.05)
            ]),
            Some(0.05),
        ),
        (
            json!([
                model("latency", "percentage", 0.05),
                model("size", "percentage", 0.1)
            ]),
            None,
        ),
        (
            json!([
                model("latency", "percentage", 0.05),
                model("size", "static", 0.05)
            ]),
            None,
        ),
        (
            json!([{
                "measure": "latency",
                "metric": "value",
                "model": { "test": "percentage", "lower_boundary": 0.1, "upper_boundary": 0.05 },
            }]),
            None,
        ),
    ] {
        world.restart(Some(WIDGETS_URL));
        world.run(token, &Run::base()).await;
        let base = world.newest_report();
        let steps = world.steps().await;
        assert_eq!(shown(&steps, Baseline), Shown::new(Done, 1).run(base));
        assert_eq!(shown(&steps, PullRequest), Shown::new(Active, 1));
        // The thresholds of another testbed and of another branch say nothing of the pull request
        let other = Run {
            pull_request: None,
            models: json!([model("latency", "static", 1000.0)]),
            ..Run::pull_request(1.0)
        };
        for other in [
            Run {
                testbed: "other",
                ..other.clone()
            },
            Run {
                branch: "other",
                ..other
            },
        ] {
            world.run(token, &other).await;
        }
        world
            .run(
                token,
                &Run {
                    models: models.clone(),
                    ..Run::pull_request(110.0)
                },
            )
            .await;
        let compared = world.newest_report();
        let steps = world.steps().await;
        assert_eq!(
            shown(&steps, PullRequest),
            Shown::new(Done, 4).run(compared)
        );
        assert_eq!(shown(&steps, Checked), Shown::new(Done, 4).run(compared));
        let run = |steps: &JsonSetupSteps| find(steps, Checked).run.clone().expect("No run");
        assert_eq!(run(&steps).alerts, Some(1), "{models}");
        assert_eq!(run(&steps).boundary.map(f64::from), boundary, "{models}");
        let is_shared = models.as_array().is_some_and(|models| models.len() > 1);
        if is_shared && boundary.is_some() {
            // The newest threshold of the pull request's branch has no model any more
            let conn = &mut world.server.db_conn();
            conn.batch_execute(
                "UPDATE threshold SET model_id = NULL WHERE id = (SELECT max(id) FROM threshold)",
            )
            .expect("Failed to take the model");
            assert_eq!(run(&world.steps().await).boundary, None);
        }
        for name in [Baseline, PullRequest] {
            let run = find(&steps, name).run.as_ref().expect("No run");
            assert_eq!((run.alerts, run.boundary), (None, None), "{name:?}");
        }
        diesel::update(schema::alert::table)
            .set(schema::alert::status.eq(AlertStatus::Dismissed))
            .execute(&mut world.server.db_conn())
            .expect("Failed to dismiss the alert");
        assert_eq!(run(&world.steps().await).alerts, Some(0), "{models}");
    }
}

// Kills a run with no result that reads as a success or as an error that has no page, results that
// do not parse and of which nobody learns, also after an older refusal, and a run whose first
// iteration is there and that counts for nothing.
#[tokio::test]
async fn a_run_with_no_result_fails_its_step() {
    let world = World::new().await;
    let token = &world.leader.token;
    let empty = json!({ "bench": [] }).to_string();
    let no_measure = json!({ "bench": [{ "measures": {} }] }).to_string();
    for (case, output, measures) in [
        ("no benchmark", empty, vec![]),
        ("no measure", no_measure, vec![]),
        ("a filter", results(1.0), vec!["throughput"]),
    ] {
        world.restart(Some(WIDGETS_URL));
        for (name, run) in [
            (Baseline, Run::base()),
            (PullRequest, Run::pull_request(1.0)),
        ] {
            let run = Run {
                results: vec![output.clone()],
                measures: measures.clone(),
                ..run
            };
            world.run(token, &run).await;
            let report = world.newest_report();
            let time = report.created.timestamp() - NOW;
            let no_results = Shown::new(Failed, time).why(NoResults).run(report);
            assert_eq!(world.step(name).await, no_results, "{case}");
        }
    }

    world.restart(Some(WIDGETS_URL));
    world.refuse(SetupRequest::Run, "branch_not_found");
    for (name, run) in [
        (Baseline, Run::base()),
        (PullRequest, Run::pull_request(1.0)),
    ] {
        let run = Run {
            results: vec!["not json".to_owned()],
            ..run
        };
        let (status, body) = world.send(token, &run).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        let report = world.newest_report();
        let time = report.created.timestamp() - NOW;
        let failed = Shown::new(Failed, time).error("adapter_failed").run(report);
        assert_eq!(world.step(name).await, failed);
    }

    // The first iteration is there, and the second one could not be written
    world.restart(Some(WIDGETS_URL));
    let halves = |run| Run {
        results: vec![results(100.0), results(100.0)],
        ..run
    };
    diesel::sql_query(FAIL_SECOND)
        .execute(&mut world.server.db_conn())
        .expect("Failed to break the write");
    let (status, _) = world.send(token, &halves(Run::base())).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    let base = world.newest_report();
    let steps = world.steps().await;
    assert_eq!(shown(&steps, Baseline), Shown::new(Done, 1).run(base));
    assert_eq!(shown(&steps, PullRequest), Shown::new(Active, 1));
    let (status, _) = world.send(token, &halves(Run::pull_request(100.0))).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    let pull_request = world.newest_report();
    let steps = world.steps().await;
    // Its report does not say that it is whole, so the step still waits for one that is
    assert_eq!(
        shown(&steps, PullRequest),
        Shown::new(Active, 2).run(pull_request)
    );
    assert_eq!(shown(&steps, Checked).state, Todo);
}

const FAIL_SECOND: &str = "CREATE TRIGGER fail_second BEFORE INSERT ON report_benchmark \
    WHEN NEW.iteration = 1 BEGIN SELECT RAISE(ABORT, 'injected'); END";

// Kills a setup that has the name of its approval beside a repository that has a new one, a run or
// a link that no longer counts for it, a name that comes from a link to a mirror, and one of the
// holder.
#[tokio::test]
async fn a_repository_has_its_name_of_today() {
    let world = World::new().await;
    let renamed = "https://github.com/acme/renamed";
    let repository = async || {
        let steps = world.steps().await;
        steps.repository.expect("No repository").to_string()
    };
    for has_link in [true, false] {
        world.restart(Some(WIDGETS_URL));
        if has_link {
            world.link(WIDGETS);
        } else {
            let access = world.give(WIDGETS);
            world.exchange(access);
        }
        assert_eq!(repository().await, WIDGETS_URL, "{has_link}");
        world.wait(60);
        // A mint has the new name, or a job
        if has_link {
            let conn = &mut world.server.db_conn();
            let link = QueryLinkedRepository::get(conn, world.stored().project_id)
                .expect("Failed to read the link")
                .expect("No link");
            let host = world.server.context().github_actions.host();
            link.write_full_name(conn, host, &"acme/renamed".parse().expect("Invalid name"))
                .expect("Failed to write the name");
        } else {
            world.change(|setup| QueryProjectSetup {
                repository_url: Some(renamed.parse().expect("Invalid repository")),
                ..setup
            });
        }
        assert_eq!(repository().await, renamed, "{has_link}");
        for url in [WIDGETS_URL, renamed] {
            world.wait(60);
            let report = world.report(Sent::pull_request(world.leader()).of(url));
            let steps = world.steps().await;
            let step = shown(&steps, PullRequest);
            assert_eq!((step.state, step.run), (Done, Some(report.uuid)), "{url}");
            let run = find(&steps, PullRequest).run.as_ref().expect("No run");
            let page = run.url.as_ref().map(ToString::to_string);
            assert_eq!(page, Some(format!("{renamed}/pull/7")), "{url}");
        }
    }

    world.restart(Some(GITLAB_URL));
    world.link(RENAMED);
    assert_eq!(repository().await, GITLAB_URL);
    // The repository that waits is the one that the person approved last, on any host
    for url in [WIDGETS_URL, GITLAB_URL] {
        world.approve(Some(OLD_URL));
        world.link(OLD);
        world.change(|setup| QueryProjectSetup {
            wanted: Some(StoredJson(SetupWanted {
                default_branch: Some("trunk".parse().expect("Invalid branch")),
                push: Some(false),
                ..wanted(url, None)
            })),
            ..setup
        });
        let steps = world.steps().await;
        assert_eq!(steps.repository, steps.wanted, "{url}");
        assert_eq!(repository().await, url);
        assert_eq!(steps.push, Some(false), "{url}");
        let branch = steps.default_branch.map(|branch| branch.to_string());
        assert_eq!(branch.as_deref(), Some("trunk"), "{url}");
    }
}

// Kills a link to a repository that a run claims to be, one in the form of another provider, and
// one of a host that nobody knows.
#[tokio::test]
async fn a_pull_request_is_linked_in_the_setups_own_repository() {
    let world = World::new().await;
    for (own, named, expected) in [
        (
            WIDGETS_URL,
            None,
            Some("https://github.com/acme/widgets/pull/7"),
        ),
        (
            WIDGETS_URL,
            Some("https://github.com/Acme/Widgets"),
            Some("https://github.com/acme/widgets/pull/7"),
        ),
        (WIDGETS_URL, Some(OLD_URL), None),
        (
            WIDGETS_URL,
            Some("https://evil.example.com/acme/widgets"),
            None,
        ),
        (WIDGETS_URL, Some("javascript:alert(1)"), None),
        (
            GITLAB_URL,
            Some("https://gitlab.acme.dev:8443/acme/widgets"),
            Some("https://gitlab.acme.dev/acme/widgets/-/merge_requests/7"),
        ),
        (OTHER_URL, None, None),
        (OTHER_URL, Some(OTHER_URL), None),
    ] {
        world.restart(Some(own));
        // A job of the own repository, which can say anything of itself
        let by = if own == WIDGETS_URL {
            By::Access(world.give(WIDGETS))
        } else {
            world.leader()
        };
        let sent = Sent {
            repository: named,
            ..Sent::pull_request(by)
        };
        world.report(sent);
        let steps = world.steps().await;
        let run = find(&steps, PullRequest).run.as_ref().expect("No run");
        let url = run.url.as_ref().map(ToString::to_string);
        assert_eq!(url.as_deref(), expected, "{own} {named:?}");
        assert_eq!(run.pull_request.map(u64::from), Some(7), "{own} {named:?}");
        assert_eq!(run.branch.to_string(), "feature");
        assert_eq!(
            run.hash.as_ref().map(ToString::to_string).as_deref(),
            Some(HASH)
        );
    }
    world.restart(None);
    world.report(Sent::pull_request(world.leader()).of(WIDGETS_URL));
    let steps = world.steps().await;
    let run = find(&steps, PullRequest).run.as_ref().expect("No run");
    assert_eq!(run.url, None);
}

// Kills a job whose state the page cannot show.
#[tokio::test]
async fn a_run_shows_its_job_until_its_results_are_in() {
    let world = World::new().await;
    for (status, expected) in [
        (JobStatus::Pending, Some(ConsoleJobStatus::Queued)),
        (JobStatus::Running, Some(ConsoleJobStatus::Running)),
        (JobStatus::Failed, Some(ConsoleJobStatus::Failed)),
        (JobStatus::Canceled, Some(ConsoleJobStatus::Canceled)),
        (JobStatus::Processed, None),
    ] {
        world.restart(Some(WIDGETS_URL));
        world.report(Sent::pull_request(world.leader()).job(status));
        let steps = world.steps().await;
        let run = find(&steps, PullRequest).run.as_ref().expect("No run");
        assert_eq!(run.job.map(|job| job.status), expected, "{status}");
    }
}

// Kills an answer that tells a member who cannot manage the project of a refused request, of the
// setup's key, of a change that waits, or of either repository while another one holds the project.
#[tokio::test]
async fn a_member_who_cannot_manage_sees_what_is_theirs() {
    let world = World::new().await;
    world.approve(Some(WIDGETS_URL));
    world.setup_key().await;
    world.give(WIDGETS);
    world.wait(60);
    world.refuse(SetupRequest::Run, "branch_not_found");
    let manager = world.steps().await;
    assert!(manager.key.is_some());
    assert_eq!(manager.change, Some(SetupChange::DropKey));
    let failed = Shown::new(Failed, 60).error("branch_not_found");
    assert_eq!(shown(&manager, Baseline), failed);
    let member = world.steps_as(&world.viewer).await;
    assert_eq!((member.key, member.change), (None, None));
    assert_eq!(shown(&member, Baseline), Shown::new(Active, 0));
    assert_eq!(member.repository, manager.repository);
    assert_eq!(names(&member), names(&manager));
    assert_eq!(member.last_request, manager.last_request);
    // The error of a job is on the page of its run, which they can open
    world.wait(60);
    let report = world.report(Sent::base(world.leader()).job(JobStatus::Failed));
    let failed = Shown::new(Failed, 120 + COMPLETED)
        .error("job_failed")
        .run(report);
    assert_eq!(
        shown(&world.steps_as(&world.viewer).await, Baseline),
        failed
    );

    world.restart(Some(OLD_URL));
    world.link(OLD);
    world.approve_waiting();
    world.report(Sent::pull_request(world.leader()).of(WIDGETS_URL));
    let manager = world.steps().await;
    assert_eq!(manager.repository, manager.wanted);
    assert_eq!(manager.ci.reason, Some(SetupCiReason::OtherRepository));
    let repository = manager.ci.repository.as_ref().map(ToString::to_string);
    assert_eq!(repository.as_deref(), Some("acme/old"));
    let run = find(&manager, PullRequest).run.as_ref().expect("No run");
    assert!(run.url.is_some());
    let (status, body) = world.read_as(&world.viewer).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    for name in ["widgets", "acme", "old"] {
        assert!(!body.contains(name), "{name} in {body}");
    }
    let member = steps(&body);
    assert_eq!(
        (member.ci.access, member.ci.reason),
        (SetupCiAccess::None, None)
    );
    assert_eq!(shown(&member, CiAccess), Shown::new(Person, 0));
}

// Kills a public project that opens the steps to anyone, a private one that says it is there, a key
// of the project or a job that reads them, and a project with no setup that answers with an error.
#[tokio::test]
async fn only_a_user_with_a_role_reads_the_steps() {
    let world = World::new().await;
    let (status, body) = world.read_as(&world.leader).await;
    assert_eq!((status, body.as_str()), (StatusCode::OK, "{}"));

    world.approve(Some(WIDGETS_URL));
    let access = world.give(WIDGETS);
    let key = world.key("CI").await;
    let token = seed_token(&world.server, &world.leader, "CI").token;
    let scopes = "user".parse().expect("Invalid scope");
    let sign_in = seed_cli_grant(
        &world.server,
        &world.leader,
        &scopes,
        None,
        world.clock.now(),
    );
    let path = world.path("/setup/steps");
    let get = |headers| world.answer(Method::GET, &path, headers, None);
    for (visibility, stranger) in [
        (
            Visibility::Public,
            (StatusCode::FORBIDDEN, "permission_denied"),
        ),
        (
            Visibility::Private,
            (StatusCode::NOT_FOUND, "project_not_found"),
        ),
    ] {
        set_visibility(&world.server, &world.project, visibility);
        for user in [&world.leader, &world.viewer, &world.admin] {
            assert_eq!(world.read_as(user).await.0, StatusCode::OK);
        }
        for credential in [
            world.leader.token.as_str(),
            token.as_ref(),
            sign_in.access_token.as_ref(),
        ] {
            assert_eq!(get(bearer(credential)).await.0, StatusCode::OK);
        }
        let (status, body) = world.read_as(&world.stranger).await;
        assert_eq!((status, error_code(&body).as_str()), stranger, "{body}");
        let (status, body) = get(HeaderMap::new()).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{body}");
        for credential in [key.key.clone(), world.ci_token(access)] {
            let (status, body) = get(bearer(&credential)).await;
            assert!(status.is_client_error(), "{body}");
            assert_ne!(status, StatusCode::NOT_FOUND, "{body}");
        }
    }
    let missing = world
        .answer(
            Method::GET,
            "/v0/projects/nobody/setup/steps",
            world.server.fresh_session(&world.stranger),
            None,
        )
        .await;
    let (status, body) = world.read_as(&world.stranger).await;
    assert_eq!(status, missing.0);
    assert_eq!(error_code(&body), error_code(&missing.1));
}

// Kills a request of the setup's agent that nobody notes, and a browser that is taken for one.
#[tokio::test]
async fn only_an_agent_moves_the_last_request() {
    let world = World::new().await;
    world.approve(Some(WIDGETS_URL));
    world.wait(60);
    assert_eq!(world.steps().await.last_request, at(NOW));
    assert_eq!(world.stored().progress.last_request, None);
    let path = world.path("/setup/steps");
    let agent = bearer(&world.leader.token);
    let (_, body) = world.answer(Method::GET, &path, agent, None).await;
    assert_eq!(steps(&body).last_request, at(NOW + 60));
    assert_eq!(world.stored().progress.last_request, Some(at(NOW + 60)));
}

// Kills a request that does not count for the last one, and a use of the holder that does.
#[tokio::test]
async fn the_last_request_is_the_newest_of_all_of_them() {
    let world = World::new().await;
    world.approve(Some(WIDGETS_URL));
    let last_request = async || world.steps().await.last_request.timestamp() - NOW;
    assert_eq!(last_request().await, 0);
    world.wait(60);
    world.progress(|progress| SetupProgress {
        last_request: Some(at(NOW + 60)),
        ..progress
    });
    assert_eq!(last_request().await, 60);
    world.wait(60);
    let base = world.report(Sent::base(world.leader()));
    assert_eq!(last_request().await, 120);
    world.wait(60);
    let compared = world.report(Sent::pull_request(world.leader()));
    assert_eq!(last_request().await, 180);
    // Neither Checked nor the delete of its report takes anything back
    world.reach_checked(Some(compared));
    assert_eq!(last_request().await, 180);
    world.delete(compared);
    world.delete(base);
    assert_eq!(last_request().await, 180, "Checked");
    world.progress(|progress| SetupProgress {
        checked: None,
        checked_report_id: None,
        ..progress
    });
    world.wait(60);
    let access = world.give(WIDGETS);
    assert_eq!(last_request().await, 240, "an access");
    world.wait(60);
    world.exchange(access);
    assert_eq!(last_request().await, 300, "an exchange");
    world.wait(60);
    world.refuse(SetupRequest::Run, "branch_not_found");
    assert_eq!(last_request().await, 360);
    world.wait(60);
    world.change(|setup| QueryProjectSetup {
        approved: at(NOW + 420),
        ..setup
    });
    assert_eq!(last_request().await, 420);
    // A grant takes the refusal, and has a time of its own
    world.wait(60);
    world.refuse(SetupRequest::Run, "branch_not_found");
    assert_eq!(last_request().await, 480);
    world.give(WIDGETS);
    world.progress(|progress| SetupProgress {
        refusal: None,
        ..progress
    });
    assert_eq!(last_request().await, 480, "a grant");
    // A link to another repository starts the setup again, long after its approval
    world.wait(60);
    world.progress(|_| SetupProgress::start(world.clock.now()));
    assert_eq!(last_request().await, 540, "a new start");
    // The end of a job counts, and not only its start
    let report = world.report(Sent::base(world.leader()).job(JobStatus::Running));
    assert_eq!(last_request().await, 540);
    world.set_job(report, JobStatus::Processed);
    assert_eq!(last_request().await, 540 + COMPLETED);
    world.wait(COMPLETED);
    world.reach_checked(Some(report));
    assert_eq!(last_request().await, 540 + COMPLETED, "after Checked");
    // Checked takes away a refusal that is newer than its report
    world.wait(60);
    world.refuse(SetupRequest::Push, "image_too_large");
    world.wait(60);
    world.progress(|progress| SetupProgress {
        refusal: None,
        checked: Some(world.clock.now()),
        ..progress
    });
    assert_eq!(
        last_request().await,
        660 + COMPLETED,
        "Checked after a refusal"
    );
    // As the baseline is, once its report is deleted
    world.progress(|_| SetupProgress::start(at(NOW)));
    world.reach_baseline(None);
    assert_eq!(last_request().await, 660 + COMPLETED, "the baseline");

    world.restart(Some(OLD_URL));
    let access = world.give(OLD);
    world.approve_waiting();
    world.wait(60);
    world.exchange(access);
    assert_eq!(last_request().await, 0);
}

// Kills an agent that nobody looks after, and a person who is sent to one that is at work or that
// has nothing left to do.
#[tokio::test]
async fn a_setup_is_quiet_after_five_minutes() {
    let world = World::new().await;
    let quiet = async || world.steps().await.quiet;
    let five = 5 * MINUTE;
    world.approve(Some(WIDGETS_URL));
    world.wait(five - 1);
    assert!(!quiet().await, "4:59");
    world.wait(1);
    assert!(quiet().await, "5:00");

    for (status, is_quiet) in [
        (JobStatus::Pending, false),
        (JobStatus::Running, false),
        (JobStatus::Completed, false),
        (JobStatus::Failed, true),
        (JobStatus::Processed, true),
    ] {
        for sent in [
            Sent::base(world.leader()),
            Sent::pull_request(world.leader()),
        ] {
            world.restart(Some(WIDGETS_URL));
            world.report(sent.job(status));
            world.wait(five + COMPLETED - 1);
            assert!(!quiet().await, "{status} {sent:?} at 4:59 after its end");
            world.wait(1);
            assert_eq!(quiet().await, is_quiet, "{status} {sent:?}");
        }
    }

    // A person who cannot push waits for the agent until the baseline, and for the merge after it
    world.restart(Some(WIDGETS_URL));
    world.change(|setup| QueryProjectSetup {
        push: Some(false),
        ..setup
    });
    world.wait(five);
    assert!(quiet().await, "before the baseline");
    world.reach_baseline(None);
    world.wait(five);
    assert!(!quiet().await, "the merge");
    world.link(WIDGETS);
    assert!(quiet().await, "with push");
    world.reach_checked(None);
    assert!(!quiet().await, "checked");
    world.restart(Some(WIDGETS_URL));
    world.wait(five);
    assert_eq!(world.close(&world.leader, true).await.0, StatusCode::OK);
    assert!(!quiet().await, "closed");
}

// Kills a change that is asked for once a job has made it, one that comes for a job that Bencher
// cannot post, and one that hides the other.
#[tokio::test]
async fn a_change_ends_once_a_job_shows_it() {
    let world = World::new().await;
    let change = async || world.steps().await.change;
    world.approve(Some(WIDGETS_URL));
    let key = world.setup_key().await;
    assert_eq!(change().await, None, "a key alone");
    let access = world.give(WIDGETS);
    assert_eq!(change().await, Some(SetupChange::DropKey), "an unused key");
    world.wait(60);
    world.report(Sent::base(By::Key(key.id)));
    assert_eq!(change().await, Some(SetupChange::DropKey), "a used key");
    world.exchange(access);
    assert_eq!(change().await, Some(SetupChange::DropKey), "no later job");
    world.wait(60);
    world.exchange(access);
    assert_eq!(change().await, None, "a later job");
    world.wait(60);
    world.report(Sent::base(By::Key(key.id)));
    assert_eq!(change().await, Some(SetupChange::DropKey), "the key again");
    world.revoke(&key);
    assert_eq!(change().await, None, "a revoked key");

    // Bencher can post the results of a job from its link on
    world.wait(60);
    let direct = world.report(Sent::pull_request(By::Access(access)));
    world.link(WIDGETS);
    assert_eq!(change().await, None, "no job");
    world.wait(60);
    let waits = Sent::pull_request(By::Access(access)).job(JobStatus::Processed);
    let report = world.report(waits);
    assert_eq!(change().await, Some(SetupChange::Detach), "a job");
    world.wait(60);
    world.reach_checked(Some(report));
    assert_eq!(change().await, Some(SetupChange::Detach), "after Checked");
    world.disconnect(LinkedRepositoryReason::Suspended);
    assert_eq!(change().await, None, "no post");
    world.link(WIDGETS);
    world.post_to(report, OLD);
    assert_eq!(
        change().await,
        Some(SetupChange::Detach),
        "another repository"
    );
    // The post of a base run, and one from before the setup, say nothing of its pull requests
    let base = world.report(Sent::base(By::Access(access)).job(JobStatus::Processed));
    world.post_to(base, WIDGETS);
    assert_eq!(change().await, Some(SetupChange::Detach), "a base run");
    let started = world.stored().progress.started;
    world.unpost(report);
    world.post_to(report, WIDGETS);
    world.progress(|progress| SetupProgress {
        started: at(report.created.timestamp() + 1),
        ..progress
    });
    assert_eq!(change().await, Some(SetupChange::Detach), "an older run");
    world.progress(|progress| SetupProgress {
        started,
        ..progress
    });
    assert_eq!(change().await, None, "a run of the setup");
    world.unpost(report);
    world.wait(60);
    let detached = world.report(waits);
    world.post_to(detached, WIDGETS);
    assert_eq!(change().await, None, "a detached job");
    // Only the newest reports count, so a workflow that goes back is seen again
    for _ in 0..63 {
        world.wait(1);
        world.report(waits);
    }
    assert_eq!(change().await, None, "63 later ones");
    world.wait(1);
    world.report(waits);
    assert_eq!(change().await, Some(SetupChange::Detach), "64 later ones");
    world.delete(report);
    assert_eq!(change().await, None, "no report left");
    world.progress(|progress| SetupProgress {
        checked: None,
        checked_report_id: None,
        ..progress
    });
    world.report(Sent::pull_request(By::Access(access)).job(JobStatus::Running));
    assert_eq!(change().await, None, "a run that has not ended");
    world.delete(direct);
}

// The path of a private repository whose app arrives later: a key, a link, and a pull request with
// no key. Kills a step that is still active once the setup is over.
#[tokio::test]
async fn a_key_that_nobody_used_ends_with_the_setup() {
    let world = World::new().await;
    world.approve(Some(WIDGETS_URL));
    let key = world.setup_key().await;
    for has_used_key in [false, true] {
        if has_used_key {
            world.restart(Some(WIDGETS_URL));
            let key = world.setup_key().await;
            world.report(Sent::base(By::Key(key.id)));
        }
        world.wait(60);
        world.link(WIDGETS);
        let access = world.give(WIDGETS);
        assert_eq!(world.steps().await.change, Some(SetupChange::DropKey));
        world.wait(60);
        world.exchange(access);
        let base = world.report(Sent::base(By::Access(access)));
        world.reach_baseline(Some(base));
        let report = world.report(Sent::pull_request(By::Access(access)));
        world.reach_checked(Some(report));

        let steps = world.steps().await;

        assert!(
            steps.steps.iter().all(|step| step.state == Done),
            "{has_used_key}"
        );
        let expected = Shown::new(Done, 0);
        let expected = if has_used_key {
            expected
        } else {
            expected.why(Replaced)
        };
        assert_eq!(shown(&steps, Key), expected);
        assert_eq!(steps.change, None, "{has_used_key}");
        if !has_used_key {
            world.revoke(&key);
            let without_key = [Approved, RepositoryLinked, Baseline, PullRequest, Checked];
            assert_eq!(names(&world.steps().await), without_key);
        }
    }
}

// Kills a page that a person leaves open and that uses up the requests of the project's CI.
#[tokio::test]
async fn the_polls_of_people_use_up_no_request_of_the_project() {
    let few = json!({ "project": { "requests": { "minute": 2 } } });
    let few: JsonRateLimiting = serde_json::from_value(few).expect("Invalid rate limits");
    let options = TestServerOptions {
        rate_limiting: Some(RateLimiting::from(few)),
        ..TestServerOptions::default()
    };
    let world = World::with(App::There, options).await;
    world.approve(Some(WIDGETS_URL));
    let key = world.key("CI").await;
    let path = world.path("/setup/steps");
    for _ in 0..4 {
        world.steps().await;
        world.steps_as(&world.viewer).await;
        let agent = bearer(&world.leader.token);
        let (status, body) = world.answer(Method::GET, &path, agent, None).await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }
    let path = world.path("");
    for expected in [
        StatusCode::OK,
        StatusCode::OK,
        StatusCode::TOO_MANY_REQUESTS,
    ] {
        let job = bearer(&key.key);
        let (status, body) = world.answer(Method::GET, &path, job, None).await;
        assert_eq!(status, expected, "{body}");
    }
}

// Kills a read of the steps that asks Stripe or GitHub, and one that depends on either.
#[tokio::test]
async fn the_steps_ask_nobody() {
    let stripe = StripeStub::new(StubObjects::default()).await;
    let options = TestServerOptions {
        cloud_routes: true,
        cloud: Some(stripe_cloud(&stripe)),
        ..TestServerOptions::default()
    };
    let world = World::with(App::There, options).await;
    world.approve(Some(WIDGETS_URL));
    world.give(WIDGETS);
    world.report(Sent::pull_request(world.leader()));
    insert_metered_plan(&world.server, &world.org, "sub_steps");
    let requests = (stripe.requests().len(), world.github.requests());

    let steps = world.steps().await;

    assert_eq!(shown(&steps, PullRequest).state, Done);
    assert_eq!((stripe.requests().len(), world.github.requests()), requests);
}

// Kills a member who closes the steps for everyone, a credential of an agent that does, a second
// Close that takes the place of the first one, a write to a setup that is not there, and steps that
// go when they are closed.
#[tokio::test]
async fn a_manager_closes_and_reopens_the_steps() {
    let world = World::new().await;
    let (status, body) = world.close(&world.leader, true).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(error_code(&body), "project_setup_not_found");

    // Who closes the steps is not always who approved the setup
    let maintainer = world
        .server
        .signup("Maintainer User", "maintainer@example.com")
        .await;
    grant_project_role(
        &world.server,
        &maintainer,
        world.project.slug.as_ref(),
        Role::Maintainer,
    );
    world.approve(Some(WIDGETS_URL));
    let before = world.stored();
    for user in [&world.viewer, &world.stranger] {
        assert_eq!(world.close(user, true).await.0, StatusCode::FORBIDDEN);
    }
    let scopes = "user".parse().expect("Invalid scope");
    let sign_in = seed_cli_grant(
        &world.server,
        &world.leader,
        &scopes,
        None,
        world.clock.now(),
    );
    for credential in [sign_in.access_token.as_ref(), world.leader.token.as_str()] {
        let (status, body) = world.close_with(bearer(credential), true).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
        assert_eq!(error_code(&body), "session_required");
    }
    let (status, _) = world.close(&world.leader, false).await;
    assert_eq!(status, StatusCode::OK, "an open one");
    assert_eq!(world.stored(), before);

    world.wait(60);
    let closed = |body: &str| {
        steps(body)
            .closed
            .map(|closed| (closed.at, closed.user.to_string()))
    };
    let (status, body) = world.close(&maintainer, true).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let first = Some((at(NOW + 60), "Maintainer User".to_owned()));
    assert_eq!(closed(&body), first);
    assert_eq!(names(&steps(&body)).len(), 6, "{body}");
    let stored = world.stored();
    assert_eq!(stored.progress.closed_by, Some(world.user_id(&maintainer)));
    assert_eq!(stored.modified, at(NOW + 60));
    world.wait(60);
    let (_, body) = world.close(&world.admin, true).await;
    assert_eq!(closed(&body), first);
    assert_eq!(world.stored(), stored);
    assert_eq!(closed(&world.read_as(&world.viewer).await.1), first);

    let (status, body) = world.close(&world.admin, false).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(closed(&body), None);
    let reopened = QueryProjectSetup {
        modified: at(NOW + 120),
        ..before
    };
    assert_eq!(world.stored(), reopened);
}

// Kills an age that the browser's clock gets wrong, and a device that is not the one of the
// approval.
#[tokio::test]
async fn the_steps_name_the_time_and_the_device() {
    let world = World::new().await;
    world.approve(Some(WIDGETS_URL));
    world.wait(90);
    let steps = world.steps().await;
    assert_eq!((steps.now, steps.device), (at(NOW + 90), None));
    let scopes = "user".parse().expect("Invalid scope");
    for device in ["other", "ada-laptop"] {
        seed_cli_grant(
            &world.server,
            &world.leader,
            &scopes,
            None,
            world.clock.now(),
        );
        diesel::update(schema::oauth_grant::table.filter(schema::oauth_grant::device.is_null()))
            .set(schema::oauth_grant::device.eq(device))
            .execute(&mut world.server.db_conn())
            .expect("Failed to name the device");
    }
    let grant_id = schema::oauth_grant::table
        .filter(schema::oauth_grant::device.eq("ada-laptop"))
        .select(schema::oauth_grant::id)
        .first(&mut world.server.db_conn())
        .expect("No sign-in");
    world.change(|setup| QueryProjectSetup {
        grant_id: Some(grant_id),
        ..setup
    });
    let device = world.steps().await.device.map(|device| device.to_string());
    assert_eq!(device.as_deref(), Some("ada-laptop"));
}

// Kills a read that takes a part of its facts from before a report ended, and the rest from after
// it: the pull request would be done, and nothing would say that it was compared.
#[tokio::test]
async fn the_steps_are_of_one_moment() {
    let world = World::new().await;
    world.approve(Some(WIDGETS_URL));
    let report = world.report(Sent::pull_request(world.leader()).job(JobStatus::Completed));
    world.measure(report);
    let conn = &mut world.server.db_conn();
    // As a server with a replica runs, where a write does not wait for a read
    conn.batch_execute("PRAGMA journal_mode = WAL")
        .expect("Failed to set the journal mode");
    let query_project: QueryProject = schema::project::table
        .filter(schema::project::uuid.eq(world.project.uuid))
        .first(conn)
        .expect("No project");
    let context = world.server.context();
    let reader = SetupStepsReader {
        github: &context.github_actions,
        issuer: None,
        linking: GitHubLinking::Unavailable,
        manages: true,
        now: at(NOW),
    };
    // The job ends once the setup's row has been read, and before its runs are
    let mut other = world.server.db_conn();
    let end = format!(
        "BEGIN IMMEDIATE;
        UPDATE job SET status = 4 WHERE report_id = {id};
        UPDATE project_setup SET checked = {NOW}, checked_report_id = {id};
        COMMIT;",
        id = report.id
    );
    let ended = Arc::new(AtomicUsize::new(0));
    let ends = Arc::clone(&ended);
    conn.set_instrumentation(move |event: InstrumentationEvent<'_>| {
        if let InstrumentationEvent::StartQuery { query, .. } = event
            && query.to_string().contains("linked_repository")
            && ends.fetch_add(1, Ordering::SeqCst) == 0
        {
            other.batch_execute(&end).expect("Failed to end the job");
        }
    });
    let mut read = || {
        let steps = reader.read(conn, &query_project).expect("Failed to read");
        let steps = steps.setup.expect("No setup");
        [PullRequest, Checked].map(|name| shown(&steps, name).state)
    };

    assert_eq!(read(), [Active, Todo]);

    assert!(ended.load(Ordering::SeqCst) > 0, "the job has ended");
    assert_eq!(read(), [Done, Done]);
}

// Kills a run from before the setup that says how far it has come.
#[tokio::test]
async fn a_run_from_before_the_setup_says_nothing() {
    let world = World::new().await;
    world.approve(Some(WIDGETS_URL));
    world.report(Sent::base(world.leader()).job(JobStatus::Failed));
    world.report(Sent::pull_request(world.leader()));
    world.wait(1);
    world.approve(Some(WIDGETS_URL));
    let steps = world.steps().await;
    assert_eq!(shown(&steps, Baseline), Shown::new(Active, 1));
    assert_eq!(shown(&steps, PullRequest), Shown::new(Todo, None));
}

// Kills a key whose first use only its report holds, a later use that moves it, and one of another key
// that counts for the setup's.
#[tokio::test]
async fn the_first_report_of_the_setups_key_is_a_fact_of_the_setup() {
    let world = World::new().await;
    world.approve(Some(GITLAB_URL));
    let other = world.key("other").await;
    let key = world.setup_key().await;
    let used = || world.stored().progress.key_used;
    world.run(&other.key, &Run::base()).await;
    world.run(&world.leader.token, &Run::base()).await;
    assert_eq!(used(), None);
    for _ in 0..2 {
        world.run(&key.key, &Run::base()).await;
        assert_eq!(used(), Some(at(NOW + 3)));
    }

    // The report stands whatever becomes of the setup
    world.progress(|progress| SetupProgress {
        key_used: None,
        ..progress
    });
    world
        .server
        .db_conn()
        .batch_execute(
            "CREATE TRIGGER fail BEFORE UPDATE ON project_setup
            BEGIN SELECT RAISE(ABORT, 'injected'); END",
        )
        .expect("Failed to break the setup");
    world.run(&key.key, &Run::base()).await;
    assert_eq!(used(), None);
    assert_eq!(world.newest_report().created, at(NOW + 5));
}
