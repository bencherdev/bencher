#![cfg(feature = "plus")]
#![expect(
    clippy::indexing_slicing,
    clippy::tests_outside_test_module,
    clippy::unwrap_used,
    reason = "integration test file"
)]
//! Integration tests for what the consent page can offer for a setup: who can see it, the
//! repositories as GitHub shows them, the reader's organizations with their plans, the projects
//! that match, and what is selected at first.

use std::{
    collections::HashMap,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use bencher_api_tests::{
    TestOrg, TestProject, TestServerOptions, TestUser,
    github::{self, GitHubByPath, Issuer, key_set},
    helpers::{
        create_test_report, get_project_id, grant_organization_role, grant_project_role,
        insert_licensed_plan, insert_metered_plan, insert_sso, set_visibility,
    },
    license::stripe_cloud,
    stripe_stub::{
        StripeStub, StubObjects, bare_metal_item, cloud_plan, deal_item, pro_item, self_hosted_deal,
    },
};
use bencher_github_client::GitHubHost;
use bencher_json::{
    DateTime, GitHubActionsIssuer, GitHubRepositoryId, NonEmpty, OAuthAuthorizationUuid, OAuthCode,
    OAuthCodeHash,
    project::{Visibility, ci::CiAccessEnd},
};
use bencher_rbac::{POLAR, init_rbac, organization, project::Role};
use bencher_schema::{
    context::{RateLimiting, Rbac},
    model::{
        project::{
            ProjectId,
            ci_access::{CiGrant, OtherRepository, QueryCiAccess},
            project_setup::{QueryProjectSetup, SetupProgress},
        },
        user::{UserId, oauth_setup::QueryOAuthSetup},
    },
    schema,
};
use diesel::{ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _};
use http::{HeaderMap, StatusCode};
use oso::ClassBuilder;
use serde_json::{Value, json};
use tokio::time::Instant;

use crate::{
    cli::{Harness, NOW, cli_request, cli_request_with, consent_request, location, param, query},
    setup::{assert_error, at, deny},
};

pub(super) const MINUTE: i64 = 60;
const DAY: i64 = 24 * 60 * MINUTE;
pub(super) const CONSOLE_URL: &str = "https://bencher.example.com";
pub(super) const WIDGETS: &str = "https://github.com/acme/widgets";
const GITHUB: &str = "https://token.actions.githubusercontent.com";
/// The organization that each subscription in Stripe names, which no option depends on.
const ORGANIZATION: &str = "00000000-0000-4000-8000-000000000001";
/// Where GitHub has its signing keys, and below `_services/token` a GitHub Enterprise Server.
const KEYS: &str = "/.well-known/jwks";
/// The owner's ID in every answer of GitHub, and in every claim.
pub(super) const OWNER: u64 = 9;

/// A server with a GitHub that shows some repositories to anyone, and a user who is no admin.
pub(super) struct World {
    pub harness: Harness,
    pub ada: TestUser,
    pub github: GitHubByPath,
}

impl World {
    /// `repositories` has what GitHub answers for each name.
    pub(super) async fn new(repositories: &[(&str, (u16, Value))]) -> Self {
        Self::with(repositories, TestServerOptions::default()).await
    }

    /// Bencher Cloud, whose Stripe is `stub`.
    pub(super) async fn cloud(repositories: &[(&str, (u16, Value))], stub: &StripeStub) -> Self {
        let options = TestServerOptions {
            cloud_routes: true,
            cloud: Some(stripe_cloud(stub)),
            ..TestServerOptions::default()
        };
        Self::with(repositories, options).await
    }

    pub(super) async fn with(
        repositories: &[(&str, (u16, Value))],
        options: TestServerOptions,
    ) -> Self {
        let github = by_name("", repositories).await;
        Box::pin(Self::with_github(github, options)).await
    }

    pub(super) async fn with_github(github: GitHubByPath, options: TestServerOptions) -> Self {
        let harness = Box::pin(Harness::with_server_options(TestServerOptions {
            console_url: options
                .console_url
                .or_else(|| Some(CONSOLE_URL.parse().unwrap())),
            github_actions: Some(Arc::new(github::actions(github.base()))),
            ..options
        }))
        .await;
        // The first user is a server admin, who may do anything
        harness.server.signup("Admin", "admin@example.com").await;
        let ada = harness.server.signup("Ada", "ada@example.com").await;
        Self {
            harness,
            ada,
            github,
        }
    }

    /// The CLI's request with `proposal`.
    pub(super) async fn propose(&self, proposal: &Value) -> OAuthAuthorizationUuid {
        let proposal = proposal.to_string();
        let request = cli_request_with(&[("setup", Some(&proposal))]);
        let url = location(&self.harness.authorize(&request).await);
        param(&query(&url), "request").parse().unwrap()
    }

    async fn get(&self, uuid: OAuthAuthorizationUuid, headers: HeaderMap) -> reqwest::Response {
        let url = format!("/v0/oauth/authorizations/{uuid}/setup");
        let request = self.harness.client.get(self.harness.server.api_url(&url));
        request.headers(headers).send().await.unwrap()
    }

    pub(super) async fn view(
        &self,
        uuid: OAuthAuthorizationUuid,
        user: &TestUser,
    ) -> reqwest::Response {
        self.get(uuid, self.harness.server.fresh_session(user))
            .await
    }

    /// What Ada can choose from for `proposal`.
    pub(super) async fn options(&self, proposal: &Value) -> Value {
        self.options_of(&self.ada, proposal).await
    }

    async fn options_of(&self, user: &TestUser, proposal: &Value) -> Value {
        let uuid = self.propose(proposal).await;
        let resp = self.view(uuid, user).await;
        let status = resp.status();
        let options = resp.json::<Value>().await.unwrap();
        assert_eq!(status, StatusCode::OK, "{options}");
        options
    }

    pub(super) async fn org(&self, name: &str) -> TestOrg {
        self.harness.server.create_org(&self.ada, name).await
    }

    pub(super) async fn project(&self, org: &TestOrg, name: &str) -> TestProject {
        self.harness
            .server
            .create_project(&self.ada, org, name)
            .await
    }

    pub(super) fn user_id(&self, user: &TestUser) -> UserId {
        schema::user::table
            .filter(schema::user::uuid.eq(user.uuid))
            .select(schema::user::id)
            .first(&mut self.harness.server.db_conn())
            .unwrap()
    }

    pub(super) fn project_id(&self, project: &TestProject) -> ProjectId {
        schema::project::table
            .filter(schema::project::uuid.eq(project.uuid))
            .select(schema::project::id)
            .first(&mut self.harness.server.db_conn())
            .unwrap()
    }

    /// The project's setup is for `repository`, as an approval left it at [`NOW`].
    pub(super) fn set_up(&self, project: &TestProject, repository: &str) {
        let url: bencher_json::RepositoryUrl = repository.parse().unwrap();
        QueryProjectSetup {
            project_id: self.project_id(project),
            repository: Some(url.key()),
            repository_url: Some(url),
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
        .replace(&mut self.harness.server.db_conn())
        .unwrap();
    }

    /// The jobs of a repository have access to the project since [`NOW`].
    pub(super) fn give_access(&self, project: &TestProject, repository_id: u64, full_name: &str) {
        let grant = CiGrant {
            user_id: self.user_id(&self.ada),
            issuer: GITHUB.parse::<GitHubActionsIssuer>().unwrap(),
            repository_id: repository_id.try_into().unwrap(),
            owner_id: OWNER.try_into().unwrap(),
            full_name: full_name.parse().unwrap(),
        };
        let conn = &mut self.harness.server.db_conn();
        let project_id = self.project_id(project);
        QueryCiAccess::grant(conn, project_id, &grant, OtherRepository::Keep, at(NOW))
            .unwrap()
            .unwrap();
    }

    /// The server's time.
    pub(super) fn now(&self) -> DateTime {
        at(self.harness.now.load(Ordering::SeqCst))
    }

    /// Record the press of `user` with `choice`, and then its checkout, if any, all at once.
    fn press(&self, uuid: OAuthAuthorizationUuid, user: &TestUser, choice: &Value, paid: bool) {
        let conn = &mut self.harness.server.db_conn();
        let choice = serde_json::from_value(choice.clone()).unwrap();
        let now = self.now();
        QueryOAuthSetup::press(conn, uuid, self.user_id(user), now, choice, now)
            .unwrap()
            .unwrap();
        if paid {
            let session: NonEmpty = "cs_test".parse().unwrap();
            QueryOAuthSetup::checkout(conn, uuid, &session, now)
                .unwrap()
                .unwrap();
        }
    }

    fn redeem(&self, uuid: OAuthAuthorizationUuid, project: &TestProject) {
        let conn = &mut self.harness.server.db_conn();
        let code_hash = OAuthCodeHash::from(&OAuthCode::generate());
        let now = self.now();
        QueryOAuthSetup::code(conn, uuid, &code_hash, now)
            .unwrap()
            .unwrap();
        QueryOAuthSetup::redeem(conn, uuid, self.project_id(project), now)
            .unwrap()
            .unwrap();
    }

    /// The project has a report that was made at `created`.
    fn report(&self, project: &TestProject, created: DateTime) {
        let slug: &str = project.slug.as_ref();
        let id = get_project_id(&self.harness.server, slug);
        let report = create_test_report(&self.harness.server, id);
        diesel::update(schema::report::table.filter(schema::report::id.eq(report)))
            .set(schema::report::created.eq(created))
            .execute(&mut self.harness.server.db_conn())
            .unwrap();
    }

    pub(super) fn delete(&self, project: &TestProject) {
        diesel::update(schema::project::table.filter(schema::project::uuid.eq(project.uuid)))
            .set(schema::project::deleted.eq(Some(at(NOW))))
            .execute(&mut self.harness.server.db_conn())
            .unwrap();
    }

    /// Take every role in an organization from the user.
    pub(super) fn leave(&self, user: &TestUser) {
        let user_id = self.user_id(user);
        diesel::delete(
            schema::organization_role::table.filter(schema::organization_role::user_id.eq(user_id)),
        )
        .execute(&mut self.harness.server.db_conn())
        .unwrap();
    }
}

/// A GitHub that answers for each name of `repositories`, with its API at `api`.
pub(super) async fn by_name(api: &str, repositories: &[(&str, (u16, Value))]) -> GitHubByPath {
    let keys = key_set(&[Issuer::new("key").jwk()]);
    let answers = repositories
        .iter()
        .map(|(name, (status, body))| (format!("{api}/repos/{name}"), (*status, body.to_string())))
        .chain([
            (KEYS.to_owned(), keys.clone()),
            (format!("/_services/token{KEYS}"), keys),
        ])
        .collect::<HashMap<_, _>>();
    GitHubByPath::start(answers).await
}

/// A repository as GitHub shows it to anyone.
pub(super) fn shown(id: u64, full_name: &str) -> (u16, Value) {
    let (login, name) = full_name.split_once('/').unwrap();
    let owner = json!({ "login": login, "id": OWNER });
    (
        200,
        json!({ "id": id, "name": name, "owner": owner, "private": false }),
    )
}

/// The same for a fork of `parent`.
pub(super) fn fork(id: u64, full_name: &str, parent: &str) -> (u16, Value) {
    let (status, mut repository) = shown(id, full_name);
    let (_, mut parent) = shown(1, parent);
    parent["private"].take();
    repository["parent"] = parent;
    (status, repository)
}

/// A repository of the proposal, which `origin` leads to.
pub(super) fn origin(repository: &str) -> Value {
    json!({ "repository": repository, "remotes": ["origin"] })
}

/// The same, with what the GitHub CLI said of it.
pub(super) fn claimed(repository: &str, id: u64) -> Value {
    let mut remote = origin(repository);
    remote["github"] = json!({ "id": id, "owner_id": OWNER, "private": true, "push": true });
    remote
}

pub(super) fn proposal(repositories: &[Value]) -> Value {
    json!({ "repositories": repositories, "name": "widgets", "workflow_projects": [] })
}

/// `proposal` with `value` in its `field`.
pub(super) fn with(mut proposal: Value, field: &str, value: Value) -> Value {
    proposal[field] = value;
    proposal
}

/// Each project of the options, as its slug, why it matches, and its repository.
fn projects(options: &Value) -> Vec<(&str, &str, Option<&str>)> {
    options["projects"]
        .as_array()
        .unwrap()
        .iter()
        .map(|project| {
            (
                project["slug"].as_str().unwrap(),
                project["matched"].as_str().unwrap(),
                project["repository"].as_str(),
            )
        })
        .collect()
}

/// Each entry of a list, as the value of its `field`.
fn each<'v>(list: &'v Value, field: &str) -> Vec<&'v Value> {
    list.as_array()
        .unwrap()
        .iter()
        .map(|entry| &entry[field])
        .collect()
}

/// The choice of an existing project.
pub(super) fn existing(repository: &str, project: &TestProject) -> Value {
    json!({ "repository": repository, "project": project.uuid, "pro": false })
}

/// The choice of a repository alone.
fn nothing(repository: &str) -> Value {
    json!({ "repository": repository, "pro": false })
}

/// Stripe with one subscription for each organization.
pub(super) async fn stripe(subscriptions: Vec<Value>) -> StripeStub {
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

pub(super) fn pro(id: &str, status: &str) -> Value {
    cloud_plan(id, status, pro_item(), ORGANIZATION)
}

// Kills options that a key or a sign-in of the CLI reads, that somebody else reads once a person
// has pressed Approve, or that end for that person with the request.
#[tokio::test]
async fn options_are_for_the_person_who_can_answer() {
    let world = World::new(&[]).await;
    let World { harness, ada, .. } = &world;
    let grace = harness.server.signup("Grace", "grace@example.com").await;
    let project = world.project(&world.org("Ada Org").await, "Widgets").await;
    let proposal = proposal(&[origin(WIDGETS)]);
    let choice = existing(WIDGETS, &project);

    let open = world.propose(&proposal).await;
    for user in [ada, &grace] {
        assert_eq!(world.view(open, user).await.status(), StatusCode::OK);
    }
    assert_error(
        world.get(open, HeaderMap::new()).await,
        StatusCode::UNAUTHORIZED,
        "authentication_required",
    )
    .await;
    assert_error(
        world.get(open, bencher_api_tests::bearer(&ada.token)).await,
        StatusCode::FORBIDDEN,
        "session_required",
    )
    .await;

    // Each setup that Ada pressed, and how it ended
    let pressed = world.propose(&proposal).await;
    let denied = world.propose(&proposal).await;
    let redeemed = world.propose(&proposal).await;
    for uuid in [pressed, denied, redeemed] {
        world.press(uuid, ada, &choice, false);
    }
    assert_eq!(deny(harness, denied).await.status(), StatusCode::OK);
    world.redeem(redeemed, &project);
    // And one that nobody pressed
    let untouched = world.propose(&proposal).await;
    assert_eq!(deny(harness, untouched).await.status(), StatusCode::OK);

    let missing = async |uuid, user| {
        assert_error(
            world.view(uuid, user).await,
            StatusCode::NOT_FOUND,
            "oauth_request_not_found",
        )
        .await;
    };
    let closed = json!({
        "repositories": [],
        "organizations": [],
        "projects": [],
        "no_access": [],
        "new_name": "widgets",
        "selected": { "pro": false },
        "plans": false,
    });
    let read = async |uuid| world.view(uuid, ada).await.json::<Value>().await.unwrap();
    assert_eq!(read(pressed).await["selected"], choice);
    for uuid in [denied, redeemed] {
        assert_eq!(read(uuid).await, closed);
    }
    for uuid in [pressed, denied, redeemed] {
        missing(uuid, &grace).await;
    }
    missing(untouched, ada).await;

    // The request of a press lasts for 30 minutes, and so does one that nobody pressed
    harness.advance(30 * MINUTE);
    assert_eq!(read(pressed).await, closed);
    missing(pressed, &grace).await;
    missing(open, ada).await;

    let plain = location(&harness.authorize(&cli_request()).await);
    let plain = param(&query(&plain), "request").parse().unwrap();
    missing(plain, ada).await;
    missing(OAuthAuthorizationUuid::new(), ada).await;
}

// Kills options that the sign-in of the Bencher CLI reads, which can outlive any session.
#[tokio::test]
async fn options_are_not_for_the_cli() {
    let harness = Harness::new(false).await;
    let user = harness.server.signup("Ada", "ada@example.com").await;
    let tokens = harness.tokens(&user, &cli_request()).await;
    let setup = proposal(&[]).to_string();
    let request = cli_request_with(&[("setup", Some(&setup))]);
    let uuid = consent_request(&harness.authorize(&request).await);
    let resp = harness
        .client
        .get(
            harness
                .server
                .api_url(&format!("/v0/oauth/authorizations/{uuid}/setup")),
        )
        .headers(bencher_api_tests::bearer(
            tokens["access_token"].as_str().unwrap(),
        ))
        .send()
        .await
        .unwrap();
    assert_error(resp, StatusCode::FORBIDDEN, "session_required").await;
}

// Kills a project that is selected by a weaker rule than the first that fits, one selected on the
// word of a workflow alone, and a match that is not listed, or not in its order.
#[tokio::test]
async fn a_project_is_selected_by_the_first_rule_that_fits() {
    const GADGETS: &str = "https://github.com/acme/gadgets";
    const OTHER: &str = "https://github.com/acme/other";
    let world = World::new(&[]).await;
    let org = world.org("Ada Org").await;
    let widgets = world.project(&org, "Widgets").await;
    world.set_up(&widgets, WIDGETS);
    let first = world.project(&org, "Gadgets A").await;
    let second = world.project(&org, "Gadgets B").await;
    for project in [&first, &second] {
        world.set_up(project, GADGETS);
    }
    let bare = world.project(&org, "Bare").await;

    let widgets_match = ("widgets", "repository", Some(WIDGETS));
    let gadgets_matches = [
        ("gadgets-a", "repository", Some(GADGETS)),
        ("gadgets-b", "repository", Some(GADGETS)),
    ];
    let flagged = |repository, project: &str| {
        with(proposal(&[origin(repository)]), "project", json!(project))
    };
    let in_workflows = |repository, projects: &[&str]| {
        with(
            proposal(&[origin(repository)]),
            "workflow_projects",
            json!(projects),
        )
    };
    for (case, proposal, listed, selected) in [
        (
            "the flag, whatever the repository is",
            flagged(WIDGETS, "bare"),
            vec![("bare", "flag", None), widgets_match],
            existing(WIDGETS, &bare),
        ),
        (
            "the flag, by its UUID",
            flagged(WIDGETS, &widgets.uuid.to_string()),
            vec![("widgets", "flag", Some(WIDGETS))],
            existing(WIDGETS, &widgets),
        ),
        (
            "the one project of the repository",
            proposal(&[origin("https://github.com/Acme/Widgets")]),
            vec![widgets_match],
            existing("https://github.com/Acme/Widgets", &widgets),
        ),
        (
            "the same, beside a workflow of another project",
            in_workflows(WIDGETS, &["bare"]),
            vec![widgets_match, ("bare", "workflow", None)],
            existing(WIDGETS, &widgets),
        ),
        (
            "2 projects of the repository",
            proposal(&[origin(GADGETS)]),
            gadgets_matches.to_vec(),
            nothing(GADGETS),
        ),
        (
            "the one of them that a workflow names",
            in_workflows(GADGETS, &["gadgets-b", "bare"]),
            [&gadgets_matches[..], &[("bare", "workflow", None)]].concat(),
            existing(GADGETS, &second),
        ),
        (
            "both of them in workflows",
            in_workflows(GADGETS, &["gadgets-b", "gadgets-a"]),
            gadgets_matches.to_vec(),
            nothing(GADGETS),
        ),
        (
            "a workflow of the reader's project, in a stranger's repository",
            in_workflows(OTHER, &["widgets"]),
            vec![("widgets", "workflow", Some(WIDGETS))],
            nothing(OTHER),
        ),
        (
            "the same workflow in the project's own repository",
            in_workflows(WIDGETS, &["widgets"]),
            vec![widgets_match],
            existing(WIDGETS, &widgets),
        ),
        (
            "a workflow of nobody's project",
            in_workflows(OTHER, &["nobodys"]),
            vec![],
            nothing(OTHER),
        ),
    ] {
        let options = world.options(&proposal).await;
        assert_eq!(projects(&options), listed, "{case}");
        assert_eq!(options["selected"], selected, "{case}");
    }

    // The person can choose another repository of the checkout, and then sees its project
    let upstream = json!({ "repository": OTHER, "remotes": ["upstream"] });
    let options = world.options(&proposal(&[upstream, origin(WIDGETS)])).await;
    assert_eq!(projects(&options), [widgets_match]);
    assert!(options["selected"].get("project").is_none(), "{options}");
    assert_eq!(options["selected"]["name"], "widgets");
    assert_eq!(options["selected"]["repository"], OTHER);
}

// Kills a choice of this request that is forgotten, a payment that comes late and starts the setup
// from nothing, and the choice of somebody else, of another repository, or of a setup that is done.
#[tokio::test]
async fn an_earlier_choice_is_selected_first() {
    let world = World::new(&[]).await;
    let ada = &world.ada;
    let grace = world
        .harness
        .server
        .signup("Grace", "grace@example.com")
        .await;
    let org = world.org("Ada Org").await;
    let bare = world.project(&org, "Bare").await;
    let widgets = world.project(&org, "Widgets").await;
    world.set_up(&widgets, WIDGETS);
    let choice = |name: &str| {
        json!({
            "repository": WIDGETS,
            "organization": org.uuid,
            "name": name,
            "visibility": "private",
            "pro": true,
        })
    };
    let flagged = with(proposal(&[origin(WIDGETS)]), "project", json!("bare"));
    let by_flag = existing(WIDGETS, &bare);

    // None of these is a choice to go on with
    let earlier = async |user, choice: &Value, paid| {
        let uuid = world.propose(&flagged).await;
        world.press(uuid, user, choice, paid);
        uuid
    };
    earlier(&grace, &choice("grace"), true).await;
    earlier(ada, &choice("no checkout"), false).await;
    let elsewhere = json!("https://github.com/acme/elsewhere");
    earlier(
        ada,
        &with(choice("elsewhere"), "repository", elsewhere),
        true,
    )
    .await;
    assert_eq!(world.options(&flagged).await["selected"], by_flag);
    let redeemed = earlier(ada, &choice("redeemed"), true).await;
    world.redeem(redeemed, &widgets);
    assert_eq!(world.options(&flagged).await["selected"], by_flag);

    // The newest one that waits for its payment, also once its request was denied
    world.harness.advance(1);
    earlier(ada, &choice("older"), true).await;
    let newest = earlier(ada, &choice("newest"), true).await;
    assert_eq!(deny(&world.harness, newest).await.status(), StatusCode::OK);
    assert_eq!(world.options(&flagged).await["selected"], choice("newest"));
    // This request's own comes before it
    let own = world.propose(&flagged).await;
    world.press(own, ada, &choice("own"), false);
    let resp = world.view(own, ada).await;
    let options = resp.json::<Value>().await.unwrap();
    assert_eq!(options["selected"], choice("own"));

    // One that the reader can no longer choose is no choice
    let gone = world.project(&org, "Gone").await;
    earlier(ada, &existing(WIDGETS, &gone), true).await;
    assert_eq!(
        world.options(&flagged).await["selected"],
        existing(WIDGETS, &gone)
    );
    world.delete(&gone);
    assert_eq!(world.options(&flagged).await["selected"], by_flag);
    let lost = world.org("Lost Org").await;
    let in_lost = with(choice("lost"), "organization", json!(lost.uuid));
    earlier(ada, &in_lost, true).await;
    assert_eq!(world.options(&flagged).await["selected"], in_lost);
    world.leave(ada);
    grant_organization_role(&world.harness.server, ada, &org, organization::Role::Leader);
    assert_eq!(world.options(&flagged).await["selected"], by_flag);

    // Nor is one in an organization that is still listed, for a project that the reader maintains
    earlier(ada, &choice("demoted"), true).await;
    assert_eq!(world.options(&flagged).await["selected"], choice("demoted"));
    world.leave(ada);
    grant_organization_role(&world.harness.server, ada, &org, organization::Role::Member);
    let options = world.options(&flagged).await;
    assert_eq!(each(&options["organizations"], "name"), ["Ada", "Ada Org"]);
    assert_eq!(options["selected"], by_flag);
}

// Kills a choice of this request that is selected although the options do not list it any more.
#[tokio::test]
async fn a_choice_that_is_no_longer_possible_is_not_selected() {
    let world = World::new(&[]).await;
    let ada = &world.ada;
    let org = world.org("Ada Org").await;
    let bare = world.project(&org, "Bare").await;
    let gone = world.project(&org, "Gone").await;
    let lost = world.org("Lost Org").await;
    let in_lost = json!({
        "repository": WIDGETS,
        "organization": lost.uuid,
        "name": "lost",
        "visibility": "public",
        "pro": false,
    });
    let flagged = with(proposal(&[origin(WIDGETS)]), "project", json!("bare"));

    let pressed = async |choice: &Value| {
        let uuid = world.propose(&flagged).await;
        world.press(uuid, ada, choice, false);
        uuid
    };
    let selected = async |uuid| {
        let options = world.view(uuid, ada).await.json::<Value>().await.unwrap();
        options["selected"].clone()
    };
    let for_gone = pressed(&existing(WIDGETS, &gone)).await;
    let for_lost = pressed(&in_lost).await;
    assert_eq!(selected(for_gone).await, existing(WIDGETS, &gone));
    assert_eq!(selected(for_lost).await, in_lost);

    world.delete(&gone);
    world.leave(ada);
    grant_organization_role(&world.harness.server, ada, &org, organization::Role::Leader);
    for uuid in [for_gone, for_lost] {
        assert_eq!(selected(uuid).await, existing(WIDGETS, &bare));
    }
}

// Kills a person who uses up what GitHub lets the server read for everybody, a limit that counts
// an answer that the server holds, one that all people share, and an answer about a repository that
// is not public and that tells another person that somebody asked for it.
#[tokio::test]
async fn a_person_can_make_the_server_read_only_so_many_repositories() {
    /// The reads that 1 person can make in a minute.
    const READS: usize = 16;
    const EACH: usize = 8;
    /// The signing keys, which the server reads once and for nobody.
    const KEYS: usize = 1;
    let options = TestServerOptions {
        rate_limiting: Some(RateLimiting::default()),
        ..TestServerOptions::default()
    };
    let world = World::with(&[("acme/widgets", shown(1, "acme/widgets"))], options).await;
    let grace = world.harness.server.signup("Grace", "grace@example.com");
    let grace = grace.await;
    let unknown = |first: usize| {
        let origins = (first..first + EACH)
            .map(|i| origin(&format!("https://github.com/acme/unknown-{i}")))
            .collect::<Vec<_>>();
        proposal(&origins)
    };
    let widgets = proposal(&[origin(WIDGETS)]);

    for first in (0..READS).step_by(EACH) {
        world.options(&unknown(first)).await;
    }
    assert_eq!(world.github.requests(), KEYS + READS);
    let refused = world.propose(&widgets).await;
    assert_error(
        world.view(refused, &world.ada).await,
        StatusCode::TOO_MANY_REQUESTS,
        "rate_limited",
    )
    .await;
    world.options(&unknown(0)).await;
    assert_eq!(world.github.requests(), KEYS + READS);

    let options = world.options_of(&grace, &widgets).await;
    assert_eq!(
        each(&options["repositories"], "visibility"),
        [&json!("public")]
    );
    assert_eq!(world.github.requests(), KEYS + READS + 1);
    // That a repository is public is no secret
    world.options(&widgets).await;
    assert_eq!(world.github.requests(), KEYS + READS + 1);
    world.options_of(&grace, &unknown(0)).await;
    assert_eq!(world.github.requests(), KEYS + READS + 1 + EACH);
}

// Kills a checkout that a person left, and whose choice comes back although they have finished
// another setup of the repository since, and one that somebody else's setup ends.
#[tokio::test]
async fn a_finished_setup_ends_the_choice_of_an_earlier_checkout() {
    let world = World::new(&[]).await;
    let ada = &world.ada;
    let org = world.org("Ada Org").await;
    let proposal = proposal(&[origin(WIDGETS)]);
    let choice = json!({
        "repository": WIDGETS,
        "organization": org.uuid,
        "name": "widgets",
        "visibility": "private",
        "pro": true,
    });
    world.press(world.propose(&proposal).await, ada, &choice, true);

    world.harness.advance(MINUTE);
    let grace = world.harness.server.signup("Grace", "grace@example.com");
    let grace = grace.await;
    let widgets = world.project(&org, "Widgets").await;
    world.set_up(&widgets, WIDGETS);
    let made = existing(WIDGETS, &widgets);
    for (user, selected) in [(&grace, &choice), (ada, &made)] {
        let finished = world.propose(&proposal).await;
        world.press(finished, user, &made, false);
        world.redeem(finished, &widgets);
        let options = world.options(&proposal).await;
        assert_eq!(&options["selected"], selected);
        // The choice of another request has not been approved on this one
        assert_eq!(options["next"], Value::Null);
    }
    // As long as the payment can still come
    world.harness.advance(3 * DAY);
    assert_eq!(world.options(&proposal).await["selected"], made);

    // A checkout after that is one to go on with
    world.press(world.propose(&proposal).await, ada, &choice, true);
    assert_eq!(world.options(&proposal).await["selected"], choice);

    // Also in place of a choice that is gone, and then nothing says what follows the approved one
    let gone = world.project(&org, "Gone").await;
    let uuid = world.propose(&proposal).await;
    world.press(uuid, ada, &existing(WIDGETS, &gone), false);
    world.delete(&gone);
    let options = world.view(uuid, ada).await.json::<Value>().await.unwrap();
    assert_eq!(options["selected"], choice);
    assert_eq!(options["next"], Value::Null, "{options}");
}

// Kills a new project with another name than the page can take: the one that the command names, or
// one that tells 2 projects of 1 repository apart.
#[tokio::test]
async fn a_new_project_has_a_name_of_its_own() {
    let world = World::new(&[]).await;
    let proposed = proposal(&[origin(WIDGETS)]);
    let in_directory = |directory: &str| with(proposed.clone(), "directory", json!(directory));
    let name = async |proposal: &Value| world.options(proposal).await["new_name"].take();

    assert_eq!(name(&proposed).await, "widgets");
    assert_eq!(name(&in_directory("services/gateway")).await, "widgets");
    let widgets = world.project(&world.org("Ada Org").await, "Widgets").await;
    world.set_up(&widgets, WIDGETS);
    assert_eq!(name(&proposed).await, "widgets");
    assert_eq!(
        name(&in_directory("services/gateway")).await,
        "widgets-gateway"
    );
    // One that no name can be made of
    assert_eq!(name(&in_directory(&"a".repeat(64))).await, "widgets");
    // The project is of another repository than the proposed one
    let mut later = in_directory("services/gateway");
    later["repositories"] = json!([origin("https://github.com/ada/widgets"), origin(WIDGETS)]);
    let options = world.options(&later).await;
    assert_eq!(
        projects(&options),
        [("widgets", "repository", Some(WIDGETS))]
    );
    assert_eq!(options["new_name"], "widgets");

    for (project, expected) in [
        ("nobodys", "nobodys"),
        ("widgets", "widgets-gateway"),
        ("5a0f6f3e-6d0f-4a7e-8d3e-0a2b4c6d8e0f", "widgets-gateway"),
    ] {
        let flagged = with(in_directory("gateway"), "project", json!(project));
        assert_eq!(name(&flagged).await, expected, "{project}");
    }
}

// Kills any trace of a private project of somebody else in the options, whether the checkout or the
// command names it, or neither does, also for a member of its organization.
#[tokio::test]
async fn a_project_of_somebody_else_reads_as_one_that_does_not_exist() {
    let world = World::new(&[]).await;
    let server = &world.harness.server;
    let grace = server.signup("Grace", "grace@example.com").await;
    let org = server.create_org(&grace, "Grace Org").await;
    let secret = server.create_project(&grace, &org, "Secret").await;
    set_visibility(server, &secret, Visibility::Private);
    world.set_up(&secret, WIDGETS);
    // Ada can see this one, and not manage it
    let shared = server.create_project(&grace, &org, "Shared").await;
    grant_project_role(server, &world.ada, "shared", Role::Developer);
    world.set_up(&shared, WIDGETS);

    let proposed = with(
        proposal(&[origin(WIDGETS)]),
        "directory",
        json!("services/gateway"),
    );
    for is_member in [false, true] {
        if is_member {
            grant_organization_role(server, &world.ada, &org, organization::Role::Member);
        }
        let unnamed = world.options(&proposed).await;
        assert!(!unnamed.to_string().contains("secret"), "{unnamed}");
        assert_eq!(projects(&unnamed), [], "{is_member}");
        assert_eq!(unnamed["no_access"], json!([]));
        assert_eq!(unnamed["new_name"], "widgets");
        assert_eq!(unnamed["selected"]["name"], "widgets");
    }

    for (case, flag, workflows) in [
        ("the flag", true, false),
        ("a workflow", false, true),
        ("both", true, true),
    ] {
        let mut answers = Vec::new();
        for slug in ["secret", "shared", "nobody"] {
            let mut proposal = proposed.clone();
            if flag {
                proposal["project"] = json!(slug);
            }
            if workflows {
                proposal["workflow_projects"] = json!([slug]);
            }
            let options = world.options(&proposal).await;
            assert_eq!(options["no_access"], json!([slug]), "{case}");
            assert_eq!(options["selected"], nothing(WIDGETS), "{case}");
            let name = if flag { slug } else { "widgets" };
            assert_eq!(options["new_name"], name, "{case}");
            answers.push(options.to_string().replace(slug, "SLUG"));
        }
        assert_eq!(answers[0], answers[1], "{case}");
        assert_eq!(answers[0], answers[2], "{case}");
    }

    // Who leads the organization manages each of its projects, with no role in it
    world.leave(&world.ada);
    grant_organization_role(server, &world.ada, &org, organization::Role::Leader);
    let named = with(proposed, "project", json!("secret"));
    assert_eq!(
        projects(&world.options(&named).await),
        [
            ("secret", "flag", Some(WIDGETS)),
            ("shared", "repository", Some(WIDGETS))
        ]
    );
}

// Kills a server admin who is offered what only that right opens, which the CLI's own sign-in would
// not have.
#[tokio::test]
async fn a_server_admin_is_offered_only_what_they_have_a_role_in() {
    let world = World::new(&[]).await;
    let ada_org = world.org("Ada Org").await;
    let widgets = world.project(&ada_org, "Widgets").await;
    world.set_up(&widgets, WIDGETS);
    let server = &world.harness.server;
    let named = with(proposal(&[origin(WIDGETS)]), "project", json!("widgets"));
    // Every later user is no admin, so each of these is made one
    let admin = async |name: &str| {
        let email = format!("{}@example.com", name.to_ascii_lowercase());
        let admin = server.signup(name, &email).await;
        diesel::update(schema::user::table.filter(schema::user::uuid.eq(admin.uuid)))
            .set(schema::user::admin.eq(true))
            .execute(&mut server.db_conn())
            .unwrap();
        admin
    };

    for (name, project_role, is_member) in [
        ("Nobody", None, false),
        ("Viewer", Some(Role::Viewer), false),
        ("Developer", Some(Role::Developer), false),
        ("Member", None, true),
        ("Both", Some(Role::Developer), true),
    ] {
        let admin = admin(name).await;
        if let Some(role) = project_role {
            grant_project_role(server, &admin, "widgets", role);
        }
        if is_member {
            grant_organization_role(server, &admin, &ada_org, organization::Role::Member);
        }
        let options = world.options_of(&admin, &named).await;
        assert_eq!(projects(&options), [], "{name}");
        assert_eq!(options["no_access"], json!(["widgets"]), "{name}");
        assert_eq!(each(&options["organizations"], "name"), [name]);
        assert_eq!(options["selected"], nothing(WIDGETS), "{name}");
    }

    let grace = admin("Grace").await;
    grant_project_role(server, &grace, "widgets", Role::Maintainer);
    let options = world.options_of(&grace, &named).await;
    assert_eq!(projects(&options), [("widgets", "flag", Some(WIDGETS))]);
    assert_eq!(options["no_access"], json!([]));
}

// Kills a repository that is lost when it gets a new name, and a new one that is taken for it by its
// old name, by the ID that the server read or else by that of the GitHub CLI.
#[tokio::test]
async fn a_renamed_repository_finds_its_project_by_its_id() {
    const RENAMED: &str = "https://github.com/acme/renamed";
    const HIDDEN: &str = "https://github.com/acme/hidden";
    const TAKEN: &str = "https://github.com/acme/taken";
    let world = World::new(&[
        ("acme/renamed", shown(1, "acme/renamed")),
        // Somebody made a new repository with the old name
        ("acme/taken", shown(7, "acme/taken")),
    ])
    .await;
    let org = world.org("Ada Org").await;
    let project = world.project(&org, "Widgets").await;
    world.give_access(&project, 1, "acme/taken");
    // An approval leaves a setup with the old name beside the access
    for has_setup in [false, true] {
        if has_setup {
            world.set_up(&project, TAKEN);
        }
        for (case, repository, is_found) in [
            ("the server's ID", origin(RENAMED), true),
            (
                "the server's ID beside another claim",
                claimed(RENAMED, 7),
                true,
            ),
            ("the claimed ID", claimed(HIDDEN, 1), true),
            ("another claimed ID", claimed(HIDDEN, 7), false),
            ("no ID, and a new name", origin(HIDDEN), false),
            ("a new repository", origin(TAKEN), false),
            ("the same beside the old ID", claimed(TAKEN, 1), false),
        ] {
            let options = world.options(&proposal(&[repository])).await;
            let expected = is_found.then_some(("widgets", "repository", Some(TAKEN)));
            assert_eq!(
                projects(&options),
                Vec::from_iter(expected),
                "{case} {has_setup}"
            );
        }
    }

    // Without any ID, the name decides
    let world = World::new(&[]).await;
    let project = world.project(&world.org("Ada Org").await, "Widgets").await;
    world.give_access(&project, 1, "acme/taken");
    for (repository, is_found) in [
        (origin(TAKEN), true),
        (claimed(TAKEN, 7), false),
        (claimed("https://git.example.com/acme/taken", 1), false),
    ] {
        let options = world
            .options(&proposal(std::slice::from_ref(&repository)))
            .await;
        assert_eq!(
            projects(&options).len(),
            usize::from(is_found),
            "{repository}"
        );
    }
}

// Kills the approved name of a repository that GitHub has renamed since, which finds no project when
// nobody says the ID, or whose project then has the CI access of another repository.
#[tokio::test]
async fn an_approved_name_finds_its_project_after_a_rename() {
    const RENAMED: &str = "https://github.com/acme/renamed";
    let world = World::new(&[]).await;
    let project = world.project(&world.org("Ada Org").await, "Widgets").await;
    world.give_access(&project, 1, "acme/renamed");
    world.set_up(&project, WIDGETS);
    let renamed: bencher_json::RepositoryUrl = RENAMED.parse().unwrap();
    let id: GitHubRepositoryId = 1.try_into().unwrap();
    diesel::update(schema::project_setup::table)
        .set((
            schema::project_setup::repository_url.eq(renamed),
            schema::project_setup::repository_id.eq(id),
        ))
        .execute(&mut world.harness.server.db_conn())
        .unwrap();
    for (repository, is_found) in [(origin(WIDGETS), true), (claimed(WIDGETS, 7), false)] {
        let options = world
            .options(&proposal(std::slice::from_ref(&repository)))
            .await;
        let expected = is_found.then_some(("widgets", "repository", Some(RENAMED)));
        assert_eq!(projects(&options), Vec::from_iter(expected), "{repository}");
        if is_found {
            let ci = &options["projects"][0]["ci"];
            assert_eq!(ci["access"], "granted", "{ci}");
        }
    }
}

// Kills an access that ended and still speaks for a project that was set up for another repository, and
// a project's access that is judged for another repository than the proposed one.
#[tokio::test]
async fn an_access_that_ended_names_no_project_of_another_repository() {
    const EARLIER: &str = "https://github.com/acme/earlier";
    let world = World::new(&[]).await;
    let project = world.project(&world.org("Ada Org").await, "Widgets").await;
    world.give_access(&project, 1, "acme/earlier");
    let earlier = proposal(&[claimed(EARLIER, 1)]);
    let read = async |proposal: &Value| world.options(proposal).await["projects"].take();

    assert_eq!(read(&earlier).await[0]["ci"]["access"], "granted");
    let flagged = with(proposal(&[origin(WIDGETS)]), "project", json!("widgets"));
    let ci = &read(&flagged).await[0]["ci"];
    assert_eq!(ci["access"], "none", "{ci}");
    assert_eq!(ci["reason"], "other_repository");

    world.set_up(&project, WIDGETS);
    diesel::update(schema::ci_access::table)
        .set((
            schema::ci_access::ended.eq(Some(at(NOW))),
            schema::ci_access::end_reason.eq(Some(CiAccessEnd::Removed)),
        ))
        .execute(&mut world.harness.server.db_conn())
        .unwrap();
    assert_eq!(read(&flagged).await[0]["repository"], WIDGETS);
    assert_eq!(read(&earlier).await, json!([]));

    diesel::delete(schema::project_setup::table)
        .execute(&mut world.harness.server.db_conn())
        .unwrap();
    assert_eq!(read(&flagged).await[0]["repository"], EARLIER);
    assert_eq!(read(&earlier).await[0]["repository"], EARLIER);
}

// Kills CI access that is judged for another repository of the checkout than the first one, which is
// the one that is selected.
#[tokio::test]
async fn ci_of_a_project_is_that_of_the_first_repository() {
    const GADGETS: &str = "https://github.com/acme/gadgets";
    let world = World::new(&[]).await;
    let project = world.project(&world.org("Ada Org").await, "Widgets").await;
    world.give_access(&project, 2, "acme/gadgets");
    let [widgets, gadgets] = [claimed(WIDGETS, 1), claimed(GADGETS, 2)];
    let read = async |repositories: &[Value]| {
        let options = world.options(&proposal(repositories)).await;
        assert_eq!(
            projects(&options),
            [("widgets", "repository", Some(GADGETS))]
        );
        options["projects"][0]["ci"].clone()
    };

    let ci = read(&[widgets.clone(), gadgets.clone()]).await;
    assert_eq!(ci["access"], "none", "{ci}");
    assert_eq!(ci["reason"], "other_repository", "{ci}");
    let ci = read(&[gadgets, widgets]).await;
    assert_eq!(ci["access"], "granted", "{ci}");
}

// Kills a promise of CI access that the approval cannot keep, and one that it does not make.
#[tokio::test]
async fn ci_says_whether_an_approval_can_give_access() {
    let repositories = [
        ("acme/widgets", shown(1, "acme/widgets")),
        ("acme/broken", (500, json!({}))),
    ];
    let cases = [
        (origin(WIDGETS), true, "public", true),
        (
            claimed("https://github.com/acme/secret", 2),
            true,
            "unknown",
            true,
        ),
        (
            origin("https://github.com/acme/secret"),
            true,
            "unknown",
            false,
        ),
        (
            origin("https://github.com/acme/broken"),
            true,
            "unknown",
            false,
        ),
        // GitHub can answer again by the exchange, which then takes these IDs
        (
            claimed("https://github.com/acme/broken", 4),
            true,
            "unknown",
            true,
        ),
        // Nobody but GitHub gives an ID that counts
        (
            claimed("https://git.example.com/acme/widgets", 3),
            false,
            "unknown",
            false,
        ),
        // No repository is this deep on GitHub
        (
            origin("https://github.com/acme/widgets/tree"),
            false,
            "unknown",
            false,
        ),
    ];
    for (console, gives_access) in [(CONSOLE_URL, true), ("http://localhost:3000", false)] {
        let options = TestServerOptions {
            console_url: Some(console.parse().unwrap()),
            ..TestServerOptions::default()
        };
        let world = World::with(&repositories, options).await;
        for (repository, github, visibility, ci) in &cases {
            let options = world
                .options(&proposal(std::slice::from_ref(repository)))
                .await;
            assert_eq!(
                options["repositories"],
                json!([{
                    "repository": repository["repository"],
                    "remotes": ["origin"],
                    "github": github,
                    "visibility": visibility,
                    "ci": *ci && gives_access,
                }]),
                "{console}"
            );
        }
    }
}

// Kills a page that waits for a GitHub which the server cannot reach, and which has none of the
// checkout's repositories.
#[tokio::test]
async fn github_is_asked_for_its_keys_only_for_a_repository_of_its_own() {
    for (repositories, asks) in [
        (&[][..], false),
        (&["https://gitlab.com/acme/widgets"], false),
        (&["https://gitlab.com/acme/widgets", WIDGETS], true),
    ] {
        let options = TestServerOptions::default();
        let github = GitHubByPath::start(HashMap::new()).await;
        let world = Box::pin(World::with_github(github, options)).await;
        let remotes = repositories.iter().map(|url| origin(url));
        let options = world.options(&proposal(&remotes.collect::<Vec<_>>())).await;
        let ci = each(&options["repositories"], "ci");
        assert_eq!(ci, vec![false; repositories.len()]);
        assert_eq!(world.github.requests() > 0, asks, "{repositories:?}");
    }
}

// Kills CI access that a GitHub Enterprise Server gives with no license, and a repository on
// github.com that such a server takes for its own.
#[tokio::test]
async fn github_enterprise_server_needs_a_license_for_ci() {
    let github = by_name("/api/v3", &[("acme/widgets", shown(1, "acme/widgets"))]).await;
    let root = github.base();
    let harness = Box::pin(Harness::with_server_options(TestServerOptions {
        console_url: Some(CONSOLE_URL.parse().unwrap()),
        github_actions: Some(Arc::new(github::actions_on(GitHubHost::new(root.clone())))),
        ..TestServerOptions::default()
    }))
    .await;
    let ada = harness.server.signup("Ada", "ada@example.com").await;
    let org = harness.server.create_org(&ada, "Ada Org").await;
    let world = World {
        harness,
        ada,
        github,
    };
    let own = format!("{root}/acme/widgets").replace("http://", "https://");
    let proposal = proposal(&[
        origin(&own),
        json!({ "repository": WIDGETS, "remotes": [] }),
    ]);
    for licensed in [false, true] {
        if licensed {
            world.harness.server.license_org(&world.ada, &org).await;
        }
        let options = world.options(&proposal).await;
        let repositories = &options["repositories"];
        assert_eq!(each(repositories, "github"), [true, false]);
        assert_eq!(each(repositories, "visibility"), ["public", "unknown"]);
        assert_eq!(each(repositories, "ci"), [licensed, false]);
    }
}

// Kills a fork that is proposed before the repository that it is of.
#[tokio::test]
async fn the_parent_of_a_fork_is_proposed_first() {
    const FORK: &str = "https://github.com/ada/widgets";
    let world = World::new(&[
        ("ada/widgets", fork(2, "ada/widgets", "acme/widgets")),
        ("acme/widgets", shown(1, "acme/widgets")),
    ])
    .await;
    let project = world.project(&world.org("Ada Org").await, "Widgets").await;
    // Its ID is the one of the parent, which only the server read
    world.give_access(&project, 1, "acme/old");
    let options = world.options(&proposal(&[origin(FORK)])).await;
    assert_eq!(
        options["repositories"],
        json!([
            {
                "repository": WIDGETS,
                "remotes": [],
                "github": true,
                "visibility": "public",
                "ci": true,
            },
            {
                "repository": FORK,
                "remotes": ["origin"],
                "github": true,
                "visibility": "public",
                "ci": true,
            },
        ])
    );
    assert_eq!(options["selected"], existing(WIDGETS, &project));

    // A git remote that comes later leads to the parent
    let parent = json!({ "repository": WIDGETS, "remotes": ["source"] });
    let options = world.options(&proposal(&[origin(FORK), parent])).await;
    let repositories = &options["repositories"];
    assert_eq!(each(repositories, "repository"), [WIDGETS, FORK]);
    assert_eq!(
        each(repositories, "remotes"),
        [&json!(["source"]), &json!(["origin"])]
    );
}

// Kills a repository of another owner that a person approves by a name that they do not see, and a
// repository that is listed twice since it has a new name.
#[tokio::test]
async fn a_repository_that_moved_to_another_owner_is_proposed_by_its_new_name() {
    const OLD: &str = "https://github.com/ada/widgets";
    const RENAMED: &str = "https://github.com/acme/old-name";
    let world = World::new(&[
        ("ada/widgets", shown(1, "acme/widgets")),
        ("acme/old-name", shown(2, "acme/new-name")),
    ])
    .await;
    let options = world.options(&proposal(&[claimed(OLD, 1)])).await;
    let repositories = &options["repositories"];
    assert_eq!(each(repositories, "repository"), [WIDGETS, OLD]);
    assert_eq!(
        each(repositories, "remotes"),
        [&json!([]), &json!(["origin"])]
    );
    assert_eq!(each(repositories, "visibility"), ["public", "public"]);
    // The approval of the old name gives none, since the person does not see whose it is
    assert_eq!(each(repositories, "ci"), [true, false]);
    assert_eq!(
        options["selected"],
        json!({
            "repository": WIDGETS,
            "organization": world.ada.uuid,
            "name": "widgets",
            "visibility": "public",
            "pro": false,
        })
    );

    let options = world.options(&proposal(&[origin(RENAMED)])).await;
    assert_eq!(each(&options["repositories"], "repository"), [RENAMED]);
    assert_eq!(each(&options["repositories"], "ci"), [true]);
}

// Kills a private repository that a public project shows to everyone, and a private project that the
// organization cannot have.
#[tokio::test]
async fn a_new_project_is_public_only_for_a_repository_that_the_server_read_as_public() {
    const SECRET: &str = "https://github.com/acme/secret";
    let mut hidden = shown(2, "acme/hidden");
    hidden.1["private"] = json!(true);
    let repositories = [
        ("acme/widgets", shown(1, "acme/widgets")),
        ("acme/hidden", hidden),
        ("acme/broken", (500, json!({}))),
    ];
    let private = [
        ("not found", vec![claimed(SECRET, 3)]),
        (
            "read as private",
            vec![origin("https://github.com/acme/hidden")],
        ),
        ("not read", vec![origin("https://github.com/acme/broken")]),
        (
            "elsewhere",
            vec![origin("https://git.example.com/acme/widgets")],
        ),
        ("no remote", vec![]),
        (
            "before a public one",
            vec![
                json!({ "repository": SECRET, "remotes": ["upstream"] }),
                origin(WIDGETS),
            ],
        ),
    ];
    let stub = stripe(vec![]).await;
    for is_cloud in [true, false] {
        let world = if is_cloud {
            World::cloud(&repositories, &stub).await
        } else {
            World::new(&repositories).await
        };
        // What is selected for a new project in Ada's own organization
        let selected = async |repositories: &[Value]| {
            let mut options = world.options(&proposal(repositories)).await;
            assert_eq!(options["plans"], is_cloud);
            let mut selected = options["selected"].take();
            let organization = selected["organization"].take();
            assert_eq!(organization, json!(world.ada.uuid));
            assert_eq!(selected["name"], "widgets");
            (
                selected["visibility"].take(),
                selected["pro"].as_bool().unwrap(),
            )
        };
        let public = selected(&[origin(WIDGETS)]).await;
        assert_eq!(public, (json!("public"), false), "{is_cloud}");
        for (case, repositories) in &private {
            let expected = if is_cloud {
                (json!("private"), true)
            } else {
                (Value::Null, false)
            };
            assert_eq!(selected(repositories).await, expected, "{is_cloud} {case}");
        }
    }

    // A license has a private project with nothing to buy
    let world = World::new(&repositories).await;
    let org = world.org("Licensed Org").await;
    world.harness.server.license_org(&world.ada, &org).await;
    let options = world.options(&proposal(&[origin(SECRET)])).await;
    assert_eq!(
        options["selected"],
        json!({
            "repository": SECRET,
            "organization": org.uuid,
            "name": "widgets",
            "visibility": "private",
            "pro": false,
        })
    );
}

// Kills a setup that a person with no organization cannot make, and a license or a plan that such a
// person is offered on a server that has none for them.
#[tokio::test]
async fn a_reader_with_no_organization_gets_a_personal_one() {
    const SECRET: &str = "https://github.com/acme/secret";
    let stub = stripe(vec![]).await;
    for is_cloud in [true, false] {
        let world = if is_cloud {
            World::cloud(&[], &stub).await
        } else {
            World::new(&[]).await
        };
        world.leave(&world.ada);
        let options = world.options(&proposal(&[origin(SECRET)])).await;
        let mut organization = json!({
            "name": "Ada",
            "create": true,
            "private": if is_cloud { "upgrade" } else { "unavailable" },
            "trial": is_cloud,
        });
        let mut selected = json!({ "repository": SECRET, "name": "widgets", "pro": is_cloud });
        if is_cloud {
            organization["plan"] = json!("free");
            selected["visibility"] = json!("private");
        }
        assert_eq!(options["organizations"], json!([organization]));
        assert_eq!(options["selected"], selected);
    }

    // A role that makes no project is none to make one in
    let world = World::new(&[]).await;
    let org = world.org("Ada Org").await;
    let widgets = world.project(&org, "Widgets").await;
    world.set_up(&widgets, WIDGETS);
    world.leave(&world.ada);
    grant_organization_role(
        &world.harness.server,
        &world.ada,
        &org,
        organization::Role::Member,
    );
    let options = world.options(&proposal(&[origin(WIDGETS)])).await;
    let organizations = &options["organizations"];
    assert_eq!(each(organizations, "name"), ["Ada", "Ada Org"]);
    assert_eq!(each(organizations, "create"), [true, false]);
}

// Kills a person who is asked to buy a second plan beside the one of their company, and an
// organization for a public repository that is not the one they work in.
#[tokio::test]
async fn an_organization_that_has_a_plan_is_selected_for_a_private_repository() {
    let stub = stripe(vec![cloud_plan(
        "sub_company",
        "active",
        deal_item(),
        ORGANIZATION,
    )])
    .await;
    let world = World::cloud(&[("acme/widgets", shown(1, "acme/widgets"))], &stub).await;
    let server = &world.harness.server;
    let boss = server.signup("Boss", "boss@company.example").await;
    let company = server.create_org(&boss, "Company").await;
    insert_metered_plan(server, &company, "sub_company");
    insert_sso(server, &company, "company.example");
    let eve = server.signup("Eve", "eve@company.example").await;

    let selected = async |repository: &str| {
        let options = world
            .options_of(&eve, &proposal(&[origin(repository)]))
            .await;
        options["selected"]["organization"].clone()
    };
    let private = "https://github.com/acme/secret";
    let options = world.options_of(&eve, &proposal(&[origin(private)])).await;
    assert_eq!(options["selected"]["organization"], json!(company.uuid));
    assert_eq!(options["selected"]["visibility"], "private");
    assert_eq!(options["selected"]["pro"], false);
    // Neither has a report, so the reader's own comes first
    assert_eq!(each(&options["organizations"], "name"), ["Eve", "Company"]);
    assert_eq!(
        each(&options["organizations"], "plan"),
        ["free", "enterprise"]
    );
    assert_eq!(selected(WIDGETS).await, json!(eve.uuid));

    // The newest report decides, and not the most reports or the newest project
    let side = server.create_org(&eve, "A Side Org").await;
    let options = world.options_of(&eve, &proposal(&[])).await;
    let names = each(&options["organizations"], "name");
    assert_eq!(names, ["Eve", "A Side Org", "Company"]);
    let project = |name| server.create_project(&eve, &company, name);
    let (first, _second) = (project("First").await, project("Second").await);
    let older = server.create_project(&eve, &side, "Older").await;
    let newer = server.create_project(&eve, &side, "Newer").await;
    world.report(&first, at(NOW - 2));
    world.report(&older, at(NOW - 3));
    assert_eq!(selected(WIDGETS).await, json!(company.uuid));
    world.report(&newer, at(NOW - 1));
    assert_eq!(selected(WIDGETS).await, json!(side.uuid));
    assert_eq!(selected(private).await, json!(company.uuid));
    // A deleted project has none
    world.delete(&newer);
    assert_eq!(selected(WIDGETS).await, json!(company.uuid));
}

// Kills a plan that a person buys twice, one that they cannot buy again, a private project that an
// organization cannot have, and what a role does not open.
#[tokio::test]
async fn an_organization_says_what_its_plan_allows() {
    let stub = stripe(vec![
        pro("sub_active", "active"),
        pro("sub_trialing", "trialing"),
        pro("sub_canceled", "canceled"),
        pro("sub_past_due", "past_due"),
        self_hosted_deal("sub_deal", "active", ORGANIZATION),
    ])
    .await;
    let world = World::cloud(&[], &stub).await;
    let server = &world.harness.server;
    for (name, subscription, plan, private) in [
        ("Never", None, "free", "upgrade"),
        ("Active", Some("sub_active"), "pro", "available"),
        ("Trialing", Some("sub_trialing"), "pro", "available"),
        ("Canceled", Some("sub_canceled"), "free", "upgrade"),
        ("Gone", Some("sub_gone"), "free", "upgrade"),
        ("Past Due", Some("sub_past_due"), "pro", "inactive"),
    ] {
        let org = world.org(name).await;
        if let Some(subscription) = subscription {
            insert_metered_plan(server, &org, subscription);
        }
        let project = world.project(&org, &format!("{name} Project")).await;
        let slug = json!(project.slug);
        let flagged = with(proposal(&[origin(WIDGETS)]), "project", slug.clone());
        let read = async |user, create: bool| {
            let options = world.options_of(user, &flagged).await;
            let organizations = options["organizations"].as_array().unwrap();
            let found = organizations.iter().find(|found| found["name"] == name);
            assert_eq!(
                found,
                Some(&json!({
                    "uuid": org.uuid,
                    "name": name,
                    "slug": org.slug,
                    "create": create,
                    "plan": plan,
                    "private": if private == "upgrade" && !create {
                        "unavailable"
                    } else {
                        private
                    },
                    // Neither reader has had a subscription
                    "trial": private == "upgrade" && create,
                })),
                "{name}"
            );
        };
        read(&world.ada, true).await;
        // One who only maintains the project buys no plan
        let slug = slug.as_str().unwrap();
        let email = format!("{slug}@example.com");
        let maintainer = server.signup("Maintainer", &email).await;
        grant_project_role(server, &maintainer, slug, Role::Maintainer);
        read(&maintainer, false).await;
    }

    // A Self-Hosted deal is for another server, and there is nothing more to buy
    let org = world.org("Deal").await;
    let license = server.sign_license(&org);
    insert_licensed_plan(server, &org, "sub_deal", &license);
    let options = world.options(&proposal(&[])).await;
    let organizations = options["organizations"].as_array().unwrap();
    let deal = organizations.iter().find(|found| found["name"] == "Deal");
    let deal = deal.unwrap();
    for (field, expected) in [
        ("plan", json!("enterprise")),
        ("private", json!("unavailable")),
        ("trial", json!(false)),
    ] {
        assert_eq!(deal[field], expected, "{field}");
    }
}

// Kills an organization that can have no private project, selected before one that can buy a plan.
#[tokio::test]
async fn an_organization_that_can_buy_a_plan_is_selected_before_one_that_cannot() {
    let stub = stripe(vec![pro("sub_past_due", "past_due")]).await;
    let world = World::cloud(&[], &stub).await;
    let org = world.org("Past Due").await;
    insert_metered_plan(&world.harness.server, &org, "sub_past_due");
    let project = world.project(&org, "Widgets").await;
    world.report(&project, at(NOW));
    let options = world.options(&proposal(&[])).await;
    assert_eq!(each(&options["organizations"], "name"), ["Past Due", "Ada"]);
    let selected = &options["selected"];
    assert_eq!(selected["organization"], json!(world.ada.uuid));
    assert_eq!(selected["visibility"], "private");
    assert_eq!(selected["pro"], true);

    // With no other one, no visibility is possible, and so none is selected
    world.leave(&world.ada);
    grant_organization_role(
        &world.harness.server,
        &world.ada,
        &org,
        organization::Role::Leader,
    );
    let options = world.options(&proposal(&[])).await;
    let expected = json!({ "organization": org.uuid, "name": "widgets", "pro": false });
    assert_eq!(options["selected"], expected);
}

// Kills a trial that a checkout would not start.
#[tokio::test]
async fn a_plan_starts_with_a_trial_only_once() {
    // The customer of every subscription in the stub
    const CUSTOMER: &str = "muriel@nowhere.example";
    let stub = stripe(vec![pro("sub_canceled", "canceled")]).await;
    let world = World::cloud(&[], &stub).await;
    let muriel = world.harness.server.signup("Muriel", CUSTOMER).await;
    for (user, trial) in [(&world.ada, true), (&muriel, false)] {
        let options = world.options_of(user, &proposal(&[])).await;
        assert_eq!(each(&options["organizations"], "private"), ["upgrade"]);
        assert_eq!(each(&options["organizations"], "trial"), [trial]);
    }
}

// Kills options that show a plan as gone, or a trial as used, when Stripe does not say.
#[tokio::test]
async fn options_need_an_answer_from_stripe() {
    // A subscription that is no plan
    let broken = cloud_plan("sub_broken", "active", bare_metal_item(), ORGANIZATION);
    let stub = stripe(vec![broken]).await;
    let world = World::cloud(&[], &stub).await;
    let uuid = world.propose(&proposal(&[])).await;
    let unavailable = async || {
        assert_error(
            world.view(uuid, &world.ada).await,
            StatusCode::SERVICE_UNAVAILABLE,
            "billing_unavailable",
        )
        .await;
    };
    let ok = world.view(uuid, &world.ada).await;
    assert_eq!(ok.status(), StatusCode::OK);

    let org = world.org("Ada Org").await;
    insert_metered_plan(&world.harness.server, &org, "sub_broken");
    unavailable().await;
    diesel::delete(schema::plan::table)
        .execute(&mut world.harness.server.db_conn())
        .unwrap();
    let ok = world.view(uuid, &world.ada).await;
    assert_eq!(ok.status(), StatusCode::OK);

    // With no plan to read, there is still a trial to ask for
    stub.hang_up();
    unavailable().await;
}

// Kills options that never answer when Stripe takes a request and does not, for a plan or for the
// trial. Time is paused, so the wait passes in virtual time.
#[tokio::test]
async fn options_give_up_on_a_stripe_that_stalls() {
    const STALL: Duration = Duration::from_mins(10);
    let stub = stripe(vec![pro("sub_active", "active")]).await;
    let world = World::cloud(&[], &stub).await;
    let uuid = world.propose(&proposal(&[])).await;
    stub.delay(STALL);
    for has_plan in [false, true] {
        if has_plan {
            world.leave(&world.ada);
            let grace = world.harness.server.signup("Grace", "grace@example.com");
            let org = world.harness.server.create_org(&grace.await, "Paid").await;
            let ada = &world.ada;
            grant_organization_role(&world.harness.server, ada, &org, organization::Role::Leader);
            insert_metered_plan(&world.harness.server, &org, "sub_active");
        }
        let session = world.harness.server.fresh_session(&world.ada);
        tokio::time::pause();
        let started = Instant::now();
        let resp = world.get(uuid, session).await;
        let waited = started.elapsed();
        tokio::time::resume();
        assert_error(resp, StatusCode::SERVICE_UNAVAILABLE, "billing_unavailable").await;
        assert!(waited < Duration::from_mins(1), "{has_plan} {waited:?}");
    }
}

/// The policy, and how often it was asked.
fn counted_policy() -> (Rbac, Arc<AtomicUsize>) {
    struct Asked;

    let asked = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&asked);
    let mut oso = init_rbac().unwrap();
    oso.clear_rules().unwrap();
    let class = ClassBuilder::with_constructor(|| Asked)
        .name("Asked")
        .add_class_method("count", move || {
            count.fetch_add(1, Ordering::SeqCst);
            false
        })
        .build();
    oso.register_class(class).unwrap();
    // Every question comes to this rule first, which allows nothing
    let policy = format!("allow(_actor, _action, _resource) if Asked.count();\n{POLAR}");
    oso.load_str(&policy).unwrap();
    (oso.into(), asked)
}

// Kills a role check for each organization, project, or repository, which a person with many roles
// waits for, and everybody else with them.
#[tokio::test]
async fn many_roles_and_repositories_take_no_more_role_checks() {
    let (rbac, asked) = counted_policy();
    let options = TestServerOptions {
        rbac: Some(Box::new(rbac)),
        ..TestServerOptions::default()
    };
    let world = World::with(&[], options).await;
    let make = async |name: &str| {
        let project = world.project(&world.org(name).await, name).await;
        world.set_up(&project, &format!("https://github.com/acme/{name}"));
    };
    let ask = async |proposal: Value, matches: usize| {
        let uuid = world.propose(&proposal).await;
        asked.store(0, Ordering::SeqCst);
        let resp = world.view(uuid, &world.ada).await;
        let asked = asked.load(Ordering::SeqCst);
        let options = resp.json::<Value>().await.unwrap();
        assert_eq!(projects(&options).len(), matches, "{options}");
        asked
    };
    let names = |count: usize| (0..count).map(|i| format!("many-{i}")).collect::<Vec<_>>();
    let origins = |names: &[String]| {
        names
            .iter()
            .map(|name| origin(&format!("https://github.com/acme/{name}")))
            .collect::<Vec<_>>()
    };

    make("many-0").await;
    let few = ask(proposal(&origins(&names(1))), 1).await;
    assert!(few > 0, "the policy was not asked");
    for name in names(20).iter().skip(1) {
        make(name).await;
    }
    let proposed = with(proposal(&origins(&names(8))), "project", json!("many-19"));
    let proposed = with(proposed, "workflow_projects", json!(names(20)[10..18]));
    assert_eq!(ask(proposed, 17).await, few);
}

// Kills an organization where the reader can make no project, listed before one where they can, or
// selected for a new one since it can have a private project.
#[tokio::test]
async fn an_organization_that_takes_no_new_project_comes_last() {
    let world = World::new(&[]).await;
    let server = &world.harness.server;
    world.org("Zeta").await;
    let grace = server.signup("Grace", "grace@example.com").await;
    let beta = server.create_org(&grace, "Beta").await;
    server.license_org(&grace, &beta).await;
    let widgets = server.create_project(&grace, &beta, "Widgets").await;
    grant_project_role(server, &world.ada, "widgets", Role::Maintainer);
    world.set_up(&widgets, WIDGETS);
    let upstream = json!({
        "repository": "https://github.com/acme/upstream",
        "remotes": ["upstream"],
    });
    let options = world.options(&proposal(&[upstream, origin(WIDGETS)])).await;
    let organizations = &options["organizations"];
    assert_eq!(each(organizations, "name"), ["Ada", "Zeta", "Beta"]);
    assert_eq!(each(organizations, "create"), [true, true, false]);
    assert_eq!(
        each(organizations, "private"),
        ["unavailable", "unavailable", "available"]
    );
    assert_eq!(options["selected"]["organization"], json!(world.ada.uuid));
    assert!(options["selected"].get("visibility").is_none(), "{options}");
}
