#![cfg(feature = "plus")]
#![expect(
    clippy::decimal_literal_representation,
    clippy::expect_used,
    clippy::tests_outside_test_module,
    reason = "integration test file"
)]
//! Integration tests for the CI access of a project's GitHub repository.

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use bencher_api_tests::{
    LogCapture, TestClock, TestOrg, TestProject, TestServer, TestServerOptions, TestUser,
    github::{
        self, Answer, GitHubServer, HOLD, Issuer, Received, github_signature, job_claims, key_set,
        run_out,
    },
    helpers::{
        github_client, grant_project_role, seed_ci_token, seed_cli_grant, seed_setup_progress,
        set_visibility,
    },
    oci::create_oci_manifest,
    session_cookie,
};
use bencher_json::{
    CiToken, CiTokenHash, DateTime, GitHubInstallationId, GitHubRepositoryId, JobStatus,
    JsonArtifact, JsonArtifactUpload, JsonBranch, JsonBranches, JsonJob, JsonProject, JsonReport,
    Jwt, Priority, ProjectKeyHash, ReportUuid, RepositoryUrl, SessionToken, Sha256,
    project::{
        Visibility,
        ci::{CiAccessEnd, JsonCiAccess, JsonNewCiAccess, JsonProjectCi},
        github::{LinkedRepositoryReason, LinkedRepositoryStatus},
    },
    system::config::JsonRateLimiting,
};
use bencher_rbac::project::Role;
use bencher_schema::{
    context::RateLimiting,
    model::{
        project::{
            ProjectId,
            ci_access::{
                CiGrant, CiGrantRead, GitHubRepositoryNow, InsertCiAccess, NoCiGrant,
                QueryCiAccess, QueryCiToken,
            },
            key::ProjectKeyId,
            linked_repository::QueryLinkedRepository,
            project_setup::{
                QueryProjectSetup, SetupProgress, SetupRefusal, SetupRequest, SetupWanted,
                github_url,
            },
        },
        stored_json::StoredJson,
        user::{QueryUser, UserId},
    },
    schema,
};
use diesel::{
    ExpressionMethods as _, OptionalExtension as _, QueryDsl as _, RunQueryDsl as _,
    SelectableHelper as _,
};
use http::StatusCode;
use reqwest::Method;
use serde::de::DeserializeOwned;

/// Long past, so only the server's own clock can say what is fresh.
const NOW: i64 = 1_789_344_000;
const DAY: i64 = 24 * 60 * 60;
const CONSOLE_URL: &str = "https://bencher.example.com";
const INSTALLATION: u64 = 2048;
const REPOSITORY: u64 = 4096;
const OTHER_REPOSITORY: u64 = 4097;
const OWNER: u64 = 1024;
const OTHER_OWNER: u64 = 1025;
const OTHER_OWNER_ID: &str = "1025";
const NAME: &str = "octo-cat/repo";
const OTHER_NAME: &str = "octo-cat/other";
const RENAMED: &str = "octo-cat/renamed";
const TRANSFERRED: &str = "hubot/repo";
/// A repository of the same owner that no row of a project has.
const THIRD: u64 = 4098;
const THIRD_NAME: &str = "octo-cat/third";
const ELSEWHERE: &str = "https://gitlab.com/octo-cat/repo";
const MINT: &str = "POST /github/app/installations/2048/access_tokens HTTP/1.1";
const KEYS: &str = "GET /github/.well-known/jwks HTTP/1.1";
const READ: &str = "GET /github/repos/octo-cat/repo HTTP/1.1";
const READ_OTHER: &str = "GET /github/repos/octo-cat/other HTTP/1.1";
/// How long the server waits for GitHub, where a test holds GitHub's answer.
const TIMEOUT: Duration = Duration::from_secs(10);

struct Setup {
    server: TestServer,
    clock: TestClock,
    github: GitHubServer,
    /// GitHub's token issuer for Actions.
    issuer: Issuer,
    admin: TestUser,
    /// An organization Leader, who is no server admin.
    leader: TestUser,
    org: TestOrg,
    project: TestProject,
}

/// A server with the GitHub App and a console of its own, whose GitHub answers with `answers` in
/// turn, once it has given its signing keys.
async fn setup(answers: Vec<(u16, String)>) -> Setup {
    let answers = answers
        .into_iter()
        .map(|(status, body)| (status, Vec::new(), body))
        .collect();
    setup_with(answers, |_| TestServerOptions::default()).await
}

async fn setup_with<F>(answers: Vec<Answer>, options: F) -> Setup
where
    F: FnOnce(&url::Url) -> TestServerOptions,
{
    let issuer = Issuer::new("key");
    let (status, keys) = key_set(&[issuer.jwk()]);
    let answers = std::iter::once((status, Vec::new(), keys))
        .chain(answers)
        .collect();
    let github = GitHubServer::start_with_headers(answers).await;
    let clock = TestClock::new(at(NOW));
    let options = options(&github.base());
    let server = TestServer::new_with_options(TestServerOptions {
        clock: Some(clock.clock()),
        console_url: Some(
            options
                .console_url
                .unwrap_or_else(|| CONSOLE_URL.parse().expect("Invalid console URL")),
        ),
        github_client: options
            .github_client
            .or_else(|| Some(github_client().with_base_url(github.base()))),
        github_app: options
            .github_app
            .or_else(|| Some(Arc::new(github::app(github.base())))),
        github_actions: options
            .github_actions
            .or_else(|| Some(Arc::new(github::actions(github.base())))),
        ..options
    })
    .await;
    // The first user is a server admin, who may do anything.
    let admin = server.signup("Admin User", "admin@example.com").await;
    let leader = server.signup("Leader User", "leader@example.com").await;
    let org = server.create_org(&leader, "CI Org").await;
    let project = server.create_project(&leader, &org, "CI Project").await;
    Setup {
        server,
        clock,
        github,
        issuer,
        admin,
        leader,
        org,
        project,
    }
}

impl Setup {
    /// A PUT from the console, in a session that the leader signed in to now.
    async fn put(&self, body: serde_json::Value) -> (StatusCode, serde_json::Value) {
        put_to(&self.server, &self.project, &self.leader, body).await
    }

    async fn put_ok(&self, body: serde_json::Value) -> JsonCiAccess {
        let (status, json) = self.put(body).await;
        assert_eq!(status, StatusCode::OK, "{json}");
        serde_json::from_value(json).expect("Invalid CI access")
    }

    async fn remove(&self) {
        let response = self
            .server
            .client
            .delete(self.server.api_url(&ci_path(&self.project)))
            .headers(self.server.fresh_session(&self.leader))
            .send()
            .await
            .expect("Request failed");
        assert_eq!(response.status(), StatusCode::NO_CONTENT, "remove");
    }

    /// What a GET by the leader's API key shows.
    async fn shown(&self) -> Option<JsonCiAccess> {
        let response = bearer_request(
            &self.server,
            Method::GET,
            &ci_path(&self.project),
            &self.leader.token,
        )
        .send()
        .await
        .expect("Request failed");
        assert_eq!(response.status(), StatusCode::OK, "view");
        response
            .json::<JsonProjectCi>()
            .await
            .expect("Invalid body")
            .access
    }

    fn project_id(&self) -> ProjectId {
        schema::project::table
            .filter(schema::project::uuid.eq(self.project.uuid))
            .select(schema::project::id)
            .first(&mut self.server.db_conn())
            .expect("No project")
    }

    fn leader_id(&self) -> UserId {
        schema::user::table
            .filter(schema::user::uuid.eq(self.leader.uuid))
            .select(schema::user::id)
            .first(&mut self.server.db_conn())
            .expect("No user")
    }

    /// Every access of the project, oldest first.
    fn accesses(&self) -> Vec<QueryCiAccess> {
        schema::ci_access::table
            .filter(schema::ci_access::project_id.eq(self.project_id()))
            .order(schema::ci_access::id)
            .select(QueryCiAccess::as_select())
            .load(&mut self.server.db_conn())
            .expect("Failed to read the accesses")
    }

    fn newest(&self) -> QueryCiAccess {
        self.accesses().pop().expect("No access")
    }

    /// The ID of the repository that holds the project, if it is [`REPOSITORY`].
    fn held_id(&self) -> Option<GitHubRepositoryId> {
        let access = self.accesses().pop();
        let access = access.filter(|access| access.is_live(self.clock.now()));
        let id = access.map(|access| access.repository_id);
        id.or_else(|| self.linked().map(|link| link.repository_id))
            .filter(|id| u64::from(*id) == REPOSITORY)
    }

    /// An approval of [`NAME`], which says everything of it, and `wanted`, if another repository
    /// was approved since. It knows the ID of a repository that holds the project. The setup has come
    /// as far as one can.
    fn approve(&self, wanted: Option<SetupWanted>) -> QueryProjectSetup {
        let setup = QueryProjectSetup {
            project_id: self.project_id(),
            repository: Some(on_github(NAME).key()),
            repository_url: Some(on_github(NAME)),
            repository_id: self.held_id(),
            default_branch: Some("main".parse().expect("Invalid branch")),
            directory: Some("own".parse().expect("Invalid directory")),
            push: Some(true),
            agent: Some("codex".parse().expect("Invalid agent")),
            user_id: self.leader_id(),
            grant_id: None,
            wanted: wanted.map(StoredJson),
            install_requested: Some(self.clock.now()),
            installed: Some(self.clock.now()),
            approved: self.clock.now(),
            progress: seed_setup_progress(&self.server, &self.project, &self.leader, at(NOW - DAY)),
            modified: self.clock.now(),
        };
        setup
            .replace(&mut self.server.db_conn())
            .expect("Failed to write the setup");
        setup
    }

    /// The same approval while its setup waits for the first pull request, with a baseline since a day.
    fn approve_open(&self, wanted: Option<SetupWanted>) -> QueryProjectSetup {
        let approval = self.approve(wanted);
        let setup = QueryProjectSetup {
            progress: SetupProgress {
                last_request: None,
                refusal: None,
                checked: None,
                checked_report_id: None,
                closed: None,
                closed_by: None,
                ..approval.progress
            },
            ..approval
        };
        self.write(&setup);
        setup
    }

    fn refusal(&self) -> Option<SetupRefusal> {
        self.approved()
            .and_then(|setup| setup.progress.refusal)
            .map(|StoredJson(refusal)| refusal)
    }

    /// What the setup says of the CI access: its state, why, and the repository.
    async fn ci(&self) -> (String, Option<String>, Option<String>) {
        let view = self.view().await;
        let text = |field: &str| view.pointer(field)?.as_str().map(ToOwned::to_owned);
        let access = text("/ci/access").expect("No access");
        (access, text("/ci/reason"), text("/ci/repository"))
    }

    fn approved(&self) -> Option<QueryProjectSetup> {
        QueryProjectSetup::get(&mut self.server.db_conn(), self.project_id())
            .expect("Failed to read the setup")
    }

    fn linked(&self) -> Option<QueryLinkedRepository> {
        schema::linked_repository::table
            .filter(schema::linked_repository::project_id.eq(self.project_id()))
            .select(QueryLinkedRepository::as_select())
            .first(&mut self.server.db_conn())
            .optional()
            .expect("Failed to read the link")
    }

    /// A link as it is stored, with no request.
    fn link(&self, repository: u64, full_name: &str) {
        self.server.link_repository(
            &self.project,
            &self.leader,
            INSTALLATION,
            repository,
            full_name,
        );
    }

    fn write(&self, setup: &QueryProjectSetup) {
        setup
            .replace(&mut self.server.db_conn())
            .expect("Failed to write the setup");
    }

    /// The setup of the project as the endpoint answers a browser, which leaves nothing in it.
    async fn view(&self) -> serde_json::Value {
        let request = self
            .server
            .client
            .get(self.server.api_url(&path_in(&self.project, "/setup")))
            .headers(self.server.fresh_session(&self.leader));
        let (status, json) = answer(request).await;
        assert_eq!(status, StatusCode::OK, "{json}");
        json
    }

    /// Whether the leader finds the project by this name of a repository alone.
    async fn is_found_by(&self, full_name: &str) -> bool {
        let request = bearer_request(&self.server, Method::GET, "/v0/setups", &self.leader.token)
            .query(&[("repository", on_github(full_name).as_ref())]);
        let (status, json) = answer(request).await;
        assert_eq!(status, StatusCode::OK, "{json}");
        json.as_array().is_some_and(|setups| !setups.is_empty())
    }

    /// A link through the API that is not refused, by the leader's API key.
    async fn put_link_ok(&self, repository: u64, full_name: &str) {
        let (status, body) = self
            .put_link(&self.leader.token, repository, full_name)
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }

    /// A PUT that GitHub answers with a repository of another owner.
    async fn put_moved(&self, body: serde_json::Value, full_name: &str) {
        let (status, json) = self.put(body).await;
        assert_eq!(status, StatusCode::CONFLICT, "{json}");
        assert_eq!(error_code(&json), "ci_repository_moved", "{json}");
        assert!(message(&json).contains(full_name), "{json}");
    }

    /// A job of the repository that a new owner has, which the project's access refuses.
    async fn transfer(&self) {
        let (status, json) = self.exchange(&transferred()).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{json}");
        assert_eq!(error_code(&json), "ci_access_owner_changed", "{json}");
    }

    /// A link through the API, which a CLI sign-in may make.
    async fn put_link(
        &self,
        token: &str,
        repository: u64,
        full_name: &str,
    ) -> (StatusCode, String) {
        let key = self.server.token_key();
        let state = key
            .new_github_state(
                self.clock.now(),
                600,
                self.leader.uuid,
                self.project.uuid,
                false,
            )
            .expect("Failed to create a state");
        let state = key
            .validate_github_state(&state, self.clock.now())
            .expect("Invalid state");
        let grant = key
            .new_github_grant(
                self.clock.now(),
                600,
                &state,
                GitHubInstallationId::try_from(INSTALLATION).expect("Invalid installation"),
                GitHubRepositoryId::try_from(repository).expect("Invalid repository"),
                full_name.parse().expect("Invalid name"),
            )
            .expect("Failed to create a grant");
        let response = bearer_request(
            &self.server,
            Method::PUT,
            &github_path(&self.project),
            token,
        )
        .json(&serde_json::json!({ "grant": grant }))
        .send()
        .await
        .expect("Request failed");
        let status = response.status();
        (status, response.text().await.expect("Failed to read"))
    }

    async fn unlink(&self, token: &str) {
        let response = bearer_request(
            &self.server,
            Method::DELETE,
            &github_path(&self.project),
            token,
        )
        .send()
        .await
        .expect("Request failed");
        assert_eq!(response.status(), StatusCode::NO_CONTENT, "unlink");
    }

    /// A job gets a token through the newest access.
    fn use_access(&self) {
        diesel::update(schema::ci_access::table.find(self.newest().id))
            .set(schema::ci_access::last_used.eq(self.clock.now()))
            .execute(&mut self.server.db_conn())
            .expect("Failed to use the access");
    }

    /// The newest access is as old as if it was given `seconds` earlier.
    fn age_access(&self, seconds: i64) {
        diesel::update(schema::ci_access::table.find(self.newest().id))
            .set(schema::ci_access::created.eq(at(self.clock.now().timestamp() - seconds)))
            .execute(&mut self.server.db_conn())
            .expect("Failed to age the access");
    }

    async fn deliver(&self, event: &str, body: serde_json::Value) {
        let body = body.to_string();
        let response = self
            .server
            .github_webhook(event, Some(&github_signature(&body)), &body)
            .await;
        assert_eq!(response.status(), StatusCode::ACCEPTED, "{body}");
    }

    async fn uninstall(&self) {
        self.deliver("installation", installation_event("deleted"))
            .await;
    }

    /// An access of a private repository, whose link has just come, so nothing has proved it.
    async fn link_and_give(&self) {
        self.put_ok(with_ids(NAME, REPOSITORY, OWNER)).await;
        self.link(REPOSITORY, NAME);
    }

    /// The Bencher CLI's sign-in of the leader.
    fn cli_sign_in(&self) -> String {
        seed_cli_grant(
            &self.server,
            &self.leader,
            &"user".parse().expect("Invalid scope"),
            None,
            self.clock.now(),
        )
        .access_token
        .as_ref()
        .to_owned()
    }

    /// The claims of a push job of the approved repository, with each of `changes` in place of its
    /// own claim.
    fn claims(&self, changes: &[(&str, &str)]) -> serde_json::Value {
        let context = self.server.context();
        let claims = job_claims(
            context.github_actions.issuer(),
            &context.console_url.origin().ascii_serialization(),
            self.clock.now(),
        );
        let repository = [
            ("repository", NAME.to_owned()),
            ("repository_id", REPOSITORY.to_string()),
            ("repository_owner_id", OWNER.to_string()),
        ];
        let changes = changes
            .iter()
            .map(|(claim, value)| (*claim, (*value).to_owned()));
        repository
            .into_iter()
            .chain(changes)
            .fold(claims, |claims, (claim, value)| {
                with(claims, claim, value.into())
            })
    }

    /// The token that GitHub gives such a job.
    fn job(&self, changes: &[(&str, &str)]) -> Jwt {
        self.issuer.token(&self.claims(changes))
    }

    fn exchange_request(&self, token: Option<&Jwt>) -> reqwest::RequestBuilder {
        exchange_request(&self.server, self.project.slug.as_ref(), token)
    }

    /// What the exchange answers such a job.
    async fn exchange(&self, changes: &[(&str, &str)]) -> (StatusCode, serde_json::Value) {
        answer(self.exchange_request(Some(&self.job(changes)))).await
    }

    async fn exchange_ok(&self, changes: &[(&str, &str)]) -> CiToken {
        let (status, json) = self.exchange(changes).await;
        assert_eq!(status, StatusCode::CREATED, "{json}");
        ci_token(&json)
    }

    /// The exchange refuses such a job with this code, and changes no row.
    async fn assert_refused(
        &self,
        changes: &[(&str, &str)],
        status: StatusCode,
        code: &str,
    ) -> String {
        let before = (self.accesses(), self.tokens());
        let (answered, json) = self.exchange(changes).await;
        assert_eq!(
            (answered, error_code(&json)),
            (status, code),
            "{changes:?}: {json}"
        );
        assert_eq!((self.accesses(), self.tokens()), before, "{changes:?}");
        message(&json).to_owned()
    }

    /// Every CI token on the server, oldest first.
    fn tokens(&self) -> Vec<QueryCiToken> {
        schema::ci_token::table
            .order(schema::ci_token::id)
            .select(QueryCiToken::as_select())
            .load(&mut self.server.db_conn())
            .expect("Failed to read the tokens")
    }

    /// Take GitHub's one answer, its signing keys, from the server, so GitHub answers it nothing.
    async fn stop_github(&self) {
        let response = self
            .server
            .client
            .get(self.github.base())
            .send()
            .await
            .expect("Request failed");
        assert_eq!(response.status(), StatusCode::OK, "keys");
    }

    async fn request_lines(self) -> Vec<String> {
        self.github
            .received()
            .await
            .iter()
            .map(|received| Received::request_line(received).to_owned())
            .collect()
    }
}

async fn put_to(
    server: &TestServer,
    project: &TestProject,
    user: &TestUser,
    body: serde_json::Value,
) -> (StatusCode, serde_json::Value) {
    let response = server
        .client
        .put(server.api_url(&ci_path(project)))
        .headers(server.fresh_session(user))
        .json(&body)
        .send()
        .await
        .expect("Request failed");
    let status = response.status();
    (status, response.json().await.expect("Invalid body"))
}

fn bearer_request(
    server: &TestServer,
    method: Method,
    path: &str,
    token: &str,
) -> reqwest::RequestBuilder {
    server.client.request(method, server.api_url(path)).header(
        bencher_json::AUTHORIZATION,
        bencher_json::bearer_header(token),
    )
}

fn ci_path(project: &TestProject) -> String {
    format!("/v0/projects/{}/ci", project.slug)
}

/// What a job sends, which has no credential but its token from GitHub.
fn exchange_request(
    server: &TestServer,
    project: &str,
    token: Option<&Jwt>,
) -> reqwest::RequestBuilder {
    server
        .client
        .post(server.api_url(&format!("/v0/projects/{project}/ci/tokens")))
        .json(&serde_json::json!({ "token": token }))
}

fn ci_token(json: &serde_json::Value) -> CiToken {
    json.get("token")
        .and_then(serde_json::Value::as_str)
        .expect("No token")
        .parse()
        .expect("Invalid token")
}

async fn answer(request: reqwest::RequestBuilder) -> (StatusCode, serde_json::Value) {
    let response = request.send().await.expect("Request failed");
    let status = response.status();
    (status, response.json().await.expect("Invalid body"))
}

fn github_path(project: &TestProject) -> String {
    format!("/v0/projects/{}/github", project.slug)
}

fn at(timestamp: i64) -> DateTime {
    DateTime::try_from(timestamp).expect("Invalid timestamp")
}

/// What the page sends: the name alone.
fn name_alone(full_name: &str) -> serde_json::Value {
    serde_json::json!({ "repository": full_name })
}

fn with_ids(full_name: &str, repository: u64, owner: u64) -> serde_json::Value {
    serde_json::json!({
        "repository": full_name,
        "repository_id": repository,
        "owner_id": owner,
    })
}

/// The dialog of Change repository.
fn replacing(body: serde_json::Value) -> serde_json::Value {
    with(body, "replace", true.into())
}

fn with(mut body: serde_json::Value, field: &str, value: serde_json::Value) -> serde_json::Value {
    body.as_object_mut()
        .expect("An object")
        .insert(field.to_owned(), value);
    body
}

fn without(mut body: serde_json::Value, field: &str) -> serde_json::Value {
    body.as_object_mut().expect("An object").remove(field);
    body
}

/// An access as it is stored, with no request.
fn insert_access(setup: &Setup) {
    let grant = CiGrant {
        user_id: setup.leader_id(),
        issuer: setup.server.context().github_actions.issuer().clone(),
        repository_id: REPOSITORY.try_into().expect("Invalid repository"),
        owner_id: OWNER.try_into().expect("Invalid owner"),
        full_name: NAME.parse().expect("Invalid name"),
    };
    diesel::insert_into(schema::ci_access::table)
        .values(InsertCiAccess::new(
            setup.project_id(),
            grant,
            None,
            setup.clock.now(),
        ))
        .execute(&mut setup.server.db_conn())
        .expect("Failed to insert the access");
}

fn signing_keys() -> (u16, String) {
    key_set(&[Issuer::new("key").jwk()])
}

fn split(full_name: &str) -> (&str, &str) {
    full_name.split_once('/').expect("Invalid name")
}

/// GitHub shows the repository to anyone.
fn public(id: u64, owner_id: u64, full_name: &str) -> (u16, String) {
    let (login, name) = split(full_name);
    let body = serde_json::json!({
        "id": id,
        "name": name,
        "owner": { "login": login, "id": owner_id },
        "private": false,
    });
    (200, body.to_string())
}

/// GitHub's answer for a private repository, and for none.
fn private() -> (u16, String) {
    (404, r#"{"message": "Not Found"}"#.to_owned())
}

fn private_answer() -> Answer {
    let (status, body) = private();
    (status, Vec::new(), body)
}

/// A token for the linked repository, which names it as it is now.
fn minted(id: u64, owner_id: u64, full_name: &str) -> (u16, String) {
    let (login, name) = split(full_name);
    let body = serde_json::json!({
        "token": "read-token-marker",
        "expires_at": "2099-01-01T00:00:00Z",
        "repositories": [{ "id": id, "name": name, "owner": { "login": login, "id": owner_id } }],
    });
    (201, body.to_string())
}

fn installation_event(action: &str) -> serde_json::Value {
    serde_json::json!({
        "action": action,
        "installation": { "id": INSTALLATION },
        "sender": { "login": "octo-cat" },
    })
}

fn repositories_event(action: &str, installation: u64, ids: &[u64]) -> serde_json::Value {
    let repositories: Vec<_> = ids
        .iter()
        .map(|id| serde_json::json!({ "id": id, "name": "repo", "full_name": NAME }))
        .collect();
    let (added, removed) = if action == "added" {
        (repositories, Vec::new())
    } else {
        (Vec::new(), repositories)
    };
    serde_json::json!({
        "action": action,
        "installation": { "id": installation },
        "repository_selection": "selected",
        "repositories_added": added,
        "repositories_removed": removed,
        "requester": null,
        "sender": { "login": "octo-cat" },
    })
}

/// What a job of the repository claims since [`OTHER_OWNER`] has it.
fn transferred() -> [(&'static str, &'static str); 2] {
    [
        ("repository", TRANSFERRED),
        ("repository_owner_id", OTHER_OWNER_ID),
    ]
}

fn on_github(full_name: &str) -> RepositoryUrl {
    format!("https://github.com/{full_name}")
        .parse()
        .expect("Invalid repository")
}

/// What an approval said of a repository that waits, with the IDs of [`OTHER_NAME`] if anyone knew
/// them.
fn waiting(repository: RepositoryUrl, has_ids: bool) -> SetupWanted {
    SetupWanted {
        repository,
        repository_id: has_ids.then(|| OTHER_REPOSITORY.try_into().expect("Invalid ID")),
        owner_id: has_ids.then(|| OWNER.try_into().expect("Invalid ID")),
        default_branch: Some("trunk".parse().expect("Invalid branch")),
        directory: Some("other".parse().expect("Invalid directory")),
        push: Some(false),
    }
}

/// The setup's progress after a person gave its own repository the access: all but the refusal.
fn went_on(setup: &QueryProjectSetup) -> SetupProgress {
    assert!(setup.progress.refusal.is_some(), "nothing to forget");
    SetupProgress {
        refusal: None,
        ..setup.progress.clone()
    }
}

fn repository_id(id: u64) -> GitHubRepositoryId {
    id.try_into().expect("Invalid repository")
}

/// The setup once the repository with this ID and this name has the access and nothing else is known
/// of it. It starts again.
fn bare(setup: &QueryProjectSetup, id: u64, full_name: &str, now: DateTime) -> QueryProjectSetup {
    QueryProjectSetup {
        repository: Some(on_github(full_name).key()),
        repository_url: Some(on_github(full_name)),
        repository_id: Some(repository_id(id)),
        default_branch: None,
        directory: None,
        push: None,
        wanted: None,
        install_requested: None,
        installed: None,
        progress: SetupProgress::start(now),
        modified: now,
        ..setup.clone()
    }
}

/// The repository's ID, its owner's ID, and its name, as an access has them.
fn repository_of(access: &QueryCiAccess) -> (u64, u64, String) {
    (
        access.repository_id.into(),
        access.owner_id.into(),
        access.full_name.to_string(),
    )
}

fn error_code(json: &serde_json::Value) -> &str {
    json["error_code"].as_str().unwrap_or_default()
}

fn message(json: &serde_json::Value) -> &str {
    json["message"].as_str().unwrap_or_default()
}

// Kills a change of an access by a credential that outlives a browser session, by an old session,
// or by a user who may not manage the project, a removal that asks for a fresh sign-in, and a read
// that a CLI sign-in or an API key cannot make.
#[tokio::test]
async fn only_a_fresh_session_of_a_manager_changes_an_access() {
    let setup = setup(vec![public(REPOSITORY, OWNER, NAME)]).await;
    let Setup {
        server,
        leader,
        org,
        project,
        ..
    } = &setup;
    let other = server.create_project(leader, org, "Other Project").await;
    for project in [project, &other] {
        set_visibility(server, project, Visibility::Private);
    }
    let manager = server.signup("Other Manager", "other@example.com").await;
    let developer = server.signup("Developer", "developer@example.com").await;
    grant_project_role(server, &manager, other.slug.as_ref(), Role::Maintainer);
    grant_project_role(server, &developer, project.slug.as_ref(), Role::Developer);
    let project_key = server.create_project_key(leader, project, "Key").await;
    let cli = setup.cli_sign_in();
    let user_key: &str = &leader.token;
    let path = ci_path(project);
    let in_session = |method: Method, user: &TestUser, age: i64| {
        let session = server.session_at(user, at(NOW - age));
        server
            .client
            .request(method, server.api_url(&path))
            .header("Cookie", session_cookie(&session))
            .header("Sec-Fetch-Site", "same-origin")
            .json(&name_alone(NAME))
    };
    let sent = async |request: reqwest::RequestBuilder| {
        let response = request.send().await.expect("Request failed");
        let status = response.status();
        let json: serde_json::Value = response.json().await.unwrap_or_default();
        (status, error_code(&json).to_owned())
    };
    let refused = |status: StatusCode, code: &str| (status, code.to_owned());

    for method in [Method::PUT, Method::DELETE] {
        for token in [cli.as_str(), user_key] {
            let request =
                bearer_request(server, method.clone(), &path, token).json(&name_alone(NAME));
            assert_eq!(
                sent(request).await,
                refused(StatusCode::FORBIDDEN, "session_required"),
                "{method}"
            );
        }
        // A project key is no user's credential.
        let request = bearer_request(server, method.clone(), &path, project_key.key.as_ref())
            .json(&name_alone(NAME));
        assert_eq!(
            sent(request).await,
            refused(StatusCode::UNAUTHORIZED, "invalid_credential"),
            "{method}"
        );
        for user in [&manager, &developer] {
            assert_eq!(
                sent(in_session(method.clone(), user, 0)).await,
                refused(StatusCode::NOT_FOUND, "project_not_found"),
                "{method}"
            );
        }
    }
    assert_eq!(
        sent(in_session(Method::PUT, leader, 11 * 60)).await,
        refused(StatusCode::FORBIDDEN, "fresh_sign_in")
    );
    assert_eq!(setup.accesses(), []);

    let (status, _) = sent(in_session(Method::PUT, leader, 9 * 60)).await;
    assert_eq!(status, StatusCode::OK);
    for token in [cli.as_str(), user_key] {
        let (status, _) = sent(bearer_request(server, Method::GET, &path, token)).await;
        assert_eq!(status, StatusCode::OK);
    }
    assert_eq!(
        sent(in_session(Method::GET, &developer, 0)).await,
        refused(StatusCode::NOT_FOUND, "project_not_found")
    );
    let (status, _) = sent(in_session(Method::DELETE, leader, 11 * 60)).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(setup.newest().end_reason, Some(CiAccessEnd::Removed));
}

// Kills a session that cannot change an access once its person signed in again, and an old token of
// the session that still can.
#[tokio::test]
async fn an_access_takes_only_the_new_token_after_a_fresh_sign_in() {
    let log = LogCapture::default();
    let logger = log.logger();
    let (status, body) = public(REPOSITORY, OWNER, NAME);
    let setup = setup_with(vec![(status, Vec::new(), body)], |_| TestServerOptions {
        log: Some(logger),
        ..TestServerOptions::default()
    })
    .await;
    let Setup {
        server,
        clock,
        leader,
        project,
        ..
    } = &setup;
    let send = async |method: Method, session: &SessionToken| {
        let response = server
            .client
            .request(method, server.api_url(&ci_path(project)))
            .header("Cookie", session_cookie(session))
            .header("Sec-Fetch-Site", "same-origin")
            .json(&name_alone(NAME))
            .send()
            .await
            .expect("Request failed");
        let status = response.status();
        let json: serde_json::Value = response.json().await.unwrap_or_default();
        (status, error_code(&json).to_owned())
    };
    let old = server.session(leader);
    clock.advance(11 * 60);
    assert_eq!(
        send(Method::PUT, &old).await,
        (StatusCode::FORBIDDEN, "fresh_sign_in".to_owned())
    );

    let new = server.sign_in_again(&old, &log).await;

    let dead = (StatusCode::UNAUTHORIZED, "invalid_credential".to_owned());
    assert_eq!(send(Method::PUT, &old).await, dead);
    assert_eq!(setup.accesses(), []);
    assert_eq!(send(Method::PUT, &new).await.0, StatusCode::OK);
    assert_eq!(send(Method::DELETE, &old).await, dead);
    assert_eq!(setup.newest().ended, None);
    assert_eq!(send(Method::DELETE, &new).await.0, StatusCode::NO_CONTENT);
}

// Kills a grant that spends none of the limit that a new key does.
#[tokio::test]
async fn a_grant_spends_the_limit_of_a_new_credential() {
    let setup = setup_with(vec![], |_| TestServerOptions {
        rate_limiting: Some(RateLimiting::default()),
        // Each request is then refused before it reaches GitHub.
        console_url: Some("http://localhost:3000".parse().expect("Invalid URL")),
        ..TestServerOptions::default()
    })
    .await;

    let mut statuses = Vec::new();
    for _ in 0..5 {
        statuses.push(setup.put(name_alone(NAME)).await.0);
    }

    assert_eq!(
        statuses,
        [
            StatusCode::CONFLICT,
            StatusCode::CONFLICT,
            StatusCode::CONFLICT,
            StatusCode::CONFLICT,
            StatusCode::TOO_MANY_REQUESTS,
        ]
    );
}

// Kills an answer that leaves out or mixes up a field of the access, an access shown after a person
// removed it, a removal that fails with nothing to remove, and one that stops being shown for any
// other reason.
#[tokio::test]
async fn a_get_shows_the_access_and_why_it_ended() {
    let setup = setup(vec![
        public(REPOSITORY, OWNER, NAME),
        public(OTHER_REPOSITORY, OWNER, OTHER_NAME),
    ])
    .await;
    assert!(setup.shown().await.is_none());
    setup.remove().await;

    let given = setup.put_ok(name_alone(NAME)).await;

    let shown = setup.shown().await.expect("No access");
    for access in [&given, &shown] {
        assert_eq!(access.uuid, setup.newest().uuid);
        assert_eq!(access.repository.to_string(), NAME);
        assert_eq!(access.url.as_str(), format!("https://github.com/{NAME}"));
        assert_eq!(access.user.uuid, setup.leader.uuid);
        assert_eq!(access.created, at(NOW));
        assert_eq!(access.expiration, Some(at(NOW + 7 * DAY)));
        assert_eq!((access.proven, access.last_used), (None, None));
        assert_eq!((access.ended, access.end_reason), (None, None));
        assert!(!access.suspended);
    }

    // Past its 7 days it is shown as it is, so the page can say why CI stopped.
    setup.age_access(8 * DAY);
    let unused = setup.shown().await.expect("No access");
    assert_eq!(unused.expiration, Some(at(NOW - DAY)));
    assert_eq!(unused.ended, None);

    setup.use_access();
    let used = setup.shown().await.expect("No access");
    assert_eq!((used.expiration, used.last_used), (None, Some(at(NOW))));

    // The link of another repository says nothing of this access.
    for (repository, suspended) in [(OTHER_REPOSITORY, false), (REPOSITORY, true)] {
        setup.link(repository, NAME);
        setup
            .deliver("installation", installation_event("suspend"))
            .await;
        let shown = setup.shown().await.expect("No access");
        assert_eq!(shown.suspended, suspended, "{repository}");
        assert_eq!(shown.ended, None, "{repository}");
    }
    setup.uninstall().await;
    let ended = setup.shown().await.expect("No access");
    assert_eq!(
        (ended.suspended, ended.ended, ended.end_reason),
        (false, Some(at(NOW)), Some(CiAccessEnd::Uninstalled))
    );

    // Change repository: only the new one is shown, and once it is removed, none is.
    setup.put_ok(replacing(name_alone(OTHER_NAME))).await;
    assert_eq!(
        setup
            .shown()
            .await
            .map(|access| access.repository.to_string()),
        Some(OTHER_NAME.to_owned())
    );
    setup.remove().await;
    setup.remove().await;
    assert!(setup.shown().await.is_none());
}

// Kills a project whose newest row was replaced shown as its access.
#[tokio::test]
async fn a_replaced_access_is_not_shown() {
    let setup = setup(vec![public(REPOSITORY, OWNER, NAME)]).await;
    setup.put_ok(name_alone(NAME)).await;
    diesel::update(schema::ci_access::table)
        .set((
            schema::ci_access::ended.eq(at(NOW)),
            schema::ci_access::end_reason.eq(CiAccessEnd::Replaced),
        ))
        .execute(&mut setup.server.db_conn())
        .expect("Failed to end the access");

    assert!(setup.shown().await.is_none());
}

// The press that links a repository sends the link first and then the grant. Kills a private
// repository that the app shows and that still needs its IDs in the request, a grant by the link's
// own request, and an access that the link does not prove.
#[tokio::test]
async fn a_link_and_then_a_grant_give_a_proven_access() {
    let setup = setup(vec![minted(REPOSITORY, OWNER, NAME)]).await;
    let cli = setup.cli_sign_in();

    let (status, body) = setup.put_link(&cli, REPOSITORY, NAME).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(setup.accesses(), []);
    let access = setup.put_ok(name_alone(NAME)).await;

    assert_eq!(access.proven, Some(at(NOW)));
    let stored = setup.newest();
    assert_eq!(repository_of(&stored), (REPOSITORY, OWNER, NAME.to_owned()));
    assert_eq!(stored.user_id, setup.leader_id());
    assert_eq!(setup.request_lines().await, [KEYS, MINT]);
}

// Kills a grant that moves a project from the repository that holds it, by its link or by its
// access, when the person did not see that repository, one that changes anything on a refusal, and a
// Change repository that leaves the old link or the old access.
#[tokio::test]
async fn only_a_replacing_grant_moves_a_project() {
    for by_link in [true, false] {
        let answers = if by_link {
            // Each PUT asks the app about the link first, which is another repository's.
            vec![
                minted(OTHER_REPOSITORY, OWNER, OTHER_NAME),
                public(REPOSITORY, OWNER, NAME),
                minted(OTHER_REPOSITORY, OWNER, OTHER_NAME),
            ]
        } else {
            vec![
                public(OTHER_REPOSITORY, OWNER, OTHER_NAME),
                public(REPOSITORY, OWNER, NAME),
            ]
        };
        let setup = setup(answers).await;
        if by_link {
            setup.link(OTHER_REPOSITORY, OTHER_NAME);
        } else {
            setup.put_ok(name_alone(OTHER_NAME)).await;
        }
        let before = setup.accesses();
        let approved = setup.approve(Some(waiting(on_github(OTHER_NAME), true)));
        setup.clock.advance(1);

        let (status, json) = setup.put(name_alone(NAME)).await;

        assert_eq!(status, StatusCode::CONFLICT, "{json}");
        assert_eq!(error_code(&json), "ci_repository_mismatch");
        for text in [OTHER_NAME, NAME, "Change repository"] {
            assert!(message(&json).contains(text), "{json}");
        }
        assert_eq!(setup.accesses(), before);
        assert_eq!(setup.linked().is_some(), by_link);
        assert_eq!(setup.approved(), Some(approved));

        let access = setup.put_ok(replacing(name_alone(NAME))).await;
        assert_eq!(access.repository.to_string(), NAME);
        assert!(setup.linked().is_none());
        let reasons: Vec<_> = setup
            .accesses()
            .iter()
            .map(|access| access.end_reason)
            .collect();
        let expected: &[Option<CiAccessEnd>] = if by_link {
            &[None]
        } else {
            &[Some(CiAccessEnd::Replaced), None]
        };
        assert_eq!(reasons, expected);
    }
}

// Kills a Change repository that ends the old access or link before it knows that the server can
// give the new one.
#[tokio::test]
async fn a_replacement_that_cannot_be_given_changes_nothing() {
    let setup = setup(vec![
        public(OTHER_REPOSITORY, OWNER, OTHER_NAME),
        minted(OTHER_REPOSITORY, OWNER, OTHER_NAME),
        private(),
    ])
    .await;
    setup.put_ok(name_alone(OTHER_NAME)).await;
    setup.link(OTHER_REPOSITORY, OTHER_NAME);
    let before = setup.accesses();

    let (status, json) = setup.put(replacing(name_alone(NAME))).await;

    assert_eq!(status, StatusCode::BAD_REQUEST, "{json}");
    assert_eq!(error_code(&json), "ci_repository_unreadable");
    assert_eq!(setup.accesses(), before);
    let link = setup.linked().expect("No link");
    assert_eq!(u64::from(link.repository_id), OTHER_REPOSITORY);
    assert_eq!(link.full_name.to_string(), OTHER_NAME);
}

// Kills a Change repository that asks for the IDs again that the approval had, that keeps the facts
// of the old repository, or that forgets those of the new one, and one that fails and still ends the
// wait.
#[tokio::test]
async fn change_repository_gives_the_waiting_repository_the_project() {
    for (by_link, is_public) in [(true, true), (true, false), (false, true), (false, false)] {
        let held = |answer| {
            by_link
                .then(|| minted(REPOSITORY, OWNER, NAME))
                .into_iter()
                .chain([answer])
        };
        let answer = if is_public {
            public(OTHER_REPOSITORY, OWNER, OTHER_NAME)
        } else {
            private()
        };
        let mint = by_link.then(|| minted(REPOSITORY, OWNER, NAME));
        // The server keeps GitHub's answer for the second try
        let answers = (!by_link)
            .then(|| public(REPOSITORY, OWNER, NAME))
            .into_iter()
            .chain(held(answer))
            .chain(mint)
            .collect();
        let setup = setup(answers).await;
        if by_link {
            setup.link(REPOSITORY, NAME);
        } else {
            setup.put_ok(name_alone(NAME)).await;
        }
        let wanted = waiting(on_github(OTHER_NAME), !is_public);
        let before = setup.approve(Some(wanted.clone()));
        let accesses = setup.accesses();
        setup.clock.advance(1);

        let conn = &mut setup.server.db_conn();
        diesel::sql_query(
            "CREATE TRIGGER fail BEFORE INSERT ON ci_access BEGIN SELECT RAISE(ABORT, 'injected'); END",
        )
        .execute(conn)
        .expect("Failed to make the trigger");
        let (status, json) = setup.put(replacing(name_alone(OTHER_NAME))).await;
        assert!(
            status.is_client_error() || status.is_server_error(),
            "{json}"
        );
        assert_eq!(setup.approved().as_ref(), Some(&before), "{by_link}");
        assert_eq!(setup.accesses(), accesses, "{by_link}");
        assert_eq!(setup.linked().is_some(), by_link);
        diesel::sql_query("DROP TRIGGER fail")
            .execute(conn)
            .expect("Failed to drop the trigger");

        let access = setup.put_ok(replacing(name_alone(OTHER_NAME))).await;
        assert_eq!(access.repository.to_string(), OTHER_NAME);
        assert_eq!(
            repository_of(&setup.newest()),
            (OTHER_REPOSITORY, OWNER, OTHER_NAME.to_owned())
        );
        assert!(setup.linked().is_none());
        assert_eq!(
            setup.approved(),
            Some(QueryProjectSetup {
                default_branch: wanted.default_branch,
                directory: wanted.directory,
                push: wanted.push,
                progress: went_on(&before),
                ..bare(&before, OTHER_REPOSITORY, OTHER_NAME, setup.clock.now())
            }),
            "{by_link} {is_public}"
        );
    }
}

// Kills the IDs of the repository that waits, taken for another name or for another host, and a
// refusal that changes the setup.
#[tokio::test]
async fn the_ids_of_the_waiting_repository_count_for_its_own_name() {
    let elsewhere: RepositoryUrl = format!("https://git.example.com/{OTHER_NAME}")
        .parse()
        .expect("Invalid repository");
    for (wanted, name) in [
        (waiting(on_github(OTHER_NAME), false), OTHER_NAME),
        (waiting(on_github(OTHER_NAME), true), RENAMED),
        (waiting(elsewhere, true), OTHER_NAME),
    ] {
        let setup = setup(vec![minted(REPOSITORY, OWNER, NAME), private()]).await;
        setup.link(REPOSITORY, NAME);
        let before = setup.approve(Some(wanted));
        setup.clock.advance(1);

        let (status, json) = setup.put(replacing(name_alone(name))).await;

        assert_eq!(status, StatusCode::BAD_REQUEST, "{json}");
        assert_eq!(error_code(&json), "ci_repository_unreadable");
        assert_eq!(setup.approved(), Some(before));
        assert!(setup.linked().is_some());
        assert_eq!(setup.accesses(), []);
    }
}

// Kills a repository that waits and that is not found under its new name, or that is taken for a new
// one with its name.
#[tokio::test]
async fn the_waiting_repository_is_found_by_its_id() {
    for (id, name, is_found) in [
        (OTHER_REPOSITORY, RENAMED, true),
        (REPOSITORY, OTHER_NAME, false),
    ] {
        let setup = setup(vec![public(id, OWNER, name)]).await;
        let wanted = waiting(on_github(OTHER_NAME), true);
        let before = setup.approve(Some(wanted.clone()));

        setup.put_ok(name_alone(name)).await;

        let bare = bare(&before, id, name, setup.clock.now());
        let expected = if is_found {
            QueryProjectSetup {
                default_branch: wanted.default_branch,
                directory: wanted.directory,
                push: wanted.push,
                progress: went_on(&before),
                ..bare
            }
        } else {
            bare
        };
        assert_eq!(setup.approved(), Some(expected), "{name}");
    }
}

// Kills a grant that gives a repository what an approval said of another one, that takes it from the
// setup's own, that goes on with the setup of another one, that starts it again for its own or for
// the first one that it gets, or that makes a setup nobody approved.
#[tokio::test]
async fn a_setup_follows_the_repository_that_gets_the_access() {
    let own = setup(vec![private()]).await;
    let before = own.approve(None);
    own.clock.advance(1);
    own.put_ok(with_ids(NAME, REPOSITORY, OWNER)).await;
    assert_eq!(
        own.approved(),
        Some(QueryProjectSetup {
            repository_id: Some(repository_id(REPOSITORY)),
            progress: went_on(&before),
            modified: own.clock.now(),
            ..before
        })
    );

    // The approval that waits is the newest one, so the repository that held the project is another
    for (name, id) in [(NAME, REPOSITORY), (RENAMED, 1)] {
        let other = setup(vec![private()]).await;
        let before = other.approve(Some(waiting(on_github(OTHER_NAME), true)));
        other.clock.advance(1);
        other.put_ok(with_ids(name, id, OWNER)).await;
        let expected = bare(&before, id, name, other.clock.now());
        assert_eq!(other.approved(), Some(expected), "{name}");
    }

    // A checkout with no remote, which got one later
    let first = setup(vec![private()]).await;
    let before = QueryProjectSetup {
        repository: None,
        repository_url: None,
        ..first.approve(None)
    };
    first.write(&before);
    first.clock.advance(1);
    first.put_ok(with_ids(NAME, REPOSITORY, OWNER)).await;
    let expected = QueryProjectSetup {
        progress: went_on(&before),
        ..bare(&before, REPOSITORY, NAME, first.clock.now())
    };
    assert_eq!(first.approved(), Some(expected));

    let none = setup(vec![private()]).await;
    none.put_ok(with_ids(NAME, REPOSITORY, OWNER)).await;
    assert_eq!(none.approved(), None);
}

/// The access that a renamed repository had before.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Earlier {
    Unused,
    Used,
    /// It ended after the approval.
    Ended,
    /// It ended before the approval, which did not know that it was of the approved repository.
    Older,
}

// Kills a rename that costs the setup what it says of the repository, and a new repository that gets
// it with the old name.
#[tokio::test]
async fn a_rename_keeps_what_the_setup_says_of_the_repository() {
    for (earlier, id, name, keeps) in [
        (Earlier::Unused, REPOSITORY, RENAMED, true),
        (Earlier::Used, REPOSITORY, RENAMED, true),
        (Earlier::Ended, REPOSITORY, RENAMED, true),
        (Earlier::Older, REPOSITORY, RENAMED, false),
        (Earlier::Unused, OTHER_REPOSITORY, NAME, false),
        (Earlier::Used, OTHER_REPOSITORY, NAME, false),
        (Earlier::Ended, OTHER_REPOSITORY, NAME, false),
    ] {
        let setup = setup(vec![
            public(REPOSITORY, OWNER, NAME),
            signing_keys(),
            public(id, OWNER, name),
        ])
        .await;
        setup.put_ok(name_alone(NAME)).await;
        if earlier == Earlier::Older {
            setup.remove().await;
            setup.clock.advance(1);
        }
        let before = setup.approve(None);
        if earlier == Earlier::Used {
            setup.use_access();
        }
        if earlier == Earlier::Ended {
            setup.remove().await;
        }
        // GitHub's answer for the old name is held for 10 minutes, and its keys for 5
        setup.clock.advance(11 * 60);

        setup.put_ok(replacing(name_alone(name))).await;

        let now = setup.clock.now();
        let bare = bare(&before, id, name, now);
        let expected = if keeps {
            QueryProjectSetup {
                repository_url: bare.repository_url,
                repository_id: bare.repository_id,
                progress: went_on(&before),
                modified: now,
                ..before
            }
        } else {
            bare
        };
        assert_eq!(setup.approved(), Some(expected), "{earlier:?} {name}");
    }
}

/// What a project had before a person linked another repository to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Had {
    /// Nothing, since its CI uses a key.
    Key,
    Removed,
    Unused,
}

// Kills a link that leaves the setup with the repository of before, a grant after it that starts the
// setup again, an access that ended before the link and still says which repository the setup is of,
// and a link that is refused and still moves the setup.
#[tokio::test]
async fn a_link_to_another_repository_starts_the_setup_again() {
    for had in [Had::Key, Had::Removed, Had::Unused] {
        for has_grant in [true, false] {
            let case = format!("{had:?} {has_grant}");
            let keys = (had == Had::Unused).then(signing_keys);
            let answers = (had != Had::Key)
                .then(|| public(REPOSITORY, OWNER, NAME))
                .into_iter()
                .chain(keys)
                .chain([minted(OTHER_REPOSITORY, OWNER, OTHER_NAME)])
                .collect();
            let setup = setup(answers).await;
            if had != Had::Key {
                setup.put_ok(name_alone(NAME)).await;
            }
            let before = setup.approve(None);
            if had != Had::Key {
                let (status, body) = setup
                    .put_link(&setup.leader.token, OTHER_REPOSITORY, OTHER_NAME)
                    .await;
                assert_eq!(status, StatusCode::CONFLICT, "{case}: {body}");
                assert_eq!(setup.approved().as_ref(), Some(&before), "{case}");
            }
            match had {
                Had::Key => {},
                Had::Removed => setup.remove().await,
                Had::Unused => setup.clock.advance(7 * DAY),
            }

            setup.put_link_ok(OTHER_REPOSITORY, OTHER_NAME).await;

            let linked = bare(&before, OTHER_REPOSITORY, OTHER_NAME, setup.clock.now());
            assert_eq!(setup.approved().as_ref(), Some(&linked), "{case}");
            setup.clock.advance(1);
            if has_grant {
                setup.put_ok(name_alone(OTHER_NAME)).await;
                let granted = QueryProjectSetup {
                    modified: setup.clock.now(),
                    ..linked.clone()
                };
                assert_eq!(setup.approved(), Some(granted), "{case}");
            }

            // Without the link too, the project is that of the repository that a person linked last
            setup.unlink(&setup.leader.token).await;
            let view = setup.view().await;
            assert_eq!(view["repository"], on_github(OTHER_NAME).as_ref(), "{case}");
            setup.clock.advance(1);
            setup.put_link_ok(OTHER_REPOSITORY, OTHER_NAME).await;
            let again = QueryProjectSetup {
                modified: setup.clock.now(),
                ..linked
            };
            assert_eq!(setup.approved(), Some(again), "{case}");
        }
    }
}

// Kills a link to the setup's own repository, by its key or by its ID, that starts the setup again,
// that leaves the refusal or what GitHub said of the app, or that forgets what the approval said, its
// name of the repository among it.
#[tokio::test]
async fn a_link_to_the_setups_own_repository_goes_on_with_it() {
    for (has_access, full_name) in [(false, NAME), (false, "Octo-Cat/Repo"), (true, RENAMED)] {
        let setup = setup(vec![public(REPOSITORY, OWNER, NAME)]).await;
        if has_access {
            setup.put_ok(name_alone(NAME)).await;
        }
        let before = setup.approve(None);
        setup.clock.advance(1);

        setup.put_link_ok(REPOSITORY, full_name).await;

        let expected = QueryProjectSetup {
            repository_url: Some(on_github(full_name)),
            repository_id: Some(repository_id(REPOSITORY)),
            install_requested: None,
            installed: None,
            progress: went_on(&before),
            modified: setup.clock.now(),
            ..before
        };
        assert_eq!(setup.approved(), Some(expected), "{full_name}");
    }

    // A checkout with no remote, which got one later
    for has_link in [false, true] {
        let setup = setup(Vec::new()).await;
        let before = QueryProjectSetup {
            repository: None,
            repository_url: None,
            ..setup.approve(None)
        };
        setup.write(&before);
        if has_link {
            setup.link(REPOSITORY, NAME);
        }
        setup.clock.advance(1);
        setup.put_link_ok(REPOSITORY, NAME).await;
        let expected = QueryProjectSetup {
            progress: went_on(&before),
            ..bare(&before, REPOSITORY, NAME, setup.clock.now())
        };
        assert_eq!(setup.approved(), Some(expected), "{has_link}");
    }
}

// Another repository holds the project by its link or by its access. Kills a link that ends the wait
// for the repository that holds the project already, also under its new name, one that goes on
// waiting once the waiting repository or a third one is linked, and one that starts the setup of the
// waiting one again.
#[tokio::test]
async fn a_link_while_a_repository_waits() {
    for has_ids in [true, false] {
        let wanted = waiting(on_github(OTHER_NAME), has_ids);

        for by_access in [true, false] {
            for full_name in [NAME, RENAMED] {
                let setup = setup(vec![public(REPOSITORY, OWNER, NAME)]).await;
                if by_access {
                    setup.put_ok(name_alone(NAME)).await;
                } else {
                    setup.link(REPOSITORY, NAME);
                }
                let before = setup.approve(Some(wanted.clone()));
                setup.clock.advance(1);
                setup.put_link_ok(REPOSITORY, full_name).await;
                assert_eq!(setup.approved(), Some(before), "{by_access} {full_name}");
            }
        }

        let ends = setup(Vec::new()).await;
        ends.link(REPOSITORY, NAME);
        let before = ends.approve(Some(wanted.clone()));
        ends.clock.advance(1);
        ends.put_link_ok(OTHER_REPOSITORY, OTHER_NAME).await;
        let expected = QueryProjectSetup {
            default_branch: wanted.default_branch.clone(),
            directory: wanted.directory.clone(),
            push: wanted.push,
            progress: went_on(&before),
            ..bare(&before, OTHER_REPOSITORY, OTHER_NAME, ends.clock.now())
        };
        assert_eq!(ends.approved(), Some(expected), "{has_ids}");

        let third = setup(Vec::new()).await;
        third.link(REPOSITORY, NAME);
        let before = third.approve(Some(wanted));
        third.clock.advance(1);
        third.put_link_ok(THIRD, THIRD_NAME).await;
        let expected = bare(&before, THIRD, THIRD_NAME, third.clock.now());
        assert_eq!(third.approved(), Some(expected), "{has_ids}");
    }
}

/// How the access of the repository that held the project stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stopped {
    Removed,
    RanOut,
}

/// What a person does after a link has ended the wait, and is gone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Then {
    LinkAgain,
    Grant,
    /// A link of the repository that held the project.
    LinkHolder,
}

// The repository that held the project lost its access after the other one was approved. Kills an ID
// of that access which stands for the repository that was linked since, also once the link is gone: a
// project that names the holder again, a setup that starts again for its own repository, one that
// gives the holder the baseline of the other, and a link that moves the time of the approval.
#[tokio::test]
async fn a_link_that_ends_the_wait_has_the_id_of_the_setups_repository() {
    for stopped in [Stopped::Removed, Stopped::RanOut] {
        for then in [Then::LinkAgain, Then::Grant, Then::LinkHolder] {
            let case = format!("{stopped:?} {then:?}");
            let setup = setup(vec![public(OTHER_REPOSITORY, OWNER, OTHER_NAME)]).await;
            insert_access(&setup);
            let wanted = waiting(on_github(OTHER_NAME), true);
            let before = setup.approve(Some(wanted.clone()));
            match stopped {
                Stopped::Removed => setup.remove().await,
                Stopped::RanOut => setup.clock.advance(7 * DAY),
            }

            setup.put_link_ok(OTHER_REPOSITORY, OTHER_NAME).await;

            let now = setup.clock.now();
            let linked = QueryProjectSetup {
                default_branch: wanted.default_branch,
                directory: wanted.directory,
                push: wanted.push,
                progress: went_on(&before),
                ..bare(&before, OTHER_REPOSITORY, OTHER_NAME, now)
            };
            assert_eq!(setup.approved().as_ref(), Some(&linked), "{case}");

            setup.clock.advance(1);
            setup.unlink(&setup.leader.token).await;
            let view = setup.view().await;
            assert_eq!(view["repository"], on_github(OTHER_NAME).as_ref(), "{case}");
            assert_eq!(view["directory"], "other", "{case}");
            setup.clock.advance(1);
            match then {
                Then::LinkAgain => setup.put_link_ok(OTHER_REPOSITORY, OTHER_NAME).await,
                Then::Grant => {
                    setup.put_ok(name_alone(OTHER_NAME)).await;
                },
                Then::LinkHolder => setup.put_link_ok(REPOSITORY, NAME).await,
            }

            let now = setup.clock.now();
            let expected = match then {
                Then::LinkAgain => QueryProjectSetup {
                    modified: now,
                    ..linked
                },
                // The app still holds the repository
                Then::Grant => QueryProjectSetup {
                    installed: Some(at(now.timestamp() - 1)),
                    modified: now,
                    ..linked
                },
                Then::LinkHolder => bare(&linked, REPOSITORY, NAME, now),
            };
            assert_eq!(setup.approved(), Some(expected), "{case}");
        }
    }

    // The grant that follows the link in the same second
    let setup = setup(vec![minted(OTHER_REPOSITORY, OWNER, OTHER_NAME)]).await;
    insert_access(&setup);
    let before = setup.approve(Some(waiting(on_github(OTHER_NAME), true)));
    setup.clock.advance(1);
    setup.remove().await;
    setup.put_link_ok(OTHER_REPOSITORY, OTHER_NAME).await;
    let linked = setup.approved();
    assert_eq!(
        linked.as_ref().map(|setup| &setup.progress),
        Some(&went_on(&before))
    );
    setup.put_ok(name_alone(OTHER_NAME)).await;
    assert_eq!(setup.approved(), linked);
}

// Kills a grant to the repository that holds the project which leaves another one waiting, as a link
// to it does, or that gives it the baseline of the one that waited.
#[tokio::test]
async fn a_grant_to_the_holder_ends_the_wait() {
    let setup = setup(vec![minted(REPOSITORY, OWNER, NAME)]).await;
    setup.link(REPOSITORY, NAME);
    let before = setup.approve(Some(waiting(on_github(OTHER_NAME), true)));
    setup.clock.advance(1);
    setup.put_ok(name_alone(NAME)).await;
    let expected = bare(&before, REPOSITORY, NAME, setup.clock.now());
    assert_eq!(setup.approved(), Some(expected));
}

// Kills a link to a mirror that takes the setup from a repository on another host, by the name or by
// the ID of the mirror, a grant to the mirror that does not, and what the approval said of the one
// that is shown for the other.
#[tokio::test]
async fn a_repository_on_another_host_keeps_its_setup_beside_a_mirror() {
    let elsewhere: RepositoryUrl = ELSEWHERE.parse().expect("Invalid repository");
    let setup = setup(vec![minted(REPOSITORY, OWNER, RENAMED), private()]).await;
    let before = QueryProjectSetup {
        repository: Some(elsewhere.key()),
        repository_url: Some(elsewhere),
        ..setup.approve(None)
    };
    setup.write(&before);
    setup.clock.advance(1);
    for full_name in [NAME, RENAMED] {
        setup.put_link_ok(REPOSITORY, full_name).await;
        assert_eq!(setup.approved().as_ref(), Some(&before), "{full_name}");
        let view = setup.view().await;
        assert!(view.get("default_branch").is_none(), "{view}");
    }
    setup.unlink(&setup.leader.token).await;
    assert_eq!(setup.approved().as_ref(), Some(&before));
    assert_eq!(setup.view().await["repository"], ELSEWHERE);

    setup.put_link_ok(REPOSITORY, NAME).await;
    setup.put_ok(name_alone(RENAMED)).await;
    let expected = bare(&before, REPOSITORY, RENAMED, setup.clock.now());
    assert_eq!(setup.approved(), Some(expected));

    // One that waits on another host goes on waiting, whichever repository is linked
    let waits = self::setup(Vec::new()).await;
    waits.link(REPOSITORY, NAME);
    let wanted = waiting(ELSEWHERE.parse().expect("Invalid repository"), false);
    let before = waits.approve(Some(wanted));
    waits.clock.advance(1);
    for (repository, full_name) in [(REPOSITORY, NAME), (THIRD, THIRD_NAME)] {
        waits.put_link_ok(repository, full_name).await;
        assert_eq!(waits.approved().as_ref(), Some(&before), "{full_name}");
    }
}

// GitHub answers the approved name with the repository's new one, and no row has its ID. Kills a
// grant that takes it for another repository, and one that forgets the name of the git remotes.
#[tokio::test]
async fn a_grant_by_the_old_name_goes_on_with_the_setup() {
    let own = setup(vec![public(REPOSITORY, OWNER, RENAMED)]).await;
    let before = own.approve(None);
    own.clock.advance(1);
    own.put_ok(name_alone("Octo-Cat/Repo")).await;
    let expected = QueryProjectSetup {
        repository_url: Some(on_github(RENAMED)),
        repository_id: Some(repository_id(REPOSITORY)),
        progress: went_on(&before),
        modified: own.clock.now(),
        ..before
    };
    assert_eq!(own.approved(), Some(expected));

    let waits = setup(vec![
        minted(REPOSITORY, OWNER, NAME),
        public(OTHER_REPOSITORY, OWNER, RENAMED),
    ])
    .await;
    waits.link(REPOSITORY, NAME);
    let wanted = waiting(on_github(OTHER_NAME), false);
    let before = waits.approve(Some(wanted.clone()));
    waits.clock.advance(1);
    waits.put_ok(replacing(name_alone(OTHER_NAME))).await;
    let expected = QueryProjectSetup {
        repository: Some(on_github(OTHER_NAME).key()),
        default_branch: wanted.default_branch,
        directory: wanted.directory,
        push: wanted.push,
        progress: went_on(&before),
        ..bare(&before, OTHER_REPOSITORY, RENAMED, waits.clock.now())
    };
    assert_eq!(waits.approved(), Some(expected));
}

// Kills a renamed repository that starts its setup again, and a grant or a link by the new name that
// takes the old one from the setup, which the git remotes still have.
#[tokio::test]
async fn a_linked_repository_keeps_its_setup_after_a_rename() {
    let setup = setup(vec![minted(REPOSITORY, OWNER, RENAMED)]).await;
    setup.link(REPOSITORY, NAME);
    let before = setup.approve(None);
    setup.clock.advance(1);
    setup.put_ok(name_alone(RENAMED)).await;
    let granted = QueryProjectSetup {
        repository_url: Some(on_github(RENAMED)),
        progress: went_on(&before),
        modified: setup.clock.now(),
        ..before
    };
    assert_eq!(setup.approved().as_ref(), Some(&granted));
    setup.put_link_ok(REPOSITORY, RENAMED).await;
    let linked = QueryProjectSetup {
        install_requested: None,
        installed: None,
        ..granted
    };
    assert_eq!(setup.approved(), Some(linked));
    for (name, is_found) in [(NAME, true), (RENAMED, true), (OTHER_NAME, false)] {
        assert_eq!(setup.is_found_by(name).await, is_found, "{name}");
    }
}

// Kills an unlink that forgets that the app holds the repository, one that says so of a link that
// the app had lost, and one that speaks of another repository than the setup's own.
#[tokio::test]
async fn an_unlink_says_whether_the_app_is_there() {
    let setup = setup(Vec::new()).await;
    let token = &setup.leader.token;
    let before = setup.approve(None);
    let app = |setup: &Setup| {
        let QueryProjectSetup {
            install_requested,
            installed,
            ..
        } = setup.approved().expect("No setup");
        (install_requested, installed)
    };
    setup.clock.advance(1);
    setup.put_link_ok(REPOSITORY, NAME).await;
    assert_eq!(app(&setup), (None, None));
    let linked = setup.approved().expect("No setup");

    setup.clock.advance(1);
    setup.unlink(token).await;
    let now = setup.clock.now();
    let unlinked = QueryProjectSetup {
        installed: Some(now),
        modified: now,
        ..linked
    };
    assert_eq!(setup.approved().as_ref(), Some(&unlinked));
    // There is nothing to unlink any more
    setup.clock.advance(1);
    setup.unlink(token).await;
    assert_eq!(setup.approved(), Some(unlinked));

    setup.put_link_ok(REPOSITORY, NAME).await;
    assert_eq!(app(&setup), (None, None));

    for action in ["deleted", "suspend"] {
        setup.link(REPOSITORY, NAME);
        setup.write(&before);
        setup
            .deliver("installation", installation_event(action))
            .await;
        assert_eq!(
            setup.linked().expect("No link").status,
            LinkedRepositoryStatus::Disconnected
        );
        setup.unlink(token).await;
        assert_eq!(app(&setup), (None, None), "{action}");
        let after = setup.approved().expect("No setup");
        assert_eq!(after.progress, before.progress, "{action}");
    }

    // The link is the one of the repository that holds the project, and another one waits
    let waits = QueryProjectSetup {
        wanted: Some(StoredJson(waiting(on_github(OTHER_NAME), true))),
        ..before
    };
    for action in [None, Some("deleted")] {
        setup.link(REPOSITORY, NAME);
        setup.write(&waits);
        if let Some(action) = action {
            setup
                .deliver("installation", installation_event(action))
                .await;
        }
        setup.unlink(token).await;
        assert_eq!(setup.approved().as_ref(), Some(&waits), "{action:?}");
    }

    // It is the one of the repository that waits, and the row's own one keeps its name
    setup.write(&waits);
    setup.link(OTHER_REPOSITORY, OTHER_NAME);
    setup.unlink(token).await;
    let now = setup.clock.now();
    let unlinked = QueryProjectSetup {
        install_requested: None,
        installed: Some(now),
        modified: now,
        ..waits
    };
    assert_eq!(setup.approved(), Some(unlinked));

    diesel::delete(schema::project_setup::table)
        .execute(&mut setup.server.db_conn())
        .expect("Failed to delete the setup");
    setup.link(REPOSITORY, NAME);
    setup.unlink(token).await;
    assert_eq!(setup.approved(), None);
}

// Kills a mint whose new name the setup does not get, or that hides the runs which came under the old
// one, an unlink that gives the setup an older name than it has or after which one of its 2 names finds
// no project, also while another repository waits, and a setup that starts again at the next link.
#[tokio::test]
async fn an_unlink_keeps_the_newest_name() {
    for (case, approved, linked, is_minted) in [
        ("the app gave the link its new name", NAME, NAME, true),
        ("a person approved the new name", RENAMED, NAME, false),
    ] {
        let setup = setup(Vec::new()).await;
        setup.link(REPOSITORY, linked);
        let before = QueryProjectSetup {
            repository: Some(on_github(approved).key()),
            repository_url: Some(on_github(approved)),
            ..setup.approve(None)
        };
        setup.write(&before);
        if is_minted {
            let link = setup.linked().expect("No link");
            link.write_full_name(
                &mut setup.server.db_conn(),
                setup.server.context().github_actions.host(),
                &RENAMED.parse().expect("Invalid name"),
            )
            .expect("Failed to write the name");
        } else {
            setup.uninstall().await;
        }
        let stored = setup.approved().expect("No setup");
        assert_eq!(stored.repository, before.repository, "{case}");
        assert_eq!(stored.repository_url, Some(on_github(RENAMED)), "{case}");
        let view = setup.view().await;
        assert_eq!(view["repository"], on_github(RENAMED).as_ref(), "{case}");

        setup.clock.advance(1);
        setup.unlink(&setup.leader.token).await;
        let now = setup.clock.now();
        let unlinked = QueryProjectSetup {
            repository_url: Some(on_github(RENAMED)),
            install_requested: None,
            installed: is_minted.then_some(now),
            modified: now,
            ..before
        };
        assert_eq!(setup.approved().as_ref(), Some(&unlinked), "{case}");
        for name in [approved, RENAMED] {
            assert!(setup.is_found_by(name).await, "{case}: {name}");
        }

        setup.put_link_ok(REPOSITORY, RENAMED).await;
        let relinked = QueryProjectSetup {
            installed: None,
            progress: went_on(&unlinked),
            ..unlinked
        };
        assert_eq!(setup.approved(), Some(relinked), "{case}");
    }

    // The link of the repository that holds the project has the new name, and another one waits
    let setup = setup(Vec::new()).await;
    setup.link(REPOSITORY, NAME);
    setup.approve(Some(waiting(on_github(OTHER_NAME), true)));
    let link = setup.linked().expect("No link");
    link.write_full_name(
        &mut setup.server.db_conn(),
        setup.server.context().github_actions.host(),
        &RENAMED.parse().expect("Invalid name"),
    )
    .expect("Failed to write the name");
    setup.unlink(&setup.leader.token).await;
    for name in [NAME, RENAMED] {
        assert!(setup.is_found_by(name).await, "{name}");
    }
}

// Kills a new name that waits for another process with the database once for the link and again for the
// setup, with the API's writer in its hands.
#[tokio::test]
async fn a_new_name_waits_once_for_a_locked_database() {
    const WAIT: Duration = Duration::from_secs(2);
    let setup = setup_with(Vec::new(), |_| TestServerOptions {
        busy_timeout: Some(WAIT),
        ..TestServerOptions::default()
    })
    .await;
    setup.link(REPOSITORY, NAME);
    let before = setup.approve(None);
    let link = setup.linked().expect("No link");
    let context = setup.server.context();
    let renamed = RENAMED.parse().expect("Invalid name");
    let write = async || {
        let conn = &mut *context.database.connection.lock().await;
        link.write_full_name(conn, context.github_actions.host(), &renamed)
    };

    let lock = setup.server.hold_the_write_lock();
    let started = Instant::now();
    let error = write().await.expect_err("The database was not locked");
    let waited = started.elapsed();
    assert!(waited < WAIT + WAIT / 2, "{waited:?}");
    assert!(error.to_string().contains("locked"), "{error}");
    drop(lock);
    assert_eq!(setup.approved(), Some(before));

    assert!(write().await.expect("Failed to write the name"));
    assert_eq!(setup.linked().expect("No link").full_name, renamed);
    let stored = setup.approved().expect("No setup");
    assert_eq!(stored.repository_url, Some(on_github(RENAMED)));
}

/// The setup once a refused press or a job has shown the name of its new owner. The runs under the
/// approved name stay the setup's own.
fn shown_moved(before: QueryProjectSetup, now: DateTime) -> QueryProjectSetup {
    QueryProjectSetup {
        repository_url: Some(on_github(TRANSFERRED)),
        modified: now,
        ..before
    }
}

/// The setup once its repository has the access under the name of its new owner.
fn moved(before: QueryProjectSetup, now: DateTime) -> QueryProjectSetup {
    QueryProjectSetup {
        repository_url: Some(on_github(TRANSFERRED)),
        repository_id: Some(repository_id(REPOSITORY)),
        progress: went_on(&before),
        modified: now,
        ..before
    }
}

// Kills an owner's old name that the project keeps for ever: every press by it is refused, and no
// row has another one. Kills a job that gives the new owner access, a setup that loses its baseline,
// and one that forgets the name of the approval, which its runs have.
#[tokio::test]
async fn a_new_owner_gets_access_by_the_name_that_github_signed() {
    for is_used in [true, false] {
        let setup = setup(vec![
            public(REPOSITORY, OWNER, NAME),
            public(REPOSITORY, OTHER_OWNER, TRANSFERRED),
        ])
        .await;
        setup.put_ok(name_alone(NAME)).await;
        if is_used {
            setup.use_access();
        }
        let before = setup.approve(None);
        setup.clock.advance(1);

        setup.transfer().await;

        let shown = setup.shown().await.expect("No access");
        assert_eq!(shown.repository.to_string(), TRANSFERRED, "{is_used}");
        assert_eq!(shown.end_reason, Some(CiAccessEnd::OwnerChanged));
        assert_eq!(setup.accesses().len(), 1, "{is_used}");
        let shown = shown_moved(before.clone(), setup.clock.now());
        assert_eq!(setup.approved(), Some(shown), "{is_used}");
        setup
            .assert_refused(&transferred(), StatusCode::NOT_FOUND, "ci_access_not_found")
            .await;

        setup.put_ok(name_alone(TRANSFERRED)).await;
        let expected = moved(before, setup.clock.now());
        assert_eq!(setup.approved(), Some(expected), "{is_used}");
        setup.exchange_ok(&transferred()).await;
    }
}

// No job has shown the transfer. Kills a press that is refused for ever by the old name, a refusal
// that opens the project, one that names the new owner in a row of another repository, and one that
// starts the setup again.
#[tokio::test]
async fn a_refused_press_brings_the_name_of_the_new_owner() {
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Has {
        Access,
        Link,
        /// The setup alone knows it.
        Id,
        Nothing,
    }
    for has in [Has::Access, Has::Link, Has::Id, Has::Nothing] {
        let setup = setup(vec![
            public(THIRD, OTHER_OWNER, "hubot/third"),
            public(REPOSITORY, OTHER_OWNER, TRANSFERRED),
            public(REPOSITORY, OTHER_OWNER, TRANSFERRED),
        ])
        .await;
        match has {
            Has::Access => insert_access(&setup),
            Has::Link => setup.link(REPOSITORY, NAME),
            Has::Id | Has::Nothing => {},
        }
        let before = QueryProjectSetup {
            repository_id: (has != Has::Nothing).then(|| repository_id(REPOSITORY)),
            ..setup.approve(None)
        };
        setup.write(&before);
        match has {
            Has::Access => setup.remove().await,
            Has::Link => setup.uninstall().await,
            Has::Id | Has::Nothing => {},
        }
        setup.clock.advance(1);
        let name = |setup: &Setup| match has {
            Has::Access => setup.newest().full_name.to_string(),
            Has::Link => setup.linked().expect("No link").full_name.to_string(),
            Has::Id | Has::Nothing => NAME.to_owned(),
        };

        // The transfer of a repository that is none of the project's
        setup.put_moved(name_alone(THIRD_NAME), "hubot/third").await;
        assert_eq!(name(&setup), NAME, "{has:?}");
        assert_eq!(setup.approved().as_ref(), Some(&before), "{has:?}");

        setup.put_moved(name_alone(NAME), TRANSFERRED).await;
        let renamed = if matches!(has, Has::Access | Has::Link) {
            assert_eq!(name(&setup), TRANSFERRED, "{has:?}");
            shown_moved(before.clone(), setup.clock.now())
        } else {
            QueryProjectSetup {
                progress: before.progress.clone(),
                ..moved(before.clone(), setup.clock.now())
            }
        };
        assert_eq!(setup.approved(), Some(renamed), "{has:?}");
        assert!(
            setup
                .accesses()
                .iter()
                .all(|access| !access.is_live(setup.clock.now())),
            "{has:?}"
        );

        setup.put_ok(name_alone(TRANSFERRED)).await;
        let expected = moved(before, setup.clock.now());
        assert_eq!(setup.approved(), Some(expected), "{has:?}");
        setup.exchange_ok(&transferred()).await;
    }
}

// Kills a Change repository that sends the old name each time, a new name that is stored for a
// repository that a person did not press for, one that ends the wait or changes the repository that
// holds the project, and an owner that stays the old one.
#[tokio::test]
async fn the_repository_that_waits_can_have_a_new_owner() {
    const MOVED: &str = "hubot/other";
    for has_ids in [true, false] {
        for pressed in ["Octo-Cat/Other", THIRD_NAME] {
            let case = format!("{has_ids} {pressed}");
            // By its ID, the press can have any name that leads to the repository
            let is_told = has_ids || pressed != THIRD_NAME;
            let setup = setup(vec![
                minted(REPOSITORY, OWNER, NAME),
                public(OTHER_REPOSITORY, OTHER_OWNER, MOVED),
                minted(REPOSITORY, OWNER, NAME),
                public(OTHER_REPOSITORY, OTHER_OWNER, MOVED),
            ])
            .await;
            setup.link(REPOSITORY, NAME);
            let wanted = waiting(on_github(OTHER_NAME), has_ids);
            let before = setup.approve(Some(wanted.clone()));
            setup.clock.advance(1);

            setup.put_moved(replacing(name_alone(pressed)), MOVED).await;

            let link = setup.linked().expect("No link");
            assert_eq!(link.full_name.to_string(), NAME, "{case}");
            assert_eq!(setup.accesses(), [], "{case}");
            let expected = if is_told {
                QueryProjectSetup {
                    wanted: Some(StoredJson(SetupWanted {
                        repository: on_github(MOVED),
                        repository_id: Some(OTHER_REPOSITORY.try_into().expect("Invalid ID")),
                        owner_id: Some(OTHER_OWNER.try_into().expect("Invalid ID")),
                        ..wanted.clone()
                    })),
                    modified: setup.clock.now(),
                    ..before.clone()
                }
            } else {
                before.clone()
            };
            assert_eq!(setup.approved(), Some(expected), "{case}");
            if !is_told {
                continue;
            }

            setup.put_ok(replacing(name_alone(MOVED))).await;
            let expected = QueryProjectSetup {
                default_branch: wanted.default_branch,
                directory: wanted.directory,
                push: wanted.push,
                progress: went_on(&before),
                ..bare(&before, OTHER_REPOSITORY, MOVED, setup.clock.now())
            };
            assert_eq!(setup.approved(), Some(expected), "{case}");
        }
    }

    // The row has the repository that held the project, which is not the one that the person means
    let setup = setup(vec![public(REPOSITORY, OTHER_OWNER, TRANSFERRED)]).await;
    let before = setup.approve(Some(waiting(on_github(OTHER_NAME), true)));
    setup.clock.advance(1);
    setup.put_moved(name_alone(NAME), TRANSFERRED).await;
    assert_eq!(setup.approved(), Some(before));

    // The IDs of a repository on another host are not GitHub's
    let elsewhere = waiting(ELSEWHERE.parse().expect("Invalid repository"), true);
    let setup = self::setup(vec![public(OTHER_REPOSITORY, OTHER_OWNER, MOVED)]).await;
    let before = setup.approve(Some(elsewhere));
    setup.put_moved(name_alone(OTHER_NAME), MOVED).await;
    assert_eq!(setup.approved(), Some(before));
}

// Only a job shows the transfer of a private repository, and the server cannot read it. Kills an
// access by the IDs of the old owner, by the new name, or by the old one that an older row has, and
// a link through the app at the new owner that costs the setup its baseline.
#[tokio::test]
async fn a_private_repository_of_a_new_owner_needs_the_app() {
    let setup = setup(vec![
        private(),
        private(),
        minted(REPOSITORY, OTHER_OWNER, TRANSFERRED),
    ])
    .await;
    setup.put_ok(with_ids(NAME, REPOSITORY, OWNER)).await;
    setup.remove().await;
    setup.put_ok(with_ids(NAME, REPOSITORY, OWNER)).await;
    setup.use_access();
    let before = setup.approve(None);
    setup.clock.advance(1);
    setup.transfer().await;
    let accesses = setup.accesses();

    for full_name in [TRANSFERRED, NAME] {
        let (status, json) = setup.put(name_alone(full_name)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{full_name}: {json}");
        assert_eq!(error_code(&json), "ci_repository_unreadable", "{full_name}");
        assert_eq!(setup.accesses(), accesses, "{full_name}");
    }

    setup.put_link_ok(REPOSITORY, TRANSFERRED).await;
    let linked = QueryProjectSetup {
        install_requested: None,
        installed: None,
        ..moved(before, setup.clock.now())
    };
    assert_eq!(setup.approved().as_ref(), Some(&linked));
    setup.clock.advance(1);
    setup.put_ok(name_alone(TRANSFERRED)).await;
    let granted = QueryProjectSetup {
        modified: setup.clock.now(),
        ..linked
    };
    assert_eq!(setup.approved(), Some(granted));
    setup.exchange_ok(&transferred()).await;
}

// Kills a refused press that gives a live access another name, whose first job must show the name that
// a person approved, and one after which the new name finds no project.
#[tokio::test]
async fn a_live_access_takes_no_name_from_a_refused_press() {
    let setup = setup(vec![public(REPOSITORY, OTHER_OWNER, TRANSFERRED)]).await;
    insert_access(&setup);
    let before = setup.approve(None);
    let access = setup.newest();
    setup.clock.advance(1);

    setup.put_moved(name_alone(NAME), TRANSFERRED).await;

    assert_eq!(setup.accesses(), [access]);
    let shown = shown_moved(before, setup.clock.now());
    assert_eq!(setup.approved(), Some(shown));
    for name in [NAME, TRANSFERRED] {
        assert!(setup.is_found_by(name).await, "{name}");
    }
    setup
        .assert_refused(
            &[("repository", RENAMED)],
            StatusCode::FORBIDDEN,
            "ci_access_name_mismatch",
        )
        .await;
    setup.exchange_ok(&[]).await;
}

/// What the server knows about the repository after it asked its GitHub.
async fn read(
    setup: &Setup,
    project_id: Option<ProjectId>,
    approved: serde_json::Value,
) -> Result<(u64, u64, String), NoCiGrant> {
    let approved: JsonNewCiAccess = serde_json::from_value(approved).expect("Invalid body");
    let leader = QueryUser::get(&mut setup.server.db_conn(), setup.leader_id()).expect("No user");
    CiGrant::read(setup.server.context(), project_id, &leader, &approved)
        .await
        .expect("Failed to read")
        .map(|CiGrantRead { grant, .. }| {
            assert_eq!(grant.user_id, setup.leader_id(), "who approved it");
            assert_eq!(
                &grant.issuer,
                setup.server.context().github_actions.issuer(),
                "the issuer"
            );
            (
                grant.repository_id.into(),
                grant.owner_id.into(),
                grant.full_name.to_string(),
            )
        })
}

/// The refusal of the approved repository since [`OTHER_OWNER`] has it.
fn repository_moved() -> NoCiGrant {
    NoCiGrant::RepositoryMoved(GitHubRepositoryNow {
        id: REPOSITORY.try_into().expect("An ID"),
        owner_id: OTHER_OWNER.try_into().expect("An ID"),
        full_name: TRANSFERRED.parse().expect("A name"),
    })
}

// Kills IDs from the request that win over the ones GitHub answers, that count without a real 404,
// or of which one counts alone, a rename that is refused, and a repository of another owner that is
// not, however the person approved its name.
#[tokio::test]
async fn github_says_which_repository_a_name_is() {
    let moved = || Err(repository_moved());
    let found = |id: u64, owner: u64, full_name: &str| Ok((id, owner, full_name.to_owned()));
    for (what, approved, answer, expected) in [
        (
            "public",
            name_alone(NAME),
            public(REPOSITORY, OWNER, NAME),
            found(REPOSITORY, OWNER, NAME),
        ),
        (
            "public, with other IDs",
            with_ids(NAME, 7, 8),
            public(REPOSITORY, OWNER, NAME),
            found(REPOSITORY, OWNER, NAME),
        ),
        (
            "renamed",
            with_ids(NAME, REPOSITORY, OWNER),
            public(REPOSITORY, OWNER, RENAMED),
            found(REPOSITORY, OWNER, RENAMED),
        ),
        (
            "in another case",
            name_alone("Octo-Cat/Repo"),
            public(REPOSITORY, OWNER, NAME),
            found(REPOSITORY, OWNER, NAME),
        ),
        (
            "transferred",
            name_alone(NAME),
            public(REPOSITORY, OTHER_OWNER, TRANSFERRED),
            moved(),
        ),
        (
            "transferred, with the new owner's ID",
            with_ids(NAME, REPOSITORY, OTHER_OWNER),
            public(REPOSITORY, OTHER_OWNER, TRANSFERRED),
            moved(),
        ),
        (
            "private, with IDs",
            with_ids(NAME, REPOSITORY, OWNER),
            private(),
            found(REPOSITORY, OWNER, NAME),
        ),
        (
            "private",
            name_alone(NAME),
            private(),
            Err(NoCiGrant::RepositoryUnreadable),
        ),
        (
            "private, with the repository's ID alone",
            without(with_ids(NAME, 7, 8), "owner_id"),
            private(),
            Err(NoCiGrant::RepositoryUnreadable),
        ),
        (
            "private, with the owner's ID alone",
            without(with_ids(NAME, 7, 8), "repository_id"),
            private(),
            Err(NoCiGrant::RepositoryUnreadable),
        ),
        (
            "refused",
            with_ids(NAME, REPOSITORY, OWNER),
            (403, "{}".to_owned()),
            Err(NoCiGrant::GitHubUnreachable),
        ),
        (
            "rate limited",
            with_ids(NAME, REPOSITORY, OWNER),
            (429, "{}".to_owned()),
            Err(NoCiGrant::GitHubUnreachable),
        ),
    ] {
        let setup = setup(vec![answer]).await;

        assert_eq!(read(&setup, None, approved).await, expected, "{what}");
        let [keys, read]: [String; 2] = setup
            .request_lines()
            .await
            .try_into()
            .expect("Wrong request count");
        assert_eq!(keys, KEYS, "{what}");
        assert!(read.eq_ignore_ascii_case(READ), "{what}: {read}");
    }
}

// Kills IDs from the request that count when GitHub does not answer in time.
#[tokio::test]
async fn a_read_with_no_answer_gives_no_access() {
    let (status, body) = private();
    let setup = setup_with(vec![(status, vec![(HOLD, String::new())], body)], |base| {
        TestServerOptions {
            github_actions: Some(Arc::new(
                github::actions(base.clone())
                    .with_timeout(TIMEOUT)
                    .expect("Failed to set the timeout"),
            )),
            ..TestServerOptions::default()
        }
    })
    .await;

    let (read, ()) = tokio::join!(
        read(&setup, None, with_ids(NAME, REPOSITORY, OWNER)),
        async {
            setup.github.until_held().await;
            run_out(TIMEOUT).await;
        }
    );

    assert_eq!(read, Err(NoCiGrant::GitHubUnreachable));
}

// Kills an access that the server gives while it cannot check any job's token.
#[tokio::test]
async fn a_server_that_cannot_read_the_keys_gives_no_access() {
    // This GitHub shows the repository, and not its keys.
    let keyless = GitHubServer::start(vec![
        (500, "{}".to_owned()),
        public(REPOSITORY, OWNER, NAME),
    ])
    .await;
    let setup = setup_with(Vec::new(), |_| TestServerOptions {
        github_actions: Some(Arc::new(github::actions(keyless.base()))),
        ..TestServerOptions::default()
    })
    .await;

    let (status, json) = setup.put(with_ids(NAME, REPOSITORY, OWNER)).await;

    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{json}");
    assert_eq!(error_code(&json), "github_unreachable");
    assert!(message(&json).contains("API key"), "{json}");
    assert_eq!(setup.accesses(), []);
}

// Kills a link that says nothing of a private repository, also when the person approved the name
// that it had until now, one read in place of the repository that the person approved, also when only
// its owner is another one, one that fails the grant when GitHub refuses its token, one that is read
// while it is disconnected, and an older name that the link keeps.
#[tokio::test]
async fn a_link_shows_a_private_repository() {
    let linked = |id: u64, owner: u64, full_name: &str| Ok((id, owner, full_name.to_owned()));
    for (what, link, approved, answers, expected, name, lines) in [
        (
            "its own name",
            NAME,
            "Octo-Cat/Repo",
            vec![minted(REPOSITORY, OWNER, NAME)],
            linked(REPOSITORY, OWNER, NAME),
            NAME,
            vec![KEYS, MINT],
        ),
        (
            "renamed, and approved by the new name",
            OTHER_NAME,
            NAME,
            vec![minted(REPOSITORY, OWNER, NAME)],
            linked(REPOSITORY, OWNER, NAME),
            NAME,
            vec![KEYS, MINT],
        ),
        (
            "renamed, and approved by the old name",
            NAME,
            NAME,
            vec![minted(REPOSITORY, OWNER, RENAMED), private()],
            linked(REPOSITORY, OWNER, RENAMED),
            RENAMED,
            vec![KEYS, MINT, READ],
        ),
        (
            "transferred, and approved by the old name",
            NAME,
            NAME,
            vec![minted(REPOSITORY, OTHER_OWNER, TRANSFERRED), private()],
            Err(repository_moved()),
            TRANSFERRED,
            vec![KEYS, MINT, READ],
        ),
        (
            "renamed, and approved by a name that it never had",
            OTHER_NAME,
            NAME,
            vec![minted(REPOSITORY, OWNER, RENAMED), private()],
            Err(NoCiGrant::LinkedByAnotherName),
            RENAMED,
            vec![KEYS, MINT, READ],
        ),
        (
            "public, renamed, and approved by the old name",
            NAME,
            NAME,
            vec![
                minted(REPOSITORY, OWNER, RENAMED),
                public(REPOSITORY, OWNER, RENAMED),
            ],
            linked(REPOSITORY, OWNER, RENAMED),
            RENAMED,
            vec![KEYS, MINT, READ],
        ),
        (
            "a mint that GitHub refuses",
            NAME,
            NAME,
            vec![private(), public(REPOSITORY, OWNER, NAME)],
            linked(REPOSITORY, OWNER, NAME),
            NAME,
            vec![KEYS, MINT, READ],
        ),
    ] {
        let setup = setup(answers).await;
        setup.link(REPOSITORY, link);

        let read = read(&setup, Some(setup.project_id()), name_alone(approved)).await;

        assert_eq!(read, expected, "{what}");
        let stored = setup.linked().expect("No link");
        assert_eq!(stored.full_name.to_string(), name, "{what}");
        assert_eq!(setup.request_lines().await, lines, "{what}");
    }

    let setup = setup(vec![private()]).await;
    setup.link(REPOSITORY, NAME);
    setup.uninstall().await;
    assert_eq!(
        read(&setup, Some(setup.project_id()), name_alone(NAME)).await,
        Err(NoCiGrant::RepositoryUnreadable)
    );
    assert_eq!(setup.request_lines().await, [KEYS, READ]);
}

// The repository is private, and the request has its IDs, as the project's own rows give them. Kills
// a grant by a name that the app has just seen go, one to a new owner whose name the person did not
// approve, one by the old name of the linked repository or by a name it never had, a link that
// speaks for another repository's ID or before GitHub's own answer, and IDs that count for nothing
// because the app did not answer.
#[tokio::test]
async fn a_link_names_the_claimed_repository_as_it_is_now() {
    let found = |id: u64, owner: u64, full_name: &str| Ok((id, owner, full_name.to_owned()));
    for (what, linked, linked_as, mint, answer, expected) in [
        (
            "renamed",
            REPOSITORY,
            NAME,
            minted(REPOSITORY, OWNER, RENAMED),
            private(),
            found(REPOSITORY, OWNER, RENAMED),
        ),
        (
            "transferred",
            REPOSITORY,
            NAME,
            minted(REPOSITORY, OTHER_OWNER, TRANSFERRED),
            private(),
            Err(repository_moved()),
        ),
        (
            "linked by another name",
            REPOSITORY,
            OTHER_NAME,
            minted(REPOSITORY, OWNER, OTHER_NAME),
            private(),
            Err(NoCiGrant::LinkedByAnotherName),
        ),
        (
            "linked by the name of a new owner",
            REPOSITORY,
            TRANSFERRED,
            minted(REPOSITORY, OTHER_OWNER, TRANSFERRED),
            private(),
            Err(repository_moved()),
        ),
        (
            "another repository's link",
            OTHER_REPOSITORY,
            NAME,
            minted(OTHER_REPOSITORY, OWNER, OTHER_NAME),
            private(),
            found(REPOSITORY, OWNER, NAME),
        ),
        (
            "renamed, and its name is a new public repository's",
            REPOSITORY,
            NAME,
            minted(REPOSITORY, OWNER, RENAMED),
            public(OTHER_REPOSITORY, OWNER, NAME),
            found(OTHER_REPOSITORY, OWNER, NAME),
        ),
        (
            "a mint that fails",
            REPOSITORY,
            NAME,
            (500, "{}".to_owned()),
            private(),
            found(REPOSITORY, OWNER, NAME),
        ),
        (
            "linked by another name, and a mint that fails",
            REPOSITORY,
            RENAMED,
            (500, "{}".to_owned()),
            private(),
            Err(NoCiGrant::GitHubUnreachable),
        ),
        (
            "another repository's link, and a mint that fails",
            OTHER_REPOSITORY,
            OTHER_NAME,
            (500, "{}".to_owned()),
            private(),
            found(REPOSITORY, OWNER, NAME),
        ),
    ] {
        let setup = setup(vec![mint, answer]).await;
        setup.link(linked, linked_as);

        let read = read(
            &setup,
            Some(setup.project_id()),
            with_ids(NAME, REPOSITORY, OWNER),
        )
        .await;

        assert_eq!(read, expected, "{what}");
        assert_eq!(setup.request_lines().await, [KEYS, MINT, READ], "{what}");
    }
}

// The page sends the name that the link had, once the project's access has ended. Kills an access
// under the old name, which no job could use, and one that a new owner gets by the old name.
#[tokio::test]
async fn a_second_grant_follows_the_linked_repository() {
    for (owner, full_name) in [(OWNER, RENAMED), (OTHER_OWNER, TRANSFERRED)] {
        let setup = setup(vec![
            minted(REPOSITORY, OWNER, NAME),
            minted(REPOSITORY, owner, full_name),
            private(),
        ])
        .await;
        setup.link(REPOSITORY, NAME);
        setup.put_ok(name_alone(NAME)).await;
        setup.remove().await;
        let before = setup.accesses();

        let (status, json) = setup.put(name_alone(NAME)).await;

        if owner == OWNER {
            assert_eq!(status, StatusCode::OK, "{json}");
            let newest = setup.newest();
            assert_eq!(
                repository_of(&newest),
                (REPOSITORY, OWNER, RENAMED.to_owned())
            );
            assert_eq!(newest.proved, Some(at(NOW)));
        } else {
            assert_eq!(status, StatusCode::CONFLICT, "{json}");
            assert_eq!(error_code(&json), "ci_repository_moved");
            assert!(message(&json).contains(TRANSFERRED), "{json}");
            // The access that ended takes the name, so the next press by it is of its repository
            let expected = before.into_iter().map(|access| QueryCiAccess {
                full_name: TRANSFERRED.parse().expect("A name"),
                ..access
            });
            assert_eq!(setup.accesses(), expected.collect::<Vec<_>>());
        }
    }
}

// The page still shows the old name of the linked repository, whose ID the project's rows or the
// request have. Kills an access by the old name, which no job could use, and the end of the good one
// that it would replace.
#[tokio::test]
async fn an_old_name_replaces_no_access_of_the_linked_repository() {
    for old in [name_alone(NAME), with_ids(NAME, REPOSITORY, OWNER)] {
        let setup = setup(vec![
            minted(REPOSITORY, OWNER, NAME),
            minted(REPOSITORY, OWNER, RENAMED),
            private(),
            minted(REPOSITORY, OWNER, RENAMED),
            (500, "{}".to_owned()),
            (403, "{}".to_owned()),
            (429, "{}".to_owned()),
        ])
        .await;
        setup.link(REPOSITORY, NAME);
        setup.put_ok(name_alone(NAME)).await;
        setup.put_ok(old.clone()).await;
        let before = setup.accesses();
        assert_eq!(
            repository_of(&setup.newest()),
            (REPOSITORY, OWNER, RENAMED.to_owned()),
            "{old}"
        );

        let (status, json) = setup.put(old.clone()).await;

        assert_eq!(status, StatusCode::BAD_REQUEST, "{old}: {json}");
        assert_eq!(error_code(&json), "ci_repository_unreadable", "{old}");
        assert!(message(&json).contains("Reload Connections"), "{json}");
        assert!(!message(&json).contains(RENAMED), "{json}");
        assert_eq!(setup.accesses(), before, "{old}");

        // GitHub does not answer the app, and the link has the new name already.
        for failure in [500, 403, 429] {
            let (status, json) = setup.put(old.clone()).await;

            let what = format!("{old}, {failure}");
            assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{what}: {json}");
            assert_eq!(error_code(&json), "github_unreachable", "{what}");
            assert!(!message(&json).contains(RENAMED), "{what}: {json}");
            assert_eq!(setup.accesses(), before, "{what}");
        }
        // The server keeps the 404 of the first read.
        assert_eq!(
            setup.request_lines().await,
            [KEYS, MINT, MINT, READ, MINT, MINT, MINT, MINT],
            "{old}"
        );
    }
}

// The request has the IDs that the repository had with its old owner. Kills a second press that gives
// the old owner's access, or another refusal, because the first one gave the link its new name.
#[tokio::test]
async fn a_repository_of_a_new_owner_is_refused_at_every_press() {
    let setup = setup(vec![
        minted(REPOSITORY, OTHER_OWNER, TRANSFERRED),
        private(),
        minted(REPOSITORY, OTHER_OWNER, TRANSFERRED),
    ])
    .await;
    setup.link(REPOSITORY, NAME);

    for press in [1, 2] {
        let (status, json) = setup.put(with_ids(NAME, REPOSITORY, OWNER)).await;

        assert_eq!(status, StatusCode::CONFLICT, "press {press}: {json}");
        assert_eq!(error_code(&json), "ci_repository_moved", "press {press}");
        assert!(message(&json).contains(TRANSFERRED), "{json}");
        assert_eq!(setup.accesses(), [], "press {press}");
    }
}

// The person presses again after GitHub did not answer. Kills a link that has the new name before
// GitHub's own answer: the second press then finds no such repository, or gives an access by the old
// name when the project has the IDs.
#[tokio::test]
async fn a_renamed_repository_keeps_its_old_name_until_github_answers() {
    for approved in [name_alone(NAME), with_ids(NAME, REPOSITORY, OWNER)] {
        let setup = setup(vec![
            minted(REPOSITORY, OWNER, RENAMED),
            (500, "{}".to_owned()),
            minted(REPOSITORY, OWNER, RENAMED),
            private(),
        ])
        .await;
        setup.link(REPOSITORY, NAME);

        let (status, json) = setup.put(approved.clone()).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{json}");
        assert_eq!(error_code(&json), "github_unreachable");
        assert_eq!(
            setup.linked().expect("No link").full_name.to_string(),
            NAME,
            "{approved}"
        );

        let access = setup.put_ok(approved.clone()).await;
        assert_eq!(access.repository.to_string(), RENAMED, "{approved}");
        assert_eq!(access.proven, Some(at(NOW)), "{approved}");
        assert_eq!(
            setup.linked().expect("No link").full_name.to_string(),
            RENAMED,
            "{approved}"
        );
        assert_eq!(
            setup.request_lines().await,
            [KEYS, MINT, READ, MINT, READ],
            "{approved}"
        );
    }
}

// The page still shows the name that the linked repository had. Kills advice to link a repository
// that is linked, a refusal that names the link, advice to reload a page that shows no link that the
// app can read, and the same advice for the repository that a person changes to.
#[tokio::test]
async fn a_page_with_an_old_name_is_told_to_reload() {
    let link_it = "link it to the project with the GitHub App";
    let reload = "Reload Connections";
    let renamed = || Some(minted(REPOSITORY, OWNER, RENAMED));
    let old = || name_alone(NAME);
    for (what, link, mint, body, advice, other_advice) in [
        (
            "a link by another name",
            Some(RENAMED),
            renamed(),
            old(),
            reload,
            link_it,
        ),
        (
            "a change to another repository",
            Some(RENAMED),
            renamed(),
            replacing(old()),
            link_it,
            reload,
        ),
        (
            "a link that the app lost",
            Some(RENAMED),
            Some(private()),
            old(),
            link_it,
            reload,
        ),
        ("no link", None, None, old(), link_it, reload),
    ] {
        let setup = setup(mint.into_iter().chain([private()]).collect()).await;
        if let Some(full_name) = link {
            setup.link(REPOSITORY, full_name);
        }

        let (status, json) = setup.put(body).await;

        assert_eq!(status, StatusCode::BAD_REQUEST, "{what}: {json}");
        assert_eq!(error_code(&json), "ci_repository_unreadable", "{what}");
        let message = message(&json);
        assert!(message.contains(NAME), "{what}: {message}");
        assert!(message.contains(advice), "{what}: {message}");
        assert!(!message.contains(other_advice), "{what}: {message}");
        assert!(!message.contains(RENAMED), "{what}: {message}");
        assert_eq!(setup.accesses(), [], "{what}");
    }
}

// Kills a refusal that names one repository twice, when GitHub has a new one under an old name.
#[tokio::test]
async fn a_repository_made_again_is_told_from_the_old_one() {
    let setup = setup(vec![
        private(),
        signing_keys(),
        private(),
        public(OTHER_REPOSITORY, OWNER, NAME),
    ])
    .await;
    let cli = setup.cli_sign_in();
    setup.put_ok(with_ids(NAME, REPOSITORY, OWNER)).await;
    let same_name = format!("an earlier GitHub repository with the same name ({NAME})");

    let (status, body) = setup.put_link(&cli, OTHER_REPOSITORY, NAME).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(body.contains(&same_name), "{body}");

    // Both answers of GitHub are then too old, so it is asked again.
    setup.clock.advance(601);
    setup.link(REPOSITORY, NAME);
    let (status, json) = setup.put(name_alone(NAME)).await;
    assert_eq!(status, StatusCode::CONFLICT, "{json}");
    assert_eq!(error_code(&json), "ci_repository_mismatch");
    assert!(message(&json).contains(&same_name), "{json}");
    assert!(message(&json).contains("Change repository"), "{json}");
}

// Kills advice to link a private repository on a server that has nothing to link it with.
#[tokio::test]
async fn an_unreadable_repository_is_linked_only_where_there_is_an_app() {
    for has_app in [true, false] {
        let github = GitHubServer::start(vec![key_set(&[Issuer::new("key").jwk()]), private()]);
        let github = github.await;
        let server = TestServer::new_with_options(TestServerOptions {
            console_url: Some(CONSOLE_URL.parse().expect("Invalid console URL")),
            github_app: has_app.then(|| Arc::new(github::app(github.base()))),
            github_actions: Some(Arc::new(github::actions(github.base()))),
            ..TestServerOptions::default()
        })
        .await;
        let leader = server.signup("Leader User", "leader@example.com").await;
        let org = server.create_org(&leader, "CI Org").await;
        let project = server.create_project(&leader, &org, "CI Project").await;

        let (status, json) = put_to(&server, &project, &leader, name_alone(NAME)).await;

        assert_eq!(status, StatusCode::BAD_REQUEST, "{json}");
        assert_eq!(error_code(&json), "ci_repository_unreadable");
        let message = message(&json);
        assert_eq!(message.contains("GitHub App"), has_app, "{message}");
        assert!(message.contains("use an API key in CI."), "{message}");
    }
}

// Kills a refusal that says to link a repository that is linked, when GitHub only failed to answer
// the app, and advice to try again when the app has lost the repository or lacks its permission.
#[tokio::test]
async fn a_mint_with_no_answer_says_to_try_again() {
    let unreachable = (StatusCode::SERVICE_UNAVAILABLE, "github_unreachable");
    let unreadable = (StatusCode::BAD_REQUEST, "ci_repository_unreadable");
    for (status, body, expected) in [
        (500, "{}", unreachable),
        (403, "{}", unreachable),
        (429, "{}", unreachable),
        (404, r#"{"message": "Not Found"}"#, unreadable),
        (
            422,
            r#"{"message": "There is at least one repository that does not exist or is not accessible to the parent installation."}"#,
            unreadable,
        ),
        (
            422,
            r#"{"message": "The permissions requested are not granted to this installation."}"#,
            unreadable,
        ),
    ] {
        let setup = setup(vec![(status, body.to_owned()), private()]).await;
        setup.link(REPOSITORY, NAME);

        let (answer, json) = setup.put(name_alone(NAME)).await;

        assert_eq!(
            (answer, error_code(&json)),
            expected,
            "{status} {body}: {json}"
        );
        assert_eq!(setup.accesses(), []);
    }

    // A public repository needs no app.
    let setup = setup(vec![
        (500, "{}".to_owned()),
        public(REPOSITORY, OWNER, NAME),
    ])
    .await;
    setup.link(REPOSITORY, NAME);
    setup.put_ok(name_alone(NAME)).await;
}

// Kills an access on a server whose audience other servers have too, in any spelling of a loopback
// address, and a refusal of a name that only looks like one.
#[tokio::test]
async fn a_loopback_console_gives_no_access() {
    for (console_url, is_local) in [
        ("http://localhost:3000", true),
        ("https://LOCALHOST./", true),
        ("http://console.localhost", true),
        ("http://127.0.0.1:3000", true),
        ("http://127.8.8.8", true),
        ("http://[::1]:3000", true),
        ("http://[::ffff:127.0.0.1]", true),
        ("http://localhost.example.com", false),
        ("http://notlocalhost", false),
        ("http://128.0.0.1", false),
        ("http://[::2]", false),
    ] {
        let setup = setup_with(Vec::new(), |_| TestServerOptions {
            console_url: Some(console_url.parse().expect("Invalid console URL")),
            ..TestServerOptions::default()
        })
        .await;

        let issuer = CiGrant::issuer(setup.server.context())
            .await
            .expect("Failed to read");

        let expected = if is_local {
            Err(NoCiGrant::ConsoleUrlLocal)
        } else {
            Ok(setup.server.context().github_actions.issuer().clone())
        };
        assert_eq!(issuer, expected, "{console_url}");
        if is_local {
            assert_eq!(
                read(&setup, None, with_ids(NAME, REPOSITORY, OWNER)).await,
                Err(NoCiGrant::ConsoleUrlLocal),
                "{console_url}"
            );
        }
    }

    let setup = setup_with(Vec::new(), |_| TestServerOptions {
        console_url: Some("http://localhost:3000".parse().expect("Invalid URL")),
        ..TestServerOptions::default()
    })
    .await;
    let (status, json) = setup.put(name_alone(NAME)).await;
    assert_eq!(status, StatusCode::CONFLICT, "{json}");
    assert_eq!(error_code(&json), "ci_console_url_local");
    assert!(message(&json).contains("console.url"), "{json}");
    assert_eq!(setup.accesses(), []);
}

// Kills a refusal of a transferred repository that does not name it, and one that gives the access
// all the same.
#[tokio::test]
async fn a_grant_names_the_repository_that_moved() {
    let setup = setup(vec![public(REPOSITORY, OTHER_OWNER, TRANSFERRED)]).await;

    let (status, json) = setup.put(with_ids(NAME, REPOSITORY, OTHER_OWNER)).await;

    assert_eq!(status, StatusCode::CONFLICT, "{json}");
    assert_eq!(error_code(&json), "ci_repository_moved");
    assert!(message(&json).contains(TRANSFERRED), "{json}");
    assert_eq!(setup.accesses(), []);
}

// Kills an access on a GitHub Enterprise Server with no license, a removal that a lapsed license
// traps, and a page of the repository on github.com.
#[tokio::test]
async fn github_enterprise_server_needs_a_license_to_give_access() {
    let (_, keys) = signing_keys();
    let github = GitHubServer::start(vec![(200, keys), public(REPOSITORY, OWNER, NAME)]).await;
    let root = github.base();
    let clock = TestClock::new(at(NOW));
    let server = TestServer::new_with_options(TestServerOptions {
        clock: Some(clock.clock()),
        console_url: Some(CONSOLE_URL.parse().expect("Invalid console URL")),
        github_actions: Some(Arc::new(github::actions_on(
            bencher_github_client::GitHubHost::new(root.clone()),
        ))),
        ..TestServerOptions::default()
    })
    .await;
    server.signup("Admin User", "admin@example.com").await;
    let leader = server.signup("Leader User", "leader@example.com").await;
    let org = server.create_org(&leader, "CI Org").await;
    let project = server.create_project(&leader, &org, "CI Project").await;

    let (status, json) = put_to(&server, &project, &leader, name_alone(NAME)).await;
    assert_eq!(status, StatusCode::PAYMENT_REQUIRED, "{json}");
    assert_eq!(error_code(&json), "enterprise_plan_required");

    server.license_org(&leader, &org).await;
    let (status, json) = put_to(&server, &project, &leader, name_alone(NAME)).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["url"], format!("{root}/{NAME}"));

    diesel::update(schema::organization::table)
        .set(schema::organization::license.eq(None::<String>))
        .execute(&mut server.db_conn())
        .expect("Failed to drop the license");
    let response = server
        .client
        .delete(server.api_url(&ci_path(&project)))
        .headers(server.fresh_session(&leader))
        .send()
        .await
        .expect("Request failed");
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
}

// A private repository with no app: the first grant had both IDs, and the page then sends the name
// alone. Kills each end after which the project's own rows no longer say the IDs, a new access that
// counts as proven, and one whose row went on.
#[tokio::test]
async fn a_second_grant_takes_the_ids_of_the_first() {
    let first = || with_ids(NAME, REPOSITORY, OWNER);
    for what in ["unused", "removed", "uninstalled", "changed and back"] {
        let mut answers = vec![private()];
        if what == "changed and back" {
            answers.push(public(OTHER_REPOSITORY, OWNER, OTHER_NAME));
        }
        let setup = setup(answers).await;
        setup.put_ok(first()).await;
        match what {
            "unused" => setup.age_access(7 * DAY),
            "removed" => setup.remove().await,
            "uninstalled" => {
                setup.link(REPOSITORY, NAME);
                setup.uninstall().await;
            },
            _ => {
                setup.put_ok(replacing(name_alone(OTHER_NAME))).await;
            },
        }
        // One ID alone counts as none, so it does not stand in for the ones of the project.
        let again = with(
            replacing(name_alone("Octo-Cat/Repo")),
            "repository_id",
            7.into(),
        );

        let access = setup.put_ok(again).await;

        assert_eq!(access.proven, None, "{what}");
        let newest = setup.newest();
        assert_eq!(
            repository_of(&newest),
            (REPOSITORY, OWNER, "Octo-Cat/Repo".to_owned()),
            "{what}"
        );
        let before: Vec<_> = setup.accesses();
        assert!(
            before
                .iter()
                .all(|access| access.id == newest.id || access.ended.is_some()),
            "{what}"
        );
    }
}

// Kills IDs of the project's rows that count for a name it never had, after the owner changed, from
// another GitHub, or without a real 404, that win over the ones GitHub answers, and that count no more
// once another repository has a new owner.
#[tokio::test]
async fn the_ids_of_an_old_access_are_claims() {
    let unreadable = (StatusCode::BAD_REQUEST, "ci_repository_unreadable");
    let unreachable = (StatusCode::SERVICE_UNAVAILABLE, "github_unreachable");
    for (what, answers, expected) in [
        ("a name it never had", vec![private()], unreadable),
        ("after a new owner", vec![], unreadable),
        ("of another GitHub", vec![], unreadable),
        (
            "a 403",
            vec![signing_keys(), (403, "{}".to_owned())],
            unreachable,
        ),
        (
            "a 429",
            vec![signing_keys(), (429, "{}".to_owned())],
            unreachable,
        ),
    ] {
        let setup = setup([vec![private()], answers].concat()).await;
        setup.put_ok(with_ids(NAME, REPOSITORY, OWNER)).await;
        setup.remove().await;
        let mut conn = setup.server.db_conn();
        if what == "after a new owner" {
            diesel::update(schema::ci_access::table)
                .set(schema::ci_access::end_reason.eq(CiAccessEnd::OwnerChanged))
                .execute(&mut conn)
                .expect("Failed to end the access");
        } else if what == "of another GitHub" {
            diesel::update(schema::ci_access::table)
                .set(schema::ci_access::issuer.eq("https://github.example.com/_services/token"))
                .execute(&mut conn)
                .expect("Failed to move the access");
        } else if expected == unreachable {
            // Both answers of GitHub are then too old, so it is asked again.
            setup.clock.advance(601);
        }
        let full_name = if what == "a name it never had" {
            OTHER_NAME
        } else {
            NAME
        };

        let (status, json) = setup.put(name_alone(full_name)).await;

        assert_eq!((status, error_code(&json)), expected, "{what}: {json}");
    }

    // The newest access ended because another repository has a new owner
    let setup = setup(vec![private(), private(), private()]).await;
    setup.put_ok(with_ids(NAME, REPOSITORY, OWNER)).await;
    setup
        .put_ok(replacing(with_ids(OTHER_NAME, OTHER_REPOSITORY, OWNER)))
        .await;
    let (status, json) = setup
        .exchange(&[
            ("repository", "hubot/other"),
            ("repository_id", &OTHER_REPOSITORY.to_string()),
            ("repository_owner_id", OTHER_OWNER_ID),
        ])
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{json}");
    setup.put_ok(name_alone(NAME)).await;
    assert_eq!(
        repository_of(&setup.newest()),
        (REPOSITORY, OWNER, NAME.to_owned())
    );
    // That one keeps the old owner's ID beside its new name, also once it is not the newest
    let (status, json) = setup.put(replacing(name_alone("hubot/other"))).await;
    assert_eq!((status, error_code(&json)), unreadable, "{json}");

    let setup = self::setup(vec![
        private(),
        signing_keys(),
        public(OTHER_REPOSITORY, OTHER_OWNER, NAME),
    ])
    .await;
    setup.put_ok(with_ids(NAME, REPOSITORY, OWNER)).await;
    setup.remove().await;
    setup.clock.advance(601);
    setup.put_ok(name_alone(NAME)).await;
    assert_eq!(
        repository_of(&setup.newest()),
        (OTHER_REPOSITORY, OTHER_OWNER, NAME.to_owned())
    );
}

// Kills an unlink that ends the access, which a stolen CLI sign-in could then do, one that leaves
// the access proven by a link that is gone, whether a job has used it or not, and one that touches
// an access that ended.
#[tokio::test]
async fn an_unlink_takes_the_proof_and_not_the_access() {
    let setup = setup(vec![minted(REPOSITORY, OWNER, NAME)]).await;
    let cli = setup.cli_sign_in();
    setup.link(REPOSITORY, NAME);
    setup.put_ok(name_alone(NAME)).await;
    let proven = setup.newest();
    assert_eq!(proven.proved, Some(at(NOW)));

    setup.unlink(&cli).await;

    let unproven = QueryCiAccess {
        proved: None,
        ..proven
    };
    assert_eq!(setup.accesses(), std::slice::from_ref(&unproven));

    // The same repository proves it again, and keeps the rest.
    let (status, body) = setup.put_link(&cli, REPOSITORY, NAME).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        setup.accesses(),
        [QueryCiAccess {
            proved: Some(at(NOW)),
            ..unproven
        }]
    );

    // An access that a job has used loses its proof too, and keeps the rest.
    setup.use_access();
    let used = setup.newest();
    setup.unlink(&cli).await;
    assert_eq!(
        setup.accesses(),
        [QueryCiAccess {
            proved: None,
            ..used
        }]
    );

    let (status, body) = setup.put_link(&cli, REPOSITORY, NAME).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    setup.remove().await;
    setup.unlink(&cli).await;
    assert_eq!(setup.newest().proved, Some(at(NOW)));
}

// Kills a link to another repository beside a live access, one refused after the access ended or ran
// out, a refusal that changes anything, and a link that proves an access that ran out, or one by its
// ID while no job has shown the name.
#[tokio::test]
async fn a_link_agrees_with_the_live_access() {
    let setup = setup(vec![private()]).await;
    let cli = setup.cli_sign_in();
    setup.put_ok(with_ids(NAME, REPOSITORY, OWNER)).await;
    let access = setup.newest();

    let (status, body) = setup.put_link(&cli, OTHER_REPOSITORY, OTHER_NAME).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    for text in ["ci_repository_mismatch", NAME, OTHER_NAME] {
        assert!(body.contains(text), "{body}");
    }
    assert!(setup.linked().is_none());
    let url: Option<String> = schema::project::table
        .find(setup.project_id())
        .select(schema::project::url)
        .first(&mut setup.server.db_conn())
        .expect("No project");
    assert_eq!(url, None);
    assert_eq!(setup.accesses(), [access]);

    // The ID alone proves nothing until a job has used the access.
    for proved in [None, Some(at(NOW))] {
        let (status, body) = setup.put_link(&cli, REPOSITORY, RENAMED).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(setup.newest().proved, proved);
        setup.use_access();
    }

    setup.remove().await;
    let (status, body) = setup.put_link(&cli, OTHER_REPOSITORY, OTHER_NAME).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    setup.unlink(&cli).await;

    setup.put_ok(name_alone(NAME)).await;
    setup.age_access(7 * DAY - 1);
    let (status, body) = setup.put_link(&cli, OTHER_REPOSITORY, OTHER_NAME).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    // An access that ran out is no longer proved, and holds the project no longer.
    setup.age_access(7 * DAY);
    for (repository, full_name) in [(REPOSITORY, NAME), (OTHER_REPOSITORY, OTHER_NAME)] {
        let (status, body) = setup.put_link(&cli, repository, full_name).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(setup.newest().proved, None);
    }
}

// Kills a link beside a live access of the GitHub that the server used before it moved.
#[tokio::test]
async fn a_link_on_another_github_is_another_repository() {
    let setup = setup(vec![private()]).await;
    let cli = setup.cli_sign_in();
    setup.put_ok(with_ids(NAME, REPOSITORY, OWNER)).await;
    diesel::update(schema::ci_access::table)
        .set(schema::ci_access::issuer.eq("https://github.example.com/_services/token"))
        .execute(&mut setup.server.db_conn())
        .expect("Failed to move the access");

    let (status, body) = setup.put_link(&cli, REPOSITORY, NAME).await;

    assert_eq!(status, StatusCode::CONFLICT, "{body}");
}

// Kills an event of GitHub that leaves the access working after the app lost the repository, one
// that ends an access for an installation, a repository, or a suspension that does not concern it,
// and an old delivery that ends an access given after it.
#[tokio::test]
async fn an_access_ends_when_the_app_loses_the_repository() {
    for (event, body, ends) in [
        ("installation", installation_event("deleted"), true),
        ("installation", installation_event("suspend"), false),
        (
            "installation_repositories",
            repositories_event("removed", INSTALLATION, &[9, REPOSITORY]),
            true,
        ),
        (
            "installation_repositories",
            repositories_event("removed", INSTALLATION, &[OTHER_REPOSITORY]),
            false,
        ),
        (
            "installation_repositories",
            repositories_event("removed", 1, &[REPOSITORY]),
            false,
        ),
    ] {
        let setup = setup(vec![private()]).await;
        setup.link_and_give().await;
        let before = setup.newest();

        setup.clock.advance(1);
        setup.deliver(event, body.clone()).await;

        let after = QueryCiAccess {
            ended: ends.then(|| at(NOW + 1)),
            end_reason: ends.then_some(CiAccessEnd::Uninstalled),
            ..before
        };
        assert_eq!(setup.accesses(), std::slice::from_ref(&after), "{body}");
        if ends {
            // A person gives access again, and the same delivery comes once more.
            setup.put_ok(name_alone(NAME)).await;
            setup.deliver(event, body.clone()).await;
            let again = setup.newest();
            assert_eq!(setup.accesses(), [after, again.clone()], "{body}");
            assert_eq!((again.ended, again.proved), (None, None), "{body}");
        }
    }
}

// Kills a suspension that hides an uninstall: the app lost the repository while it was suspended.
#[tokio::test]
async fn an_uninstall_ends_the_access_of_a_suspended_app() {
    for (event, body) in [
        ("installation", installation_event("deleted")),
        (
            "installation_repositories",
            repositories_event("removed", INSTALLATION, &[REPOSITORY]),
        ),
    ] {
        let setup = setup(vec![private()]).await;
        setup.link_and_give().await;
        setup
            .deliver("installation", installation_event("suspend"))
            .await;
        assert_eq!(setup.newest().end_reason, None, "{body}");

        setup.deliver(event, body.clone()).await;

        assert_eq!(
            setup.newest().end_reason,
            Some(CiAccessEnd::Uninstalled),
            "{body}"
        );
    }
}

// Kills an uninstall that ends the access of a project that is not linked, of another project's
// repository, or of a repository that the project's link does not name, and one that rewrites why
// an access ended.
#[tokio::test]
async fn an_uninstall_ends_only_the_accesses_it_concerns() {
    let setup = setup(vec![private()]).await;
    let Setup {
        server,
        leader,
        org,
        ..
    } = &setup;
    setup.link_and_give().await;
    let unlinked = server.create_project(leader, org, "Unlinked Project").await;
    let mismatched = server.create_project(leader, org, "Other Link").await;
    for project in [&unlinked, &mismatched] {
        let (status, json) =
            put_to(server, project, leader, with_ids(NAME, REPOSITORY, OWNER)).await;
        assert_eq!(status, StatusCode::OK, "{json}");
    }
    server.link_repository(
        &mismatched,
        leader,
        INSTALLATION,
        OTHER_REPOSITORY,
        OTHER_NAME,
    );
    setup.remove().await;

    setup.uninstall().await;

    let mut conn = server.db_conn();
    for (project, reason) in [
        (&setup.project, Some(CiAccessEnd::Removed)),
        (&unlinked, None),
        (&mismatched, None),
    ] {
        let ended: Option<CiAccessEnd> = schema::ci_access::table
            .inner_join(schema::project::table)
            .filter(schema::project::uuid.eq(project.uuid))
            .select(schema::ci_access::end_reason)
            .first(&mut conn)
            .expect("No access");
        assert_eq!(ended, reason, "{}", project.slug);
    }
}

// Kills a return of the app that leaves a live access unproven, that proves one by the ID alone
// before a job used it, that moves the time of a proof, or that brings back an access that ended.
#[tokio::test]
async fn a_returning_app_proves_a_live_access() {
    let returns = [
        ("installation", installation_event("unsuspend")),
        (
            "installation_repositories",
            repositories_event("added", INSTALLATION, &[REPOSITORY]),
        ),
        (
            "installation_repositories",
            repositories_event("added", 8192, &[REPOSITORY]),
        ),
    ];
    for (event, body) in returns {
        for (linked_as, used, ended, proves) in [
            (NAME, false, false, true),
            (RENAMED, false, false, false),
            (RENAMED, true, false, true),
            (NAME, true, true, false),
        ] {
            let what = format!("{body} {linked_as} {used} {ended}");
            let setup = setup(vec![private()]).await;
            setup.put_ok(with_ids(NAME, REPOSITORY, OWNER)).await;
            setup.link(REPOSITORY, linked_as);
            setup
                .deliver("installation", installation_event("suspend"))
                .await;
            if used {
                setup.use_access();
            }
            if ended {
                setup.remove().await;
            }
            let before = setup.newest();
            assert_eq!(before.proved, None, "{what}");

            setup.clock.advance(1);
            setup.deliver(event, body.clone()).await;
            setup.clock.advance(1);
            setup.deliver(event, body.clone()).await;

            assert_eq!(
                setup.accesses(),
                [QueryCiAccess {
                    proved: proves.then(|| at(NOW + 1)),
                    ..before
                }],
                "{what}"
            );
            let link = setup.linked().expect("No link");
            assert_eq!(
                (link.status, link.reason),
                (LinkedRepositoryStatus::Connected, None),
                "{what}"
            );
        }
    }
}

// Kills a refused mint that disconnects the link and leaves the access, that ends the access of a
// link replaced since, or that ends one of another repository.
#[tokio::test]
async fn a_disconnected_link_ends_its_own_access() {
    let setup = setup(vec![private()]).await;
    setup.link_and_give().await;
    let link = setup.linked().expect("No link");
    let mut conn = setup.server.db_conn();
    let disconnect = |conn: &mut _| {
        link.disconnect(conn, LinkedRepositoryReason::Removed, at(NOW + 1))
            .expect("Failed to disconnect")
    };
    setup.link(OTHER_REPOSITORY, OTHER_NAME);
    assert!(!disconnect(&mut conn));
    assert_eq!(setup.newest().ended, None);

    setup.link(REPOSITORY, NAME);
    assert!(disconnect(&mut conn));
    let ended = setup.newest();
    assert_eq!(
        (ended.ended, ended.end_reason),
        (Some(at(NOW + 1)), Some(CiAccessEnd::Uninstalled))
    );

    // An access given since is another one's to end.
    setup.put_ok(name_alone(NAME)).await;
    assert!(!disconnect(&mut conn));
    assert_eq!(setup.newest().ended, None);

    setup.link(OTHER_REPOSITORY, OTHER_NAME);
    let other = setup.linked().expect("No link");
    let disconnected = other.disconnect(&mut conn, LinkedRepositoryReason::Removed, at(NOW + 1));
    assert_eq!(disconnected, Ok(true));
    assert_eq!(setup.newest().ended, None);
}

// Kills a link that gives access on its own: every project that was linked before has none.
#[tokio::test]
async fn a_linked_project_has_no_access_until_a_person_gives_it() {
    let setup = setup(vec![private()]).await;
    let cli = setup.cli_sign_in();
    let (status, body) = setup.put_link(&cli, REPOSITORY, NAME).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    for (event, body) in [
        ("installation", installation_event("suspend")),
        ("installation", installation_event("unsuspend")),
        (
            "installation_repositories",
            repositories_event("added", INSTALLATION, &[REPOSITORY]),
        ),
    ] {
        setup.deliver(event, body).await;
    }

    assert_eq!(setup.accesses(), []);
    assert!(setup.shown().await.is_none());
}

// Kills a read of another repository than the approved one through its link.
#[tokio::test]
async fn a_link_of_another_repository_shows_nothing_of_this_one() {
    let setup = setup(vec![
        minted(REPOSITORY, OWNER, NAME),
        public(OTHER_REPOSITORY, OWNER, OTHER_NAME),
    ])
    .await;
    setup.link(REPOSITORY, NAME);

    let read = read(&setup, Some(setup.project_id()), name_alone(OTHER_NAME)).await;

    assert_eq!(read, Ok((OTHER_REPOSITORY, OWNER, OTHER_NAME.to_owned())));
    assert_eq!(setup.request_lines().await, [KEYS, MINT, READ_OTHER]);
}

// Kills a token stored as itself, one of another life than 15 minutes, one that belongs to another
// project's access to the same repository, and a job that leaves its access unused.
#[tokio::test]
async fn a_job_gets_a_token_of_its_projects_access() {
    let setup = setup(vec![private()]).await;
    let Setup {
        server,
        leader,
        org,
        ..
    } = &setup;
    let other = server.create_project(leader, org, "Other Project").await;
    let (status, json) = put_to(server, &other, leader, with_ids(NAME, REPOSITORY, OWNER)).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    setup.put_ok(with_ids(NAME, REPOSITORY, OWNER)).await;
    let access = setup.newest();
    setup.clock.advance(60);

    let (status, json) = setup.exchange(&[]).await;

    assert_eq!(status, StatusCode::CREATED, "{json}");
    let token = ci_token(&json);
    let (creation, expiration) = (at(NOW + 60), at(NOW + 60 + 15 * 60));
    assert_eq!(json["creation"], serde_json::json!(creation), "{json}");
    assert_eq!(json["expiration"], serde_json::json!(expiration), "{json}");
    let tokens = setup.tokens();
    assert_eq!(
        tokens,
        [QueryCiToken {
            id: tokens.first().expect("No token").id,
            ci_access_id: access.id,
            token_hash: CiTokenHash::from(&token),
            pull_request: None,
            created: creation,
            expiration,
        }]
    );
    assert_eq!(
        setup.accesses(),
        [QueryCiAccess {
            last_used: Some(creation),
            ..access
        }]
    );
    let shown = setup.shown().await.expect("No access");
    assert_eq!((shown.last_used, shown.expiration), (Some(creation), None));
}

// Kills a check of the token that the exchange leaves out, a refusal that does not say which check
// failed, and one that prints the token.
#[tokio::test]
async fn a_token_that_github_did_not_give_this_server_opens_nothing() {
    let setup = setup(vec![private()]).await;
    setup.put_ok(with_ids(NAME, REPOSITORY, OWNER)).await;
    let before = setup.accesses();
    let signed = |changes| setup.job(changes);
    let expired = with(setup.claims(&[]), "exp", (NOW - 61).into());
    let no_owner = without(setup.claims(&[]), "repository_owner_id");
    let forged = Issuer::new("key").token(&setup.claims(&[]));

    for (token, code, named) in [
        (None, "oidc_token_invalid", "no token"),
        (Some(forged), "oidc_token_invalid", "signature"),
        (
            Some(signed(&[("aud", "https://bencher.dev")])),
            "oidc_token_invalid",
            CONSOLE_URL,
        ),
        (
            Some(setup.issuer.token(&expired)),
            "oidc_token_invalid",
            "expired",
        ),
        (
            Some(setup.issuer.token(&no_owner)),
            "oidc_token_invalid",
            "repository_owner_id",
        ),
        (
            Some(signed(&[(
                "iss",
                "https://token.actions.githubusercontent.com/octo",
            )])),
            "oidc_issuer_refused",
            "https://token.actions.githubusercontent.com",
        ),
    ] {
        let (status, json) = answer(setup.exchange_request(token.as_ref())).await;

        assert_eq!(
            (status, error_code(&json)),
            (StatusCode::UNAUTHORIZED, code),
            "{named}: {json}"
        );
        assert!(message(&json).contains(named), "{named}: {json}");
        if let Some(token) = token {
            for part in token.as_ref().split('.') {
                assert!(!json.to_string().contains(part), "{named}: {json}");
            }
        }
    }
    assert_eq!((setup.accesses(), setup.tokens()), (before, Vec::new()));
}

// Kills a server that takes a token it could not check, or ends an access, while GitHub is down.
#[tokio::test]
async fn an_exchange_waits_for_github_to_answer() {
    let setup = setup(Vec::new()).await;
    setup.stop_github().await;
    insert_access(&setup);

    let message = setup
        .assert_refused(&[], StatusCode::SERVICE_UNAVAILABLE, "github_unreachable")
        .await;

    assert!(message.contains("https://github.com"), "{message}");
}

// Kills a job of another repository that gets a token, by the approved name with another ID or by
// another issuer's row, one whose owner is new, and an owner's change that leaves the access live.
#[tokio::test]
async fn only_a_job_of_the_repository_gets_a_token() {
    let other_id = OTHER_REPOSITORY.to_string();
    let other_owner = OTHER_OWNER.to_string();
    let setup = setup(vec![private()]).await;
    setup.put_ok(with_ids(NAME, REPOSITORY, OWNER)).await;

    // Another repository, and a new one with the old name.
    for changes in [
        &[
            ("repository", OTHER_NAME),
            ("repository_id", other_id.as_str()),
        ][..],
        &[("repository_id", other_id.as_str())],
    ] {
        let message = setup
            .assert_refused(changes, StatusCode::NOT_FOUND, "ci_access_not_found")
            .await;
        assert!(message.contains(&other_id), "{message}");
    }

    for used in [false, true] {
        if used {
            setup.put_ok(with_ids(NAME, REPOSITORY, OWNER)).await;
            setup.exchange_ok(&[]).await;
        }
        let before = setup.newest();
        setup.clock.advance(1);
        let transferred = [
            ("repository", TRANSFERRED),
            ("repository_owner_id", other_owner.as_str()),
        ];

        let (status, json) = setup.exchange(&transferred).await;

        assert_eq!(status, StatusCode::FORBIDDEN, "{json}");
        assert_eq!(error_code(&json), "ci_access_owner_changed");
        assert_eq!(
            setup.newest(),
            QueryCiAccess {
                ended: Some(setup.clock.now()),
                end_reason: Some(CiAccessEnd::OwnerChanged),
                // GitHub signed the new name with the repository's ID
                full_name: TRANSFERRED.parse().expect("Invalid name"),
                ..before
            }
        );
        // It stays ended, also for the old owner.
        for changes in [&transferred[..], &[]] {
            setup
                .assert_refused(changes, StatusCode::NOT_FOUND, "ci_access_not_found")
                .await;
        }
    }

    // The server has moved to another GitHub since the access was given.
    setup.put_ok(with_ids(NAME, REPOSITORY, OWNER)).await;
    diesel::update(schema::ci_access::table.find(setup.newest().id))
        .set(schema::ci_access::issuer.eq("https://github.example.com/_services/token"))
        .execute(&mut setup.server.db_conn())
        .expect("Failed to move the access");
    setup
        .assert_refused(&[], StatusCode::NOT_FOUND, "ci_access_not_found")
        .await;
}

// Kills an answer that tells a private project with no access from a project that does not exist.
#[tokio::test]
async fn a_project_that_gives_no_access_looks_like_none() {
    let setup = setup(vec![private()]).await;
    let Setup {
        server,
        leader,
        org,
        ..
    } = &setup;
    // Another repository's access, one that ended, and one of a project that was deleted.
    let removed = server.create_project(leader, org, "Removed Access").await;
    let deleted = server.create_project(leader, org, "Deleted Project").await;
    let empty = server.create_project(leader, org, "Empty Project").await;
    setup.put_ok(with_ids(NAME, REPOSITORY, OWNER)).await;
    diesel::update(schema::ci_access::table)
        .set(schema::ci_access::repository_id.eq(i64::try_from(OTHER_REPOSITORY).expect("An ID")))
        .execute(&mut server.db_conn())
        .expect("Failed to change the repository");
    for project in [&removed, &deleted] {
        let (status, json) =
            put_to(server, project, leader, with_ids(NAME, REPOSITORY, OWNER)).await;
        assert_eq!(status, StatusCode::OK, "{json}");
    }
    diesel::update(
        schema::ci_access::table.filter(
            schema::ci_access::project_id.eq_any(
                schema::project::table
                    .filter(schema::project::uuid.eq(removed.uuid))
                    .select(schema::project::id),
            ),
        ),
    )
    .set((
        schema::ci_access::ended.eq(at(NOW)),
        schema::ci_access::end_reason.eq(CiAccessEnd::Removed),
    ))
    .execute(&mut server.db_conn())
    .expect("Failed to remove the access");
    diesel::update(schema::project::table.filter(schema::project::uuid.eq(deleted.uuid)))
        .set(schema::project::deleted.eq(at(NOW)))
        .execute(&mut server.db_conn())
        .expect("Failed to delete the project");
    for project in [&setup.project, &removed, &empty] {
        set_visibility(server, project, Visibility::Private);
    }
    let missing = "no-such-project";
    let job = setup.job(&[]);
    let mut answers = Vec::new();

    for project in [
        missing,
        "0b7f1e9c-52a4-4c0c-9f0e-6b1a0d6f3c11",
        setup.project.slug.as_ref(),
        &setup.project.uuid.to_string(),
        removed.slug.as_ref(),
        deleted.slug.as_ref(),
        empty.slug.as_ref(),
    ] {
        let (status, json) = answer(exchange_request(server, project, Some(&job))).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{project}: {json}");
        assert_eq!(error_code(&json), "ci_access_not_found", "{project}");
        for named in [project, NAME, &REPOSITORY.to_string(), "Connections"] {
            assert!(message(&json).contains(named), "{project}: {json}");
        }
        answers.push(message(&json).replace(project, missing));
    }

    answers.dedup();
    assert_eq!(answers.len(), 1, "{answers:?}");
    assert_eq!(setup.tokens(), []);
}

// Kills an approved name with the ID of another repository that opens the project, a refusal that
// does not name both, a name read in one case only, and a rename that stops an access in use.
#[tokio::test]
async fn the_first_job_shows_the_approved_name() {
    let setup = setup(vec![private()]).await;
    setup.put_ok(with_ids(NAME, REPOSITORY, OWNER)).await;

    let message = setup
        .assert_refused(
            &[("repository", OTHER_NAME)],
            StatusCode::FORBIDDEN,
            "ci_access_name_mismatch",
        )
        .await;
    for name in [NAME, OTHER_NAME] {
        assert!(message.contains(name), "{message}");
    }

    setup.exchange_ok(&[("repository", "Octo-Cat/REPO")]).await;
    assert_eq!(repository_of(&setup.newest()).2, "Octo-Cat/REPO");

    let used = setup.newest();
    setup.exchange_ok(&[("repository", RENAMED)]).await;
    assert_eq!(
        setup.accesses(),
        [QueryCiAccess {
            full_name: RENAMED.parse().expect("Invalid name"),
            ..used
        }]
    );
}

// Kills a proof that the first job does not count, a setup that keeps the old name once GitHub has signed
// the new one, or that takes the name of another repository, and a job that a failed setup refuses.
#[tokio::test]
async fn a_proven_access_takes_the_first_job_of_a_renamed_repository() {
    let setup = setup(vec![minted(REPOSITORY, OWNER, NAME)]).await;
    setup.link(REPOSITORY, NAME);
    setup.put_ok(name_alone(NAME)).await;
    assert_eq!(setup.newest().proved, Some(at(NOW)));
    let before = setup.approve(None);

    setup.exchange_ok(&[("repository", RENAMED)]).await;

    assert_eq!(repository_of(&setup.newest()).2, RENAMED);
    let renamed = QueryProjectSetup {
        repository_url: Some(on_github(RENAMED)),
        ..before.clone()
    };
    assert_eq!(setup.approved(), Some(renamed));
    let other = QueryProjectSetup {
        repository_id: Some(repository_id(OTHER_REPOSITORY)),
        ..before
    };
    setup.write(&other);
    setup.exchange_ok(&[("repository", RENAMED)]).await;
    assert_eq!(setup.approved().as_ref(), Some(&other));

    // The job gets its token whatever becomes of the setup
    let own = QueryProjectSetup {
        repository_id: Some(repository_id(REPOSITORY)),
        ..other
    };
    setup.write(&own);
    diesel::sql_query(
        "CREATE TRIGGER fail BEFORE UPDATE ON project_setup BEGIN SELECT RAISE(ABORT, 'injected'); END",
    )
    .execute(&mut setup.server.db_conn())
    .expect("Failed to break the setup");
    setup.exchange_ok(&[("repository", RENAMED)]).await;
    assert_eq!(setup.approved(), Some(own));
}

// Kills a dead link that stops an access given after it, a suspended app that stops nothing, one
// that stops the jobs after it returned, and an unlink that stops them.
#[tokio::test]
async fn only_a_suspended_link_stops_a_job() {
    let setup = setup(vec![private()]).await;
    setup.link_and_give().await;
    setup.uninstall().await;
    setup
        .assert_refused(&[], StatusCode::NOT_FOUND, "ci_access_not_found")
        .await;
    setup.put_ok(name_alone(NAME)).await;
    assert_eq!(
        setup.linked().expect("No link").status,
        LinkedRepositoryStatus::Disconnected
    );
    setup.exchange_ok(&[]).await;

    setup
        .deliver("installation", installation_event("unsuspend"))
        .await;
    setup.link(REPOSITORY, NAME);
    for _ in 0..2 {
        setup
            .deliver("installation", installation_event("suspend"))
            .await;
        setup
            .assert_refused(&[], StatusCode::FORBIDDEN, "ci_access_suspended")
            .await;
        setup
            .deliver("installation", installation_event("unsuspend"))
            .await;
        setup.exchange_ok(&[]).await;
    }

    setup.unlink(&setup.leader.token).await;
    setup.exchange_ok(&[]).await;
}

// Kills an event that a stranger can start from a fork, or by a comment, and gets a token, one that
// ends an access, and a refusal of an event that no stranger can start.
#[tokio::test]
async fn a_job_that_a_stranger_can_start_gets_no_token() {
    let other_owner = OTHER_OWNER.to_string();
    let setup = setup(vec![private()]).await;
    setup.put_ok(with_ids(NAME, REPOSITORY, OWNER)).await;

    for _ in 0..2 {
        for event in ["pull_request_target", "issue_comment"] {
            for changes in [
                &[("event_name", event)][..],
                &[
                    ("event_name", event),
                    ("repository_owner_id", other_owner.as_str()),
                ],
            ] {
                let message = setup
                    .assert_refused(changes, StatusCode::FORBIDDEN, "ci_event_refused")
                    .await;
                for named in [
                    event,
                    "/docs/guides/github-actions/#pull-requests-from-forks",
                ] {
                    assert!(message.contains(named), "{message}");
                }
            }
        }
        setup.exchange_ok(&[("event_name", "schedule")]).await;
    }
    setup.exchange_ok(&[("event_name", "release")]).await;
}

// Kills a number taken from an event whose ref names none, or that GitHub does not sign as a pull
// request's, and one that is left out for a pull request.
#[tokio::test]
async fn only_a_pull_request_token_has_the_number() {
    let setup = setup(vec![private()]).await;
    setup.put_ok(with_ids(NAME, REPOSITORY, OWNER)).await;

    for (event, git_ref, number) in [
        ("pull_request", "refs/pull/1842/merge", Some(1842)),
        // A pull request that was closed runs on its base branch.
        ("pull_request", "refs/heads/main", None),
        ("pull_request", "refs/heads/refs/pull/7/merge", None),
        ("pull_request", "refs/pull/7/head", None),
        ("pull_request", "refs/pull/0/merge", None),
        ("workflow_run", "refs/heads/main", None),
        ("workflow_dispatch", "refs/pull/7/merge", None),
        ("push", "refs/heads/main", None),
    ] {
        setup
            .exchange_ok(&[("event_name", event), ("ref", git_ref)])
            .await;

        let stored = setup.tokens().pop().expect("No token").pull_request;
        assert_eq!(stored.map(u64::from), number, "{event} {git_ref}");
    }
}

// Kills a token through an access that a person removed, or that no job used for 7 days, and an
// access that a job used once and that then runs out.
#[tokio::test]
async fn an_access_that_ended_or_ran_out_gives_no_token() {
    let setup = setup(vec![private()]).await;
    setup.put_ok(with_ids(NAME, REPOSITORY, OWNER)).await;
    setup.age_access(7 * DAY);
    setup
        .assert_refused(&[], StatusCode::NOT_FOUND, "ci_access_not_found")
        .await;

    setup.age_access(7 * DAY - 1);
    setup.exchange_ok(&[]).await;
    setup.age_access(8 * DAY);
    setup.exchange_ok(&[]).await;

    setup.remove().await;
    setup
        .assert_refused(&[], StatusCode::NOT_FOUND, "ci_access_not_found")
        .await;
}

// Kills an unclaimed public project that needs GitHub, a license, or a token that can be read to
// say so, and one that says it of a project that is private.
#[tokio::test]
async fn an_unclaimed_project_says_so_before_the_token_is_read() {
    // No server here can check a token: this GitHub is down, and needs a license.
    let setup = setup_with(Vec::new(), |base| TestServerOptions {
        github_actions: Some(Arc::new(github::actions_on(
            bencher_github_client::GitHubHost::new(base.clone()),
        ))),
        ..TestServerOptions::default()
    })
    .await;
    setup.stop_github().await;
    let foreign = setup.job(&[("iss", "https://gitlab.com")]);
    let no_header: Jwt = "e30.e30.e30".parse().expect("Invalid JWT");
    diesel::delete(schema::organization_role::table)
        .execute(&mut setup.server.db_conn())
        .expect("Failed to unclaim the organization");

    for token in [
        None,
        Some(&no_header),
        Some(&foreign),
        Some(&setup.job(&[])),
    ] {
        let (status, json) = answer(setup.exchange_request(token)).await;
        assert_eq!(status, StatusCode::CONFLICT, "{token:?}: {json}");
        assert_eq!(error_code(&json), "ci_access_unclaimed", "{token:?}");
    }

    set_visibility(&setup.server, &setup.project, Visibility::Private);
    for project in [setup.project.slug.as_ref(), "no-such-project"] {
        let (status, json) = answer(exchange_request(&setup.server, project, None)).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{project}: {json}");
        assert_eq!(error_code(&json), "oidc_token_invalid", "{project}");
    }
}

// Kills a token from a server whose audience other servers have too, and a refusal that does not
// name the setting.
#[tokio::test]
async fn a_loopback_console_gives_no_token() {
    let setup = setup_with(Vec::new(), |_| TestServerOptions {
        console_url: Some("http://localhost:3000".parse().expect("Invalid URL")),
        ..TestServerOptions::default()
    })
    .await;
    insert_access(&setup);

    let message = setup
        .assert_refused(&[], StatusCode::NOT_FOUND, "ci_access_not_found")
        .await;

    assert!(message.contains("console.url"), "{message}");
}

// Kills a token on a GitHub Enterprise Server with no license, and a license asked of a repository
// that has no access.
#[tokio::test]
async fn github_enterprise_server_needs_a_license_to_give_a_token() {
    let setup = setup_with(Vec::new(), |base| TestServerOptions {
        github_actions: Some(Arc::new(github::actions_on(
            bencher_github_client::GitHubHost::new(base.clone()),
        ))),
        ..TestServerOptions::default()
    })
    .await;
    setup
        .assert_refused(&[], StatusCode::NOT_FOUND, "ci_access_not_found")
        .await;
    insert_access(&setup);
    // An event that never gets a token, and an owner that ends the access, wait for the license.
    for changes in [
        &[][..],
        &[("event_name", "issue_comment")],
        &[("repository_owner_id", "1025")],
    ] {
        setup
            .assert_refused(
                changes,
                StatusCode::PAYMENT_REQUIRED,
                "enterprise_plan_required",
            )
            .await;
    }

    setup.server.license_org(&setup.leader, &setup.org).await;
    setup.exchange_ok(&[]).await;
}

// Kills an exchange that writes what it read before another request changed it: a token of an access
// that a person has just removed, and one by a name that nothing proves any more.
#[tokio::test]
async fn an_exchange_reads_the_access_again_as_it_writes() {
    let setup = setup(vec![minted(REPOSITORY, OWNER, NAME)]).await;
    setup.link(REPOSITORY, NAME);
    setup.put_ok(name_alone(NAME)).await;
    let renamed = setup.job(&[("repository", RENAMED)]);
    let unlink = bearer_request(
        &setup.server,
        Method::DELETE,
        &github_path(&setup.project),
        &setup.leader.token,
    );

    let answers = setup
        .server
        .send_behind_the_writer(vec![
            vec![unlink],
            vec![setup.exchange_request(Some(&renamed))],
        ])
        .await;

    let [(unlinked, _), (status, body)] = &answers[..] else {
        panic!("{answers:?}");
    };
    assert_eq!(*unlinked, StatusCode::NO_CONTENT);
    assert_eq!(*status, StatusCode::FORBIDDEN, "{body}");
    assert!(body.contains("ci_access_name_mismatch"), "{body}");
    let access = setup.newest();
    assert_eq!((access.proved, access.last_used), (None, None));

    let remove = setup
        .server
        .client
        .delete(setup.server.api_url(&ci_path(&setup.project)))
        .headers(setup.server.fresh_session(&setup.leader));
    let answers = setup
        .server
        .send_behind_the_writer(vec![
            vec![remove],
            vec![setup.exchange_request(Some(&setup.job(&[])))],
        ])
        .await;

    let [(removed, _), (status, body)] = &answers[..] else {
        panic!("{answers:?}");
    };
    assert_eq!(*removed, StatusCode::NO_CONTENT);
    assert_eq!(*status, StatusCode::NOT_FOUND, "{body}");
    assert!(body.contains("ci_access_not_found"), "{body}");
    assert_eq!(setup.newest().last_used, None);
    assert_eq!(setup.tokens(), []);
}

// Kills 2 jobs at once of which one gets no token, and an owner's change that 2 jobs write.
#[tokio::test]
async fn two_jobs_at_once_each_get_an_answer() {
    let setup = setup(vec![private()]).await;
    setup.put_ok(with_ids(NAME, REPOSITORY, OWNER)).await;
    let pair = |changes: &[(&str, &str)]| {
        let job = setup.job(changes);
        vec![vec![
            setup.exchange_request(Some(&job)),
            setup.exchange_request(Some(&job)),
        ]]
    };

    let answers = setup.server.send_behind_the_writer(pair(&[])).await;
    for (status, body) in &answers {
        assert_eq!(*status, StatusCode::CREATED, "{body}");
    }
    assert_eq!(setup.tokens().len(), 2);

    let mut codes = setup
        .server
        .send_behind_the_writer(pair(&[("repository_owner_id", "1025")]))
        .await
        .into_iter()
        .map(|(status, _)| status.as_u16())
        .collect::<Vec<_>>();
    codes.sort_unstable();
    assert_eq!(codes, [403, 404]);
}

// Kills expired tokens that pile up, also those of a project whose jobs no longer come, and a live one
// that the next exchange takes away from a job that still runs.
#[tokio::test]
async fn an_exchange_sweeps_the_expired_tokens_of_every_access() {
    let setup = setup(vec![private()]).await;
    let Setup {
        server,
        clock,
        leader,
        org,
        ..
    } = &setup;
    let other = server.create_project(leader, org, "Other Project").await;
    let (status, json) = put_to(server, &other, leader, with_ids(NAME, REPOSITORY, OWNER)).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    setup.put_ok(with_ids(NAME, REPOSITORY, OWNER)).await;
    let exchange_other = exchange_request(server, other.slug.as_ref(), Some(&setup.job(&[])));
    let (status, json) = answer(exchange_other).await;
    assert_eq!(status, StatusCode::CREATED, "{json}");
    setup.exchange_ok(&[]).await;
    clock.advance(1);
    setup.exchange_ok(&[]).await;
    let [_others, _first, second] = &setup.tokens()[..] else {
        panic!("{:?}", setup.tokens());
    };

    // The first token of each project ends now, and the second in 1 second.
    clock.advance(15 * 60 - 1);
    setup.exchange_ok(&[]).await;

    let [second_now, _third] = &setup.tokens()[..] else {
        panic!("{:?}", setup.tokens());
    };
    assert_eq!(second_now, second);
}

// Kills an exchange that no limit holds, a limit on the address that a token with no valid
// signature does not spend, one on the repository that such a token spends, and one repository that
// spends the limit of another.
#[tokio::test]
async fn an_address_and_a_repository_each_have_a_limit() {
    let limited = |json: serde_json::Value| {
        let limits: JsonRateLimiting = serde_json::from_value(json).expect("Invalid limits");
        move |_: &url::Url| TestServerOptions {
            rate_limiting: Some(RateLimiting::from(limits)),
            ..TestServerOptions::default()
        }
    };
    let two = serde_json::json!({ "minute": 2 });

    let options = limited(serde_json::json!({ "public": { "requests": two } }));
    let setup = setup_with(vec![], options).await;
    for (address, status) in [
        ("198.51.100.1", StatusCode::UNAUTHORIZED),
        ("198.51.100.1", StatusCode::UNAUTHORIZED),
        ("198.51.100.1", StatusCode::TOO_MANY_REQUESTS),
        ("198.51.100.2", StatusCode::UNAUTHORIZED),
    ] {
        let request = setup
            .exchange_request(None)
            .header("X-Forwarded-For", address);
        let (answered, json) = answer(request).await;
        assert_eq!(answered, status, "{address}: {json}");
    }

    let options = limited(serde_json::json!({ "project": { "requests": two } }));
    let setup = setup_with(vec![], options).await;
    let forged = Issuer::new("key").token(&setup.claims(&[]));
    for _ in 0..3 {
        let (status, json) = answer(setup.exchange_request(Some(&forged))).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{json}");
    }
    let other_id = OTHER_REPOSITORY.to_string();
    for (changes, status) in [
        (&[][..], StatusCode::NOT_FOUND),
        (&[], StatusCode::NOT_FOUND),
        (&[], StatusCode::TOO_MANY_REQUESTS),
        (
            &[("repository_id", other_id.as_str())],
            StatusCode::NOT_FOUND,
        ),
    ] {
        let (answered, json) = setup.exchange(changes).await;
        assert_eq!(answered, status, "{changes:?}: {json}");
        if status == StatusCode::TOO_MANY_REQUESTS {
            assert_eq!(error_code(&json), "rate_limited");
            assert!(message(&json).contains("repository"), "{json}");
        }
    }
}

// Kills a line of the server's log that holds GitHub's token or the one that the job gets.
#[tokio::test]
async fn no_log_line_holds_a_token() {
    let log = LogCapture::default();
    let logger = log.logger();
    let setup = setup_with(vec![private_answer()], |_| TestServerOptions {
        log: Some(logger),
        ..TestServerOptions::default()
    })
    .await;
    setup.put_ok(with_ids(NAME, REPOSITORY, OWNER)).await;
    let mut secrets = Vec::new();
    for changes in [
        &[][..],
        &[("aud", "https://bencher.dev")],
        &[("event_name", "issue_comment")],
    ] {
        let job = setup.job(changes);
        let (_, json) = answer(setup.exchange_request(Some(&job))).await;
        secrets.extend(job.as_ref().split('.').skip(1).map(ToOwned::to_owned));
        if let Some(token) = json["token"].as_str() {
            // Any request that sends it as a credential is refused, and does not log it either.
            let response = bearer_request(&setup.server, Method::GET, "/v0/users", token)
                .send()
                .await
                .expect("Request failed");
            assert!(!response.status().is_success());
            secrets.push(token.to_owned());
        }
    }
    assert_eq!(secrets.len(), 7);
    // The token alone, and not in an object, is a body that no exchange can read.
    let job = setup.job(&[]);
    let request = setup.exchange_request(None).json(job.as_ref());
    let (status, json) = answer(request).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{json}");
    for part in job.as_ref().split('.').skip(1) {
        assert!(!json.to_string().contains(part), "{json}");
        secrets.push(part.to_owned());
    }

    let lines = log.lines();
    assert!(
        lines.iter().any(|line| line.contains("/ci/tokens")),
        "{lines:?}"
    );
    for line in lines {
        for secret in &secrets {
            assert!(!line.contains(secret), "{line}");
        }
    }
}

// Kills a read of the access that fails and is answered as no access: the CLI acts on that code, and
// would then send the run without a credential or with another one.
#[tokio::test]
async fn a_failed_read_of_the_access_is_no_refusal() {
    let setup = setup(vec![private()]).await;
    setup.link_and_give().await;
    diesel::sql_query("ALTER TABLE ci_access RENAME TO ci_access_gone")
        .execute(&mut setup.server.db_conn())
        .expect("Failed to take the table away");

    let (status, json) = setup.exchange(&[]).await;

    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{json}");
    assert_eq!(error_code(&json), "internal_error", "{json}");
}

// Kills a refusal that waits for the database's writer, which every job that a stranger starts could
// then hold up.
#[tokio::test]
async fn a_refusal_needs_no_writer() {
    let setup = setup(vec![private()]).await;
    setup.link_and_give().await;
    let hold = setup.server.hold_the_writer().await;
    for (changes, code) in [
        (&[("repository_id", "4097")][..], "ci_access_not_found"),
        (&[("event_name", "issue_comment")], "ci_event_refused"),
        (&[("repository", OTHER_NAME)], "ci_access_name_mismatch"),
    ] {
        let refused = tokio::time::timeout(TIMEOUT, setup.exchange(changes)).await;
        let (_, json) = refused.expect("The refusal waits for the writer");
        assert_eq!(error_code(&json), code, "{json}");
    }
    drop(hold);
}

/// The results of a run, which the CLI has from the benchmarks that it ran.
fn run_of(project: &TestProject, branch: &str) -> serde_json::Value {
    serde_json::json!({
        "project": project.slug,
        "branch": branch,
        "testbed": "ci-runner",
        "start_time": "2024-01-01T00:00:00Z",
        "end_time": "2024-01-01T00:01:00Z",
        "results": [r#"{"bench": [{"measures": {"latency": {"value": 1.0}}}]}"#],
        "bmf_version": 1,
    })
}

/// The same run on Bencher's bare metal, where a runner has the results.
fn remote_run_of(project: &TestProject, branch: &str) -> serde_json::Value {
    let run = with(run_of(project, branch), "results", serde_json::json!([]));
    let image = format!("localhost/{}:v1", project.slug);
    with(run, "job", serde_json::json!({ "image": image }))
}

fn sha256(data: &[u8]) -> String {
    format!("sha256:{}", Sha256::compute(data))
}

/// What the API answers the credential.
async fn send(
    server: &TestServer,
    method: Method,
    path: &str,
    token: &str,
    body: Option<&serde_json::Value>,
) -> (StatusCode, serde_json::Value) {
    let request = bearer_request(server, method, path, token);
    answer(if let Some(body) = body {
        request.json(body)
    } else {
        request
    })
    .await
}

async fn send_ok<T: DeserializeOwned>(
    server: &TestServer,
    method: Method,
    path: &str,
    token: &str,
    body: Option<&serde_json::Value>,
) -> T {
    let (status, json) = send(server, method, path, token, body).await;
    assert!(status.is_success(), "{path}: {status} {json}");
    serde_json::from_value(json).expect("Invalid body")
}

fn path_in(project: &TestProject, rest: &str) -> String {
    format!("/v0/projects/{}{rest}", project.slug)
}

fn uploads_path(project: &TestProject, report: ReportUuid) -> String {
    path_in(project, &format!("/reports/{report}/uploads"))
}

fn new_file(size: usize) -> serde_json::Value {
    serde_json::json!({ "iteration": 0, "path": "output.txt", "size": size })
}

fn chunk_request(
    server: &TestServer,
    upload_path: &str,
    token: &str,
    offset: usize,
    data: &'static [u8],
) -> reqwest::RequestBuilder {
    bearer_request(server, Method::PATCH, upload_path, token)
        .query(&[("offset", offset)])
        .header(http::header::CONTENT_TYPE, "application/octet-stream")
        .body(data)
}

/// A spec for every job that names none, and an image `v1` in the project's registry.
async fn bare_metal(server: &TestServer, admin: &TestUser, user: &TestUser, project: &TestProject) {
    let spec = serde_json::json!({
        "name": "CI Spec",
        "os": "linux",
        "architecture": "x86_64",
        "cpu": 2,
        "memory": 4_294_967_296i64,
        "disk": 10_737_418_240i64,
        "fallback": true,
    });
    send_ok::<serde_json::Value>(server, Method::POST, "/v0/specs", &admin.token, Some(&spec))
        .await;
    let slug: &str = project.slug.as_ref();
    let push = server.oci_push_token(user, project);
    let config = server.upload_blob(slug, &push, b"config").await;
    let layer = server.upload_blob(slug, &push, b"layer").await;
    let response = bearer_request(
        server,
        Method::PUT,
        &format!("/v2/{slug}/manifests/v1"),
        &push,
    )
    .header(
        http::header::CONTENT_TYPE,
        "application/vnd.oci.image.manifest.v1+json",
    )
    .body(create_oci_manifest(&config, &layer))
    .send()
    .await
    .expect("Request failed");
    assert_eq!(response.status(), StatusCode::CREATED, "manifest");
}

// All that `bencher run` asks of the API for a private project, in its order: the project, the
// submit, the job, the report, and a file, whose upload goes on with the token of a second exchange.
// Kills an operation that a job needs and that refuses it, and a report that does not say which
// access sent it.
#[tokio::test]
async fn a_job_sends_a_run_of_a_private_project_and_its_file() {
    let setup = setup(vec![private()]).await;
    let Setup {
        server,
        admin,
        leader,
        org,
        project,
        ..
    } = &setup;
    server.license_org(admin, org).await;
    set_visibility(server, project, Visibility::Private);
    bare_metal(server, admin, leader, project).await;
    let access = setup.put_ok(with_ids(NAME, REPOSITORY, OWNER)).await;
    let token = setup.exchange_ok(&[]).await;
    let token = token.as_ref();

    let shown: JsonProject = send_ok(server, Method::GET, &path_in(project, ""), token, None).await;
    assert_eq!(shown.uuid, project.uuid);
    let run = remote_run_of(project, "main");
    let report: JsonReport = send_ok(server, Method::POST, "/v0/run", token, Some(&run)).await;
    let sender = report.ci_access.map(|access| access.uuid);
    assert_eq!(sender, Some(access.uuid));
    assert!(report.user.is_none() && report.project_key.is_none());
    let job = report.job.expect("No job");
    let job: JsonJob = send_ok(
        server,
        Method::GET,
        &path_in(project, &format!("/jobs/{job}")),
        token,
        None,
    )
    .await;
    assert_eq!(job.status, JobStatus::Pending);
    let report_path = path_in(project, &format!("/reports/{}", report.uuid));
    let read: JsonReport = send_ok(server, Method::GET, &report_path, token, None).await;
    assert_eq!(read.ci_access.map(|access| access.uuid), sender);

    let upload: JsonArtifactUpload = send_ok(
        server,
        Method::POST,
        &uploads_path(project, report.uuid),
        token,
        Some(&new_file(4)),
    )
    .await;
    let upload_path = format!("{}/{}", uploads_path(project, report.uuid), upload.upload);
    let (status, json) = answer(chunk_request(server, &upload_path, token, 0, b"ab")).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    // A long run gets a new token before the old one ends.
    setup.clock.advance(14 * 60);
    let second = setup.exchange_ok(&[]).await;
    setup.clock.advance(60);
    let (status, json) = send(server, Method::GET, &upload_path, token, None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{json}");
    let second = second.as_ref();
    let upload: JsonArtifactUpload = send_ok(server, Method::GET, &upload_path, second, None).await;
    assert_eq!(upload.offset, 2);
    let (status, json) = answer(chunk_request(server, &upload_path, second, 2, b"cd")).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    let finish = serde_json::json!({ "digest": sha256(b"abcd") });
    let artifact: JsonArtifact =
        send_ok(server, Method::PUT, &upload_path, second, Some(&finish)).await;
    let read: JsonReport = send_ok(server, Method::GET, &report_path, second, None).await;
    let stored: Vec<_> = read
        .artifacts
        .unwrap_or_default()
        .into_iter()
        .map(|artifact| artifact.uuid)
        .collect();
    assert_eq!(stored, [artifact.uuid]);
}

// Kills an operation that a job can use on a project that is not its own, even one that anyone may
// view, and a refusal that shows that a private project exists.
#[tokio::test]
async fn a_job_reaches_no_other_project() {
    let setup = setup(vec![private()]).await;
    let Setup {
        server,
        admin,
        leader,
        org,
        ..
    } = &setup;
    setup.put_ok(with_ids(NAME, REPOSITORY, OWNER)).await;
    let token = setup.exchange_ok(&[]).await;
    let token = token.as_ref();
    let shown = server.create_project(leader, org, "Shown Project").await;
    let hidden = server.create_project(leader, org, "Hidden Project").await;
    bare_metal(server, admin, leader, &shown).await;
    let mut others = Vec::new();
    for (project, status, code) in [
        (&shown, StatusCode::FORBIDDEN, "permission_denied"),
        (&hidden, StatusCode::NOT_FOUND, "project_not_found"),
    ] {
        let run = run_of(project, "main");
        let report: JsonReport =
            send_ok(server, Method::POST, "/v0/run", &leader.token, Some(&run)).await;
        let uploads = uploads_path(project, report.uuid);
        let upload: JsonArtifactUpload = send_ok(
            server,
            Method::POST,
            &uploads,
            &leader.token,
            Some(&new_file(4)),
        )
        .await;
        let upload = format!("{uploads}/{}", upload.upload);
        others.push((project, report, uploads, upload, status, code));
    }
    let remote = remote_run_of(&shown, "main");
    let remote: JsonReport = send_ok(
        server,
        Method::POST,
        "/v0/run",
        &leader.token,
        Some(&remote),
    )
    .await;
    let job = remote.job.expect("No job");
    set_visibility(server, &hidden, Visibility::Private);

    let archive = serde_json::json!({ "archived": true });
    let finish = serde_json::json!({ "digest": sha256(b"abcd") });
    for (project, report, uploads, upload, status, code) in &others {
        for (method, path, body) in [
            (Method::GET, path_in(project, ""), None),
            (Method::GET, path_in(project, "/branches"), None),
            (
                Method::PATCH,
                path_in(project, "/branches/main"),
                Some(&archive),
            ),
            (Method::GET, path_in(project, &format!("/jobs/{job}")), None),
            (
                Method::GET,
                path_in(project, &format!("/reports/{}", report.uuid)),
                None,
            ),
            (Method::POST, uploads.clone(), Some(&new_file(4))),
            (Method::GET, upload.clone(), None),
            (Method::PUT, upload.clone(), Some(&finish)),
        ] {
            let (answered, json) = send(server, method.clone(), &path, token, body).await;
            let refused = (answered, error_code(&json));
            assert_eq!(refused, (*status, *code), "{method} {path}: {json}");
        }
        let (answered, json) = answer(chunk_request(server, upload, token, 0, b"abcd")).await;
        assert_eq!((answered, error_code(&json)), (*status, *code), "{json}");
        // As for the key of another project.
        let run = run_of(project, "from-ci");
        let (answered, json) = send(server, Method::POST, "/v0/run", token, Some(&run)).await;
        let refused = (answered, error_code(&json));
        let expected = if project.uuid == hidden.uuid {
            (*status, *code)
        } else {
            (StatusCode::UNAUTHORIZED, "invalid_credential")
        };
        assert_eq!(refused, expected, "{json}");

        // Nothing has changed there.
        let branches: JsonBranches = send_ok(
            server,
            Method::GET,
            &path_in(project, "/branches"),
            &leader.token,
            None,
        )
        .await;
        let names: Vec<_> = branches
            .0
            .iter()
            .map(|branch| branch.name.as_ref())
            .collect();
        assert_eq!(names, ["main"], "{}", project.slug);
        let upload: JsonArtifactUpload =
            send_ok(server, Method::GET, upload, &leader.token, None).await;
        assert_eq!(upload.offset, 0, "{}", project.slug);
    }
}

// Kills a job that adds to, reads, or finishes the files of a report that somebody else sent, or
// that a job sent through an access that has ended since, one that cancels an upload, and a report
// that is missing and is answered as one that is not the job's own.
#[tokio::test]
async fn a_job_uploads_only_to_the_reports_of_its_access() {
    let setup = setup(vec![private()]).await;
    let Setup {
        server,
        leader,
        org,
        project,
        ..
    } = &setup;
    let key = server
        .create_project_key(leader, project, "ci-key")
        .await
        .key;
    let body = with_ids(NAME, REPOSITORY, OWNER);
    setup.put_ok(body.clone()).await;
    let ended = setup.exchange_ok(&[]).await;
    let run = run_of(project, "main");
    let mut others = Vec::new();
    for token in [ended.as_ref(), key.as_ref()] {
        let report: JsonReport = send_ok(server, Method::POST, "/v0/run", token, Some(&run)).await;
        let uploads = uploads_path(project, report.uuid);
        let upload: JsonArtifactUpload =
            send_ok(server, Method::POST, &uploads, token, Some(&new_file(4))).await;
        let upload = format!("{uploads}/{}", upload.upload);
        others.push((uploads, upload));
    }
    setup.remove().await;
    setup.put_ok(body).await;
    let token = setup.exchange_ok(&[]).await;
    let token = token.as_ref();

    let finish = serde_json::json!({ "digest": sha256(b"abcd") });
    let refused = (StatusCode::FORBIDDEN, "ci_token_not_allowed");
    for (uploads, upload) in &others {
        for (method, path, body) in [
            (Method::POST, uploads, Some(&new_file(4))),
            (Method::GET, upload, None),
            (Method::PUT, upload, Some(&finish)),
        ] {
            let (status, json) = send(server, method.clone(), path, token, body).await;
            assert_eq!((status, error_code(&json)), refused, "{method}: {json}");
        }
        let (status, json) = answer(chunk_request(server, upload, token, 0, b"abcd")).await;
        assert_eq!((status, error_code(&json)), refused, "{json}");
        let upload: JsonArtifactUpload =
            send_ok(server, Method::GET, upload, &leader.token, None).await;
        assert_eq!(upload.offset, 0);
    }

    // The report of a private project is as missing as one that does not exist.
    let hidden = server.create_project(leader, org, "Hidden Project").await;
    let hidden_run = run_of(&hidden, "main");
    let hidden_report: JsonReport = send_ok(
        server,
        Method::POST,
        "/v0/run",
        &leader.token,
        Some(&hidden_run),
    )
    .await;
    set_visibility(server, &hidden, Visibility::Private);
    let none = ReportUuid::new();
    let mut missing = Vec::new();
    for report in [none, hidden_report.uuid] {
        let uploads = uploads_path(project, report);
        let (status, json) = send(server, Method::POST, &uploads, token, Some(&new_file(4))).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{json}");
        assert_eq!(error_code(&json), "report_not_found", "{json}");
        missing.push(message(&json).replace(&report.to_string(), "the report"));
    }
    assert_eq!(missing[0], missing[1]);

    let report: JsonReport = send_ok(server, Method::POST, "/v0/run", token, Some(&run)).await;
    let uploads = uploads_path(project, report.uuid);
    let own: JsonArtifactUpload =
        send_ok(server, Method::POST, &uploads, token, Some(&new_file(4))).await;
    let own = format!("{uploads}/{}", own.upload);
    let (status, json) = send(server, Method::DELETE, &own, token, None).await;
    assert_eq!((status, error_code(&json)), refused, "{json}");
    send_ok::<JsonArtifactUpload>(server, Method::GET, &own, token, None).await;
}

// Kills a job that spends none of its project's 2 limits, for its requests and for its runs.
#[tokio::test]
async fn a_job_has_the_limits_of_its_project() {
    for (limits, method) in [
        (
            serde_json::json!({ "requests": { "minute": 2 } }),
            Method::GET,
        ),
        (serde_json::json!({ "runs": { "minute": 2 } }), Method::POST),
    ] {
        let rate_limiting: JsonRateLimiting =
            serde_json::from_value(serde_json::json!({ "project": limits }))
                .expect("Invalid rate limits");
        let setup = setup_with(Vec::new(), |_| TestServerOptions {
            rate_limiting: Some(RateLimiting::from(rate_limiting)),
            ..TestServerOptions::default()
        })
        .await;
        let project = &setup.project;
        let token = seed_ci_token(&setup.server, project.uuid, setup.leader.uuid);
        let run = run_of(project, "main");
        let (path, body) = if method == Method::GET {
            (path_in(project, ""), None)
        } else {
            ("/v0/run".to_owned(), Some(&run))
        };
        for _ in 0..2 {
            send_ok::<serde_json::Value>(
                &setup.server,
                method.clone(),
                &path,
                token.as_ref(),
                body,
            )
            .await;
        }
        let (status, json) = send(&setup.server, method.clone(), &path, token.as_ref(), body).await;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{method}: {json}");
        assert_eq!(error_code(&json), "rate_limited", "{method}");
    }
}

// Kills a bare metal job of a repository that has another priority than one by the project's key,
// and one of an unclaimed project that goes before those that somebody claimed.
#[tokio::test]
async fn a_jobs_run_has_the_priority_of_its_project() {
    let setup = setup(vec![private()]).await;
    let Setup {
        server,
        admin,
        leader,
        project,
        ..
    } = &setup;
    bare_metal(server, admin, leader, project).await;
    let key = server
        .create_project_key(leader, project, "ci-key")
        .await
        .key;
    setup.put_ok(with_ids(NAME, REPOSITORY, OWNER)).await;
    let token = setup.exchange_ok(&[]).await;
    let run = remote_run_of(project, "main");
    for priority in [Priority::Free, Priority::Unclaimed] {
        if priority == Priority::Unclaimed {
            diesel::delete(schema::organization_role::table)
                .execute(&mut server.db_conn())
                .expect("Failed to unclaim the organization");
        }
        for credential in [token.as_ref(), key.as_ref()] {
            let report: JsonReport =
                send_ok(server, Method::POST, "/v0/run", credential, Some(&run)).await;
            let stored: Priority = schema::job::table
                .filter(schema::job::uuid.eq(report.job.expect("No job")))
                .select(schema::job::priority)
                .first(&mut server.db_conn())
                .expect("Failed to read the job");
            assert_eq!(stored, priority);
        }
    }
}

// Kills a change of a branch that a job can make besides its archive, also one that comes with the
// archive, and a branch that a job archives and that is still listed.
#[tokio::test]
async fn a_job_only_archives_a_branch() {
    let setup = setup(vec![private()]).await;
    let Setup {
        server,
        leader,
        project,
        ..
    } = &setup;
    let branches = path_in(project, "/branches");
    for name in ["main", "pull-request"] {
        let body = serde_json::json!({ "name": name, "slug": name });
        send_ok::<JsonBranch>(server, Method::POST, &branches, &leader.token, Some(&body)).await;
    }
    setup.put_ok(with_ids(NAME, REPOSITORY, OWNER)).await;
    let token = setup.exchange_ok(&[]).await;
    let token = token.as_ref();
    let branch = format!("{branches}/pull-request");
    let before: serde_json::Value =
        send_ok(server, Method::GET, &branch, &leader.token, None).await;

    for body in [
        serde_json::json!({}),
        serde_json::json!({ "name": "renamed" }),
        serde_json::json!({ "slug": "renamed" }),
        serde_json::json!({ "start_point": { "branch": "main" } }),
        serde_json::json!({ "start_point": { "reset": true } }),
        serde_json::json!({ "archived": false }),
        serde_json::json!({ "archived": true, "name": "renamed" }),
        serde_json::json!({ "archived": true, "slug": "renamed" }),
        serde_json::json!({ "archived": true, "start_point": { "reset": true } }),
    ] {
        let (status, json) = send(server, Method::PATCH, &branch, token, Some(&body)).await;
        let refused = (status, error_code(&json));
        assert_eq!(
            refused,
            (StatusCode::FORBIDDEN, "ci_token_not_allowed"),
            "{body}: {json}"
        );
        let after: serde_json::Value =
            send_ok(server, Method::GET, &branch, &leader.token, None).await;
        assert_eq!(after, before, "{body}");
    }

    // As `bencher archive --branch` finds the branch by its name.
    let named = format!("{branches}?name=pull-request");
    let found: JsonBranches = send_ok(server, Method::GET, &named, token, None).await;
    let [found] = found.0.as_slice() else {
        panic!("Not 1 branch: {found:?}");
    };
    let archived: JsonBranch = send_ok(
        server,
        Method::PATCH,
        &format!("{branches}/{}", found.uuid),
        token,
        Some(&serde_json::json!({ "archived": true })),
    )
    .await;
    assert!(archived.archived.is_some());
    let found: JsonBranches = send_ok(server, Method::GET, &named, token, None).await;
    assert!(found.0.is_empty());
}

// Kills a run that goes on after a person removed the access, whose token has minutes to live.
#[tokio::test]
async fn a_removed_access_stops_a_run_at_its_next_request() {
    let setup = setup(vec![private()]).await;
    let Setup {
        server, project, ..
    } = &setup;
    setup.put_ok(with_ids(NAME, REPOSITORY, OWNER)).await;
    let token = setup.exchange_ok(&[]).await;
    let token = token.as_ref();
    let run = run_of(project, "main");
    let report: JsonReport = send_ok(server, Method::POST, "/v0/run", token, Some(&run)).await;
    let uploads = uploads_path(project, report.uuid);
    let upload: JsonArtifactUpload =
        send_ok(server, Method::POST, &uploads, token, Some(&new_file(4))).await;

    setup.remove().await;

    let stopped = (StatusCode::UNAUTHORIZED, "invalid_credential");
    let upload = format!("{uploads}/{}", upload.upload);
    let (status, json) = answer(chunk_request(server, &upload, token, 0, b"abcd")).await;
    assert_eq!((status, error_code(&json)), stopped, "{json}");
    let (status, json) = send(server, Method::POST, "/v0/run", token, Some(&run)).await;
    assert_eq!((status, error_code(&json)), stopped, "{json}");
    // Also where the public may look, so that a job learns it from any request.
    let (status, json) = send(server, Method::GET, &path_in(project, ""), token, None).await;
    assert_eq!((status, error_code(&json)), stopped, "{json}");
}

/// The refusal of a job's exchange, as the setup keeps it.
fn refused_exchange(code: &str, at: DateTime, repository: Option<&str>) -> SetupRefusal {
    SetupRefusal {
        request: SetupRequest::Exchange,
        code: code.to_owned(),
        at,
        repository: repository.map(|name| name.parse().expect("Invalid name")),
    }
}

/// The setup once it has kept the refusal, and nothing else has changed.
fn with_refusal(setup: &QueryProjectSetup, refusal: SetupRefusal) -> QueryProjectSetup {
    QueryProjectSetup {
        modified: refusal.at,
        progress: SetupProgress {
            refusal: Some(StoredJson(refusal)),
            ..setup.progress.clone()
        },
        ..setup.clone()
    }
}

/// How the exchange refuses a job of the setup's repository.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Refusal {
    NoAccess,
    Event,
    NewOwner,
    NewName,
    Suspended,
    NoLicense,
}

impl Refusal {
    /// The refusal's code, and the name that it keeps.
    fn kept(self) -> (&'static str, Option<&'static str>) {
        match self {
            Self::NoAccess => ("ci_access_not_found", None),
            Self::Event => ("ci_event_refused", None),
            Self::NewOwner => ("ci_access_owner_changed", None),
            Self::NewName => ("ci_access_name_mismatch", Some(RENAMED)),
            Self::Suspended => ("ci_access_suspended", None),
            Self::NoLicense => ("enterprise_plan_required", None),
        }
    }

    /// A server whose exchange refuses the job in this way, and the job's own claims.
    async fn setup(self) -> (Setup, Vec<(&'static str, &'static str)>) {
        let setup = setup_with(Vec::new(), |base| TestServerOptions {
            github_actions: (self == Self::NoLicense).then(|| {
                let host = bencher_github_client::GitHubHost::new(base.clone());
                Arc::new(github::actions_on(host))
            }),
            ..TestServerOptions::default()
        })
        .await;
        if self != Self::NoAccess {
            insert_access(&setup);
        }
        if self == Self::Suspended {
            setup.link(REPOSITORY, NAME);
            setup
                .deliver("installation", installation_event("suspend"))
                .await;
        }
        let changes = match self {
            Self::Event => vec![("event_name", "issue_comment")],
            Self::NewOwner => transferred().to_vec(),
            Self::NewName => vec![("repository", RENAMED)],
            Self::NoAccess | Self::Suspended | Self::NoLicense => Vec::new(),
        };
        (setup, changes)
    }
}

// Kills a refused job of the setup's repository that leaves nothing, or anything but its code and the
// new name that it showed, and an answer that shows that the project has a setup.
#[tokio::test]
async fn a_refused_exchange_of_the_setup_is_kept() {
    for refusal in [
        Refusal::NoAccess,
        Refusal::Event,
        Refusal::NewOwner,
        Refusal::NewName,
        Refusal::Suspended,
        Refusal::NoLicense,
    ] {
        // Each server has a GitHub of its own
        let answered = |setup: &Setup, (status, json): (StatusCode, serde_json::Value)| {
            let message = message(&json).replace(setup.github.base().as_str(), "");
            (status, error_code(&json).to_owned(), message)
        };
        let (bare, changes) = refusal.setup().await;
        let expected = answered(&bare, bare.exchange(&changes).await);
        assert!(expected.0.is_client_error(), "{refusal:?}: {expected:?}");
        assert_eq!(bare.approved(), None);

        let (setup, changes) = refusal.setup().await;
        let url = |name: &str| {
            let name = name.parse().expect("Invalid name");
            github_url(setup.server.context().github_actions.host(), &name)
        };
        let before = QueryProjectSetup {
            repository: url(NAME).as_ref().map(RepositoryUrl::key),
            repository_url: url(NAME),
            ..setup.approve_open(None)
        };
        setup.write(&before);
        setup.clock.advance(1);
        let answer = answered(&setup, setup.exchange(&changes).await);

        assert_eq!(answer, expected, "{refusal:?}");
        let (code, name) = refusal.kept();
        let kept = refused_exchange(code, setup.clock.now(), name);
        let before = QueryProjectSetup {
            repository_url: if refusal == Refusal::NewOwner {
                url(TRANSFERRED)
            } else {
                before.repository_url.clone()
            },
            ..before
        };
        assert_eq!(
            setup.approved(),
            Some(with_refusal(&before, kept)),
            "{refusal:?}"
        );
    }
}

// Kills a refusal that is kept although GitHub signed nothing, or signed it for another repository, a
// new one with the old name among them.
#[tokio::test]
async fn a_job_that_nobody_verified_leaves_nothing() {
    let setup = setup(Vec::new()).await;
    insert_access(&setup);
    let before = setup.approve_open(None);
    let other_id = OTHER_REPOSITORY.to_string();
    let forged = Issuer::new("key").token(&setup.claims(&[]));
    for (case, token) in [
        ("no token", None),
        ("a bad signature", Some(forged)),
        (
            "another audience",
            Some(setup.job(&[("aud", "https://bencher.dev")])),
        ),
        (
            "another issuer",
            Some(setup.job(&[("iss", "https://gitlab.com")])),
        ),
        (
            "another repository",
            Some(setup.job(&[("repository", OTHER_NAME), ("repository_id", &other_id)])),
        ),
        (
            "a new one with the old name",
            Some(setup.job(&[("repository_id", &other_id)])),
        ),
    ] {
        let (status, json) = answer(setup.exchange_request(token.as_ref())).await;
        assert!(status.is_client_error(), "{case}: {json}");
        assert_eq!(setup.approved().as_ref(), Some(&before), "{case}");
    }
    let missing = exchange_request(&setup.server, "no-such-project", Some(&setup.job(&[])));
    assert_eq!(answer(missing).await.0, StatusCode::NOT_FOUND);
    assert_eq!(setup.approved(), Some(before));

    let down = self::setup(Vec::new()).await;
    down.stop_github().await;
    let before = down.approve_open(None);
    let (status, json) = down.exchange(&[]).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{json}");
    assert_eq!(down.approved(), Some(before));
}

// Kills a refused job of the repository that holds the project that is kept for the one that waits, a
// token of its that ends a refusal, and a refused job of the one that waits that is not kept.
#[tokio::test]
async fn a_refused_exchange_of_the_holder_is_not_kept() {
    let other_id = OTHER_REPOSITORY.to_string();
    let other = [("repository", OTHER_NAME), ("repository_id", &*other_id)];
    for has_ids in [true, false] {
        let setup = setup(Vec::new()).await;
        insert_access(&setup);
        let before = setup.approve_open(Some(waiting(on_github(OTHER_NAME), has_ids)));
        setup
            .exchange(&[("event_name", "pull_request_target")])
            .await;
        assert_eq!(setup.approved().as_ref(), Some(&before), "{has_ids}");

        setup.clock.advance(1);
        setup.exchange(&other).await;
        let refusal = refused_exchange("ci_access_not_found", setup.clock.now(), None);
        let kept = with_refusal(&before, refusal);
        assert_eq!(setup.approved().as_ref(), Some(&kept), "{has_ids}");

        setup.clock.advance(1);
        let token = setup.exchange_ok(&[]).await;
        let slug: &str = setup.project.slug.as_ref();
        let path = format!("/v0/projects/{slug}/registry/credentials");
        send_ok::<serde_json::Value>(&setup.server, Method::POST, &path, token.as_ref(), None)
            .await;
        assert_eq!(setup.approved(), Some(kept), "{has_ids}");
    }
}

// Kills an access that ended and no longer says which repository the setup is of, and a job whose name
// alone tells when nobody knows an ID.
#[tokio::test]
async fn a_refused_exchange_is_of_the_setup_by_its_id_first() {
    let other_id = OTHER_REPOSITORY.to_string();
    let ended = setup(Vec::new()).await;
    insert_access(&ended);
    ended.approve_open(None);
    ended.remove().await;
    ended.exchange(&[("repository_id", &other_id)]).await;
    assert_eq!(ended.refusal(), None);
    ended.exchange(&[("repository", RENAMED)]).await;
    let now = ended.clock.now();
    let kept = refused_exchange("ci_access_not_found", now, Some(RENAMED));
    assert_eq!(ended.refusal(), Some(kept));

    let unknown = setup(Vec::new()).await;
    unknown.approve_open(None);
    unknown.exchange(&[("repository", RENAMED)]).await;
    assert_eq!(unknown.refusal(), None);
    unknown
        .exchange(&[
            ("repository", "Octo-Cat/Repo"),
            ("repository_id", &other_id),
        ])
        .await;
    let kept = refused_exchange("ci_access_not_found", now, None);
    assert_eq!(unknown.refusal(), Some(kept));
}

// Kills an exchange that waits for the writer, or for another process with the database, to keep its
// refusal.
#[tokio::test]
async fn a_busy_writer_holds_up_no_exchange() {
    let setup = setup(Vec::new()).await;
    let before = setup.approve_open(None);
    let hold = setup.server.hold_the_writer().await;
    let (status, json) = setup.exchange(&[]).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{json}");
    drop(hold);
    assert_eq!(setup.approved().as_ref(), Some(&before));

    let lock = setup.server.hold_the_write_lock();
    let started = Instant::now();
    let (status, json) = setup.exchange(&[]).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{json}");
    assert!(started.elapsed() < BUSY, "{:?}", started.elapsed());
    drop(lock);
    assert_eq!(setup.approved(), Some(before));
}

// Kills a job that shows the approved name and leaves the new name of an earlier job to be approved.
#[tokio::test]
async fn a_refused_job_with_the_approved_name_clears_the_new_one() {
    let setup = setup(Vec::new()).await;
    insert_access(&setup);
    setup.approve_open(None);
    setup.exchange(&[("repository", RENAMED)]).await;
    assert_eq!(setup.ci().await.1.as_deref(), Some("renamed"));
    setup.clock.advance(10);
    setup.exchange(&[("event_name", "issue_comment")]).await;
    let kept = refused_exchange("ci_event_refused", setup.clock.now(), None);
    assert_eq!(setup.refusal(), Some(kept));
    assert_eq!(setup.ci().await.0, "granted");
}

/// What happens between a job that is refused for its new name and the press that approves the name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Between {
    Nothing,
    /// A person removes the access.
    Removed,
    /// 7 days go by.
    RanOut,
    /// The server refuses a run of the setup.
    RefusedRun,
}

// A repository gets a new name before its first job. Kills a setup that does not say so, a press by the
// new name that is refused or takes the access of another repository, a job that is refused after it,
// and a setup that starts again.
#[tokio::test]
async fn a_new_name_that_a_job_showed_can_be_approved() {
    let renamed = [("repository", RENAMED)];
    for is_public in [true, false] {
        for between in [
            Between::Nothing,
            Between::Removed,
            Between::RanOut,
            Between::RefusedRun,
        ] {
            let case = format!("{is_public} {between:?}");
            let now = if is_public {
                public(REPOSITORY, OWNER, RENAMED)
            } else {
                private()
            };
            let setup = setup(vec![now]).await;
            // Another repository had this name, and an access, before
            insert_access(&setup);
            diesel::update(schema::ci_access::table)
                .set((
                    schema::ci_access::repository_id
                        .eq(i64::try_from(OTHER_REPOSITORY).expect("An ID")),
                    schema::ci_access::full_name.eq(RENAMED),
                    schema::ci_access::ended.eq(at(NOW - DAY)),
                    schema::ci_access::end_reason.eq(CiAccessEnd::Replaced),
                ))
                .execute(&mut setup.server.db_conn())
                .expect("Failed to change the access");
            insert_access(&setup);
            let before = setup.approve_open(None);
            assert_eq!(setup.ci().await.0, "granted", "{case}");

            setup.clock.advance(1);
            setup
                .assert_refused(&renamed, StatusCode::FORBIDDEN, "ci_access_name_mismatch")
                .await;
            match between {
                Between::Nothing => {},
                Between::Removed => setup.remove().await,
                Between::RanOut => setup.age_access(7 * DAY),
                Between::RefusedRun => {
                    setup.clock.advance(10);
                    let branch = "4a7e9f1c-0d5b-4c5e-9a55-3f0b8f6f0c11";
                    let run = run_of(&setup.project, branch);
                    let token = &setup.leader.token;
                    let path = "/v0/run";
                    let refused = send(&setup.server, Method::POST, path, token, Some(&run)).await;
                    assert_eq!(refused.0, StatusCode::NOT_FOUND, "{case}");
                    let kept = setup.refusal().expect("No refusal");
                    assert_eq!(kept.request, SetupRequest::Run, "{case}");
                },
            }
            let ci = ("none", Some("renamed"), Some(RENAMED));
            let (access, reason, repository) = setup.ci().await;
            assert_eq!(
                (access.as_str(), reason.as_deref(), repository.as_deref()),
                ci,
                "{case}"
            );

            let refused = setup.refusal().expect("No refusal").at;
            setup.put_ok(name_alone(RENAMED)).await;
            let mut accesses = setup.accesses();
            let given = accesses.pop().expect("No access");
            let replaced = accesses.pop().expect("No older access");
            assert_eq!(
                repository_of(&given),
                (REPOSITORY, OWNER, RENAMED.to_owned()),
                "{case}"
            );
            assert!(given.proved.is_none(), "{case}");
            assert_eq!(repository_of(&replaced).2, NAME, "{case}");
            let reason = if between == Between::Removed {
                CiAccessEnd::Removed
            } else {
                CiAccessEnd::Replaced
            };
            assert_eq!(replaced.end_reason, Some(reason), "{case}");
            let after = QueryProjectSetup {
                repository_url: Some(on_github(RENAMED)),
                progress: SetupProgress {
                    last_request: Some(refused),
                    ..before.progress
                },
                modified: setup.clock.now(),
                ..before
            };
            assert_eq!(setup.approved(), Some(after), "{case}");
            assert_eq!(setup.ci().await.0, "granted", "{case}");
            setup.exchange_ok(&renamed).await;
        }
    }
}

// Kills a job that gives its own name to an access, a press by a name that no job showed, a name that a
// job of another owner showed, and one from before a job got a token.
#[tokio::test]
async fn a_new_name_opens_nothing_by_itself() {
    let renamed = [("repository", RENAMED)];
    let setup = setup(vec![private()]).await;
    insert_access(&setup);
    setup.approve_open(None);
    for _ in 0..2 {
        setup
            .assert_refused(&renamed, StatusCode::FORBIDDEN, "ci_access_name_mismatch")
            .await;
        assert_eq!(repository_of(&setup.newest()).2, NAME);
        setup.clock.advance(60);
    }
    let (status, json) = setup.put(name_alone(THIRD_NAME)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{json}");
    assert_eq!(error_code(&json), "ci_repository_unreadable");

    // A job got a token in the same second as the refusal, or after it
    setup.exchange(&renamed).await;
    assert!(
        setup
            .refusal()
            .is_some_and(|kept| kept.repository.is_some())
    );
    setup.use_access();
    setup.remove().await;
    assert_eq!(setup.ci().await.1.as_deref(), Some("removed"));
    setup.clock.advance(10);
    let run = run_of(&setup.project, "4a7e9f1c-0d5b-4c5e-9a55-3f0b8f6f0c11");
    let token = &setup.leader.token;
    send(&setup.server, Method::POST, "/v0/run", token, Some(&run)).await;
    let kept = setup.refusal().expect("No refusal");
    assert_eq!((kept.request, kept.repository), (SetupRequest::Run, None));

    let transferred = self::setup(Vec::new()).await;
    insert_access(&transferred);
    transferred.approve_open(None);
    transferred.exchange(&renamed).await;
    transferred.clock.advance(1);
    // Too soon for another refusal, but the name of the old owner is wrong now
    transferred.transfer().await;
    let kept = transferred.refusal().expect("No refusal");
    assert_eq!(kept.repository, None);
    let (_, reason, repository) = transferred.ci().await;
    assert_eq!(reason.as_deref(), Some("owner_changed"));
    assert_eq!(repository.as_deref(), Some(TRANSFERRED));
    transferred.clock.advance(60);
    let of_new_owner = [
        ("repository", "hubot/renamed"),
        ("repository_owner_id", OTHER_OWNER_ID),
    ];
    transferred.exchange(&of_new_owner).await;
    let now = transferred.clock.now();
    let kept = refused_exchange("ci_access_not_found", now, None);
    assert_eq!(transferred.refusal(), Some(kept));
}

// GitHub answers the new name with the name of a new owner. Kills a setup that goes on showing the name
// that every press is then refused by.
#[tokio::test]
async fn a_press_that_moved_forgets_the_name_that_a_job_showed() {
    let setup = setup(vec![public(REPOSITORY, OTHER_OWNER, TRANSFERRED)]).await;
    insert_access(&setup);
    setup.approve_open(None);
    setup.exchange(&[("repository", RENAMED)]).await;
    setup.put_moved(name_alone(RENAMED), TRANSFERRED).await;
    let kept = setup.refusal().expect("No refusal");
    assert_eq!(kept.repository, None);
    assert_eq!(kept.code, "ci_access_name_mismatch");
    assert_eq!(setup.ci().await.0, "granted");
}

// Kills a link that proves an access of another name, a grant after it that does not, and a suspended
// app that the new name hides.
#[tokio::test]
async fn a_link_under_the_new_name_leaves_the_access_to_the_press_after_it() {
    let renamed = [("repository", RENAMED)];
    let setup = setup(vec![minted(REPOSITORY, OWNER, RENAMED)]).await;
    insert_access(&setup);
    setup.approve_open(None);
    setup.exchange(&renamed).await;
    setup.clock.advance(60);
    setup.put_link_ok(REPOSITORY, RENAMED).await;
    assert_eq!(setup.newest().proved, None);
    assert_eq!(setup.ci().await.0, "granted");

    setup.exchange(&renamed).await;
    setup
        .deliver("installation", installation_event("suspend"))
        .await;
    assert_eq!(setup.ci().await.1.as_deref(), Some("suspended"));
    setup
        .deliver("installation", installation_event("unsuspend"))
        .await;
    assert_eq!(setup.ci().await.1.as_deref(), Some("renamed"));

    setup.put_ok(name_alone(RENAMED)).await;
    assert_eq!(setup.newest().proved, Some(setup.clock.now()));
    setup.exchange_ok(&renamed).await;
}

// Kills a new name that shows although the access takes every name of its repository, since the returning
// app has proved it, and one that does not once such an access has ended.
#[tokio::test]
async fn a_new_name_waits_only_while_the_access_does_not_take_it() {
    let renamed = [("repository", RENAMED)];
    let proven = setup(Vec::new()).await;
    insert_access(&proven);
    proven.approve_open(None);
    proven.link(REPOSITORY, NAME);
    proven
        .deliver("installation", installation_event("suspend"))
        .await;
    proven
        .assert_refused(&renamed, StatusCode::FORBIDDEN, "ci_access_name_mismatch")
        .await;
    proven
        .deliver("installation", installation_event("unsuspend"))
        .await;
    assert!(proven.newest().proved.is_some());
    assert!(
        proven
            .refusal()
            .is_some_and(|kept| kept.repository.is_some())
    );
    assert_eq!(proven.ci().await.0, "granted");
    proven.exchange_ok(&renamed).await;

    // A job has used the access, which nothing proves, and a later one is refused for its event
    let live = setup(Vec::new()).await;
    insert_access(&live);
    live.approve_open(None);
    live.exchange_ok(&[]).await;
    live.clock.advance(1);
    live.exchange(&[("repository", RENAMED), ("event_name", "issue_comment")])
        .await;
    let kept = refused_exchange("ci_event_refused", live.clock.now(), Some(RENAMED));
    assert_eq!(live.refusal(), Some(kept));
    assert_eq!(live.newest().proved, None);
    assert_eq!(live.ci().await.0, "granted");
    live.exchange_ok(&renamed).await;

    let used = setup(Vec::new()).await;
    insert_access(&used);
    used.approve_open(None);
    used.exchange_ok(&[]).await;
    used.clock.advance(1);
    used.remove().await;
    used.exchange(&renamed).await;
    let (_, reason, repository) = used.ci().await;
    assert_eq!(reason.as_deref(), Some("renamed"));
    assert_eq!(repository.as_deref(), Some(RENAMED));
}

// Connections shows the new name also once the setup is over. Kills a setup that is over and keeps no
// new name, that writes the same one again, or that keeps any other refusal.
#[tokio::test]
async fn a_setup_that_is_over_keeps_a_new_name_once() {
    for is_checked in [true, false] {
        let setup = setup(Vec::new()).await;
        insert_access(&setup);
        let approval = setup.approve(None);
        let progress = approval.progress.clone();
        let over = QueryProjectSetup {
            progress: if is_checked {
                SetupProgress {
                    refusal: None,
                    closed: None,
                    closed_by: None,
                    ..progress
                }
            } else {
                SetupProgress {
                    refusal: None,
                    checked: None,
                    checked_report_id: None,
                    ..progress
                }
            },
            ..approval
        };
        setup.write(&over);
        setup.exchange(&[("event_name", "issue_comment")]).await;
        assert_eq!(setup.approved().as_ref(), Some(&over), "{is_checked}");

        for name in [RENAMED, THIRD_NAME] {
            setup.clock.advance(60);
            let now = setup.clock.now();
            setup.exchange(&[("repository", name)]).await;
            let kept = refused_exchange("ci_access_name_mismatch", now, Some(name));
            let kept = with_refusal(&over, kept);
            assert_eq!(
                setup.approved().as_ref(),
                Some(&kept),
                "{is_checked} {name}"
            );
            setup.clock.advance(60);
            setup.exchange(&[("repository", name)]).await;
            assert_eq!(setup.approved(), Some(kept), "{is_checked} {name}");
        }
    }
}

/// Far less than the 5 seconds that a write waits for another process with the database.
const BUSY: Duration = Duration::from_secs(3);

/// A credential, or none, of a request that can move the time of a setup's last request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Asker {
    UserKey,
    CliSignIn,
    SetupKey,
    Job,
    /// An API key of another member, who can manage the project too.
    Member,
    OtherKey,
    Session,
    Nobody,
}

/// What an agent asks between 2 runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Asked {
    Setup,
    RegistryCredential,
    /// A registry token with a registry credential, as Docker does.
    RegistryToken,
    Job,
}

/// A project with a job on bare metal, whose setup has a key.
struct Agent {
    setup: Setup,
    member: TestUser,
    setup_key: String,
    other_key: String,
    job: String,
    /// The setup with a last request that is a minute old.
    before: QueryProjectSetup,
}

impl Agent {
    async fn new() -> Self {
        let setup = setup(Vec::new()).await;
        let (server, project) = (&setup.server, &setup.project);
        bare_metal(server, &setup.admin, &setup.leader, project).await;
        let member = server.signup("Member User", "member@example.com").await;
        grant_project_role(server, &member, project.slug.as_ref(), Role::Maintainer);
        let run = remote_run_of(project, "agent");
        let token = &setup.leader.token;
        let report: JsonReport = send_ok(server, Method::POST, "/v0/run", token, Some(&run)).await;
        let setup_key = server.create_project_key(&setup.leader, project, "setup");
        let setup_key = setup_key.await.key;
        let other_key = server.create_project_key(&setup.leader, project, "other");
        let other_key = other_key.await.key;
        insert_access(&setup);
        let approval = setup.approve_open(None);
        let key_id: ProjectKeyId = schema::project_key::table
            .filter(schema::project_key::key_hash.eq(ProjectKeyHash::from(&setup_key)))
            .select(schema::project_key::id)
            .first(&mut server.db_conn())
            .expect("No key");
        let before = QueryProjectSetup {
            progress: SetupProgress {
                project_key_id: Some(key_id),
                last_request: Some(at(NOW - 60)),
                ..approval.progress
            },
            ..approval
        };
        Self {
            job: report.job.expect("No job").to_string(),
            member,
            setup_key: setup_key.as_ref().to_owned(),
            other_key: other_key.as_ref().to_owned(),
            before,
            setup,
        }
    }

    async fn credential(&self, by: Asker) -> Option<String> {
        match by {
            Asker::UserKey => Some(self.setup.leader.token.clone()),
            Asker::CliSignIn => Some(self.setup.cli_sign_in()),
            Asker::SetupKey => Some(self.setup_key.clone()),
            Asker::Job => Some(self.setup.exchange_ok(&[]).await.as_ref().to_owned()),
            Asker::Member => Some(self.member.token.clone()),
            Asker::OtherKey => Some(self.other_key.clone()),
            Asker::Session | Asker::Nobody => None,
        }
    }

    /// Ask by this credential, and read what the setup has then of the one that is written before.
    async fn ask(&self, by: Asker, asked: Asked, before: &QueryProjectSetup) -> QueryProjectSetup {
        let Self { setup, .. } = self;
        let credential = self.credential(by).await;
        let request = |method: Method, path: &str| {
            let request = setup
                .server
                .client
                .request(method, setup.server.api_url(path));
            if let Some(credential) = &credential {
                request.bearer_auth(credential)
            } else if by == Asker::Session {
                request.headers(setup.server.fresh_session(&setup.leader))
            } else {
                request
            }
        };
        let credentials = path_in(&setup.project, "/registry/credentials");
        let request = match asked {
            Asked::Setup => request(Method::GET, &path_in(&setup.project, "/setup")),
            Asked::RegistryCredential => request(Method::POST, &credentials),
            Asked::Job => request(
                Method::GET,
                &path_in(&setup.project, &format!("/jobs/{}", self.job)),
            ),
            Asked::RegistryToken => {
                let (status, made) = answer(request(Method::POST, &credentials)).await;
                assert_eq!(status, StatusCode::CREATED, "{by:?}: {made}");
                let slug: &str = setup.project.slug.as_ref();
                let scope = format!("repository:{slug}:pull,push");
                setup
                    .server
                    .client
                    .get(setup.server.api_url("/v0/auth/oci/token"))
                    .query(&[("service", "localhost"), ("scope", &scope)])
                    .basic_auth(
                        slug,
                        made.get("password").and_then(serde_json::Value::as_str),
                    )
            },
        };
        setup.write(before);
        let (status, json) = answer(request).await;
        assert!(status.is_success(), "{by:?} {asked:?}: {status} {json}");
        setup.approved().expect("No setup")
    }

    fn asked_now(&self) -> QueryProjectSetup {
        let now = self.setup.clock.now();
        QueryProjectSetup {
            progress: SetupProgress {
                last_request: Some(now),
                ..self.before.progress.clone()
            },
            modified: now,
            ..self.before.clone()
        }
    }
}

// Kills a request of the setup's agent that leaves no time, by any of its credentials, and one of
// anybody else, of a browser, or of nobody that does.
#[tokio::test]
async fn only_the_setups_own_requests_move_the_last_one() {
    let agent = Agent::new().await;
    for (asked, own, others) in [
        (
            Asked::Setup,
            &[Asker::UserKey, Asker::CliSignIn][..],
            &[Asker::Session, Asker::Member][..],
        ),
        (
            Asked::RegistryCredential,
            &[
                Asker::UserKey,
                Asker::CliSignIn,
                Asker::SetupKey,
                Asker::Job,
            ],
            &[Asker::Member, Asker::OtherKey],
        ),
        (
            Asked::RegistryToken,
            &[
                Asker::UserKey,
                Asker::CliSignIn,
                Asker::SetupKey,
                Asker::Job,
            ],
            &[Asker::Member, Asker::OtherKey],
        ),
        (
            Asked::Job,
            &[
                Asker::UserKey,
                Asker::CliSignIn,
                Asker::SetupKey,
                Asker::Job,
            ],
            &[
                Asker::Member,
                Asker::OtherKey,
                Asker::Session,
                Asker::Nobody,
            ],
        ),
    ] {
        for by in own {
            let after = agent.ask(*by, asked, &agent.before).await;
            assert_eq!(after, agent.asked_now(), "{by:?} {asked:?}");
        }
        for by in others {
            let after = agent.ask(*by, asked, &agent.before).await;
            assert_eq!(after, agent.before, "{by:?} {asked:?}");
        }
    }

    // A project with no setup gets none
    diesel::delete(schema::project_setup::table)
        .execute(&mut agent.setup.server.db_conn())
        .expect("Failed to delete the setup");
    let path = path_in(&agent.setup.project, &format!("/jobs/{}", agent.job));
    let token = &agent.setup.leader.token;
    let _job: JsonJob = send_ok(&agent.setup.server, Method::GET, &path, token, None).await;
    assert_eq!(agent.setup.approved(), None);
}

// Kills a time that is written more than once a minute, one that never comes when there is none, one of a
// setup that is over, and a job of the repository that holds the project that moves the one of the
// repository that waits.
#[tokio::test]
async fn the_last_request_is_written_once_a_minute_while_the_setup_is_open() {
    let agent = Agent::new().await;
    let with = |progress: SetupProgress| QueryProjectSetup {
        progress,
        ..agent.before.clone()
    };
    let progress = agent.before.progress.clone();
    let none = with(SetupProgress {
        last_request: None,
        ..progress.clone()
    });
    let after = agent.ask(Asker::UserKey, Asked::Job, &none).await;
    assert_eq!(after, agent.asked_now());

    let now = Some(at(NOW));
    let user_id = Some(agent.before.user_id);
    for progress in [
        SetupProgress {
            last_request: Some(at(NOW - 59)),
            ..progress.clone()
        },
        SetupProgress {
            checked: now,
            ..progress.clone()
        },
        SetupProgress {
            closed: now,
            closed_by: user_id,
            ..progress
        },
    ] {
        let before = with(progress);
        let after = agent.ask(Asker::UserKey, Asked::Job, &before).await;
        assert_eq!(after, before);
    }

    let waits = QueryProjectSetup {
        wanted: Some(StoredJson(waiting(on_github(OTHER_NAME), true))),
        ..agent.before.clone()
    };
    for asked in [Asked::RegistryCredential, Asked::RegistryToken, Asked::Job] {
        let after = agent.ask(Asker::Job, asked, &waits).await;
        assert_eq!(after, waits, "{asked:?}");
    }
}

// Kills a request that waits for the writer to note its time.
#[tokio::test]
async fn a_busy_writer_holds_up_no_request() {
    let agent = Agent::new().await;
    let hold = agent.setup.server.hold_the_writer().await;
    for asked in [
        Asked::Setup,
        Asked::RegistryCredential,
        Asked::RegistryToken,
        Asked::Job,
    ] {
        let after = agent.ask(Asker::UserKey, asked, &agent.before).await;
        assert_eq!(after, agent.before, "{asked:?}");
    }
    drop(hold);
}

// Another process has the database's write lock. Kills a request that waits for it to note its time, a
// note that takes it for an error, and a writer that then waits for no lock any more.
#[tokio::test]
async fn a_locked_database_holds_up_no_request() {
    let agent = Agent::new().await;
    let (server, project) = (&agent.setup.server, &agent.setup.project);
    agent.setup.write(&agent.before);
    let lock = server.hold_the_write_lock();
    for (method, path) in [
        (Method::GET, path_in(project, "/setup")),
        (Method::POST, path_in(project, "/registry/credentials")),
        (
            Method::GET,
            path_in(project, &format!("/jobs/{}", agent.job)),
        ),
    ] {
        let started = Instant::now();
        let token = &agent.setup.leader.token;
        send_ok::<serde_json::Value>(server, method, &path, token, None).await;
        assert!(started.elapsed() < BUSY, "{path} {:?}", started.elapsed());
    }
    let database = &server.context().database;
    let locked = database.try_write(|conn| {
        diesel::update(schema::project_setup::table)
            .set(schema::project_setup::closed.eq(None::<DateTime>))
            .execute(conn)
            .map(drop)
    });
    assert_eq!(locked, Ok(()), "a locked database is no error");
    drop(lock);
    assert_eq!(agent.setup.approved().as_ref(), Some(&agent.before));

    let failed = database.try_write(|_| Err(diesel::result::Error::NotFound));
    assert_eq!(failed, Err(diesel::result::Error::NotFound));
    let mut writer = database.connection.lock().await;
    let BusyTimeout { timeout } = diesel::sql_query("PRAGMA busy_timeout")
        .get_result(&mut *writer)
        .expect("Failed to read the timeout");
    assert_eq!(timeout, 5_000);
}

#[derive(diesel::QueryableByName)]
struct BusyTimeout {
    #[diesel(sql_type = diesel::sql_types::Integer)]
    timeout: i32,
}

// A newer version can have written a value that this one does not know. Kills a project whose Connections,
// links, accesses, or jobs fail for that.
#[tokio::test]
async fn a_setup_that_does_not_read_fails_only_its_own_page() {
    let setup = setup(vec![private(), minted(REPOSITORY, OWNER, NAME)]).await;
    setup.approve(None);
    diesel::update(schema::project_setup::table)
        .set(schema::project_setup::refusal.eq(r#"{"request":"unknown"}"#))
        .execute(&mut setup.server.db_conn())
        .expect("Failed to break the setup");
    let get = async |path: &str| {
        let session = setup.server.fresh_session(&setup.leader);
        let request = setup.server.client.get(setup.server.api_url(path));
        answer(request.headers(session)).await
    };
    for path in ["/setup", "/setup/steps"] {
        let (status, json) = get(&path_in(&setup.project, path)).await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{path}: {json}");
    }

    setup.put_ok(with_ids(NAME, REPOSITORY, OWNER)).await;
    let list = format!("/v0/setups?repository={}", on_github(NAME));
    for path in [&path_in(&setup.project, "/ci"), &list] {
        let (status, json) = get(path).await;
        assert_eq!(status, StatusCode::OK, "{path}: {json}");
    }
    setup.exchange_ok(&[]).await;
    setup.put_link_ok(REPOSITORY, NAME).await;
    setup.put_ok(name_alone(NAME)).await;
    setup.unlink(&setup.leader.token).await;
    setup.transfer().await;
    setup.remove().await;
}

// Kills a press that takes the time of the last request with the refusal, and then sends somebody to an
// agent that was at work a minute ago.
#[tokio::test]
async fn a_press_never_takes_the_last_request_back() {
    for links in [true, false] {
        let setup = setup(vec![private(), signing_keys(), private()]).await;
        let open = setup.approve_open(None);
        if !links {
            setup.put_ok(with_ids(NAME, REPOSITORY, OWNER)).await;
            setup.use_access();
        }
        let refused = at(NOW + 540);
        setup.write(&QueryProjectSetup {
            progress: SetupProgress {
                refusal: Some(StoredJson(refused_exchange(
                    "ci_event_refused",
                    refused,
                    None,
                ))),
                ..SetupProgress::start(at(NOW))
            },
            ..open
        });
        setup.clock.advance(600);

        if links {
            setup.put_link_ok(REPOSITORY, NAME).await;
        } else {
            // The access that a job has used stays the project's own
            setup.put_ok(name_alone(NAME)).await;
            assert_eq!(setup.accesses().len(), 1);
        }

        assert_eq!(setup.refusal(), None, "{links}");
        let path = path_in(&setup.project, "/setup/steps");
        let session = setup.server.fresh_session(&setup.leader);
        let request = setup.server.client.get(setup.server.api_url(&path));
        let (status, json) = answer(request.headers(session)).await;
        assert_eq!(status, StatusCode::OK, "{json}");
        let steps = &json["setup"];
        assert_eq!(steps["last_request"], serde_json::json!(refused), "{links}");
        assert_eq!(steps["quiet"], false, "{links}");
    }
}
