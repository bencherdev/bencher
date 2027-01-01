#![cfg(feature = "plus")]
#![expect(
    clippy::indexing_slicing,
    clippy::missing_assert_message,
    clippy::tests_outside_test_module,
    clippy::unwrap_used,
    reason = "integration test file"
)]
//! Integration tests for the approval of a setup and what it makes: the press that records the
//! choices, a new code, and the exchange that makes the project, its setup, and its CI access.

use std::{collections::HashMap, net::Ipv4Addr, sync::Arc};

use bencher_api_tests::{
    LogCapture, TestOrg, TestProject, TestServerOptions, TestUser, bearer,
    github::{GitHubByPath, Issuer, app, key_set},
    helpers::{
        grant_organization_role, grant_project_role, insert_licensed_plan, insert_metered_plan,
        seed_setup_progress, set_visibility,
    },
    session_cookie,
    stripe_stub::self_hosted_deal,
};
use bencher_github_client::GitHubActionsClaims;
use bencher_json::{
    CiToken, OAuthAuthorizationUuid, OrganizationUuid, ProjectUuid, RepositoryUrl, SessionToken,
    project::{
        Visibility,
        ci::CiAccessEnd,
        github::{LinkedRepositoryReason, LinkedRepositoryStatus},
    },
    system::config::JsonRateLimiting,
};
use bencher_rbac::{organization, project::Role};
use bencher_schema::{
    context::RateLimiting,
    model::{
        organization::OrganizationId,
        project::{
            ProjectId, QueryProject,
            ci_access::QueryCiAccess,
            linked_repository::QueryLinkedRepository,
            project_setup::{QueryProjectSetup, SetupProgress, SetupWanted},
        },
        stored_json::StoredJson,
        user::UserId,
    },
    schema,
};
use diesel::{
    ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _, connection::SimpleConnection as _,
};
use http::{StatusCode, header::COOKIE};
use opentelemetry_sdk::metrics::{
    InMemoryMetricExporter, PeriodicReader, SdkMeterProvider,
    data::{AggregatedMetrics, MetricData, ScopeMetrics, Sum, SumDataPoint},
};
use serde_json::{Value, json};
use tokio::task::JoinSet;
use url::Url;

use crate::{
    cli::{
        CHALLENGE, CLI, LOOPBACK, NOW, OTHER_VERIFIER, OUTSIDE_CLIENT, OUTSIDE_REDIRECT, STALE,
        STATE, VERIFIER, cli_request, cli_request_with, consent_request, location, param, params,
        query,
    },
    setup::{assert_error, at, deny},
    setup_options::{
        CONSOLE_URL, MINUTE, OWNER, WIDGETS, World, claimed, existing, fork, origin, pro, proposal,
        shown, stripe, with,
    },
};

const DAY: i64 = 24 * 60 * MINUTE;
const OTHER: &str = "https://github.com/acme/other";
const SECRET: &str = "https://github.com/acme/secret";
/// A repository that GitHub fails to answer for.
const BROKEN: &str = "https://github.com/acme/broken";
const ELSEWHERE: &str = "https://git.example.com/acme/widgets";
const INSTALLATION: u64 = 2048;
/// The names of what the two approvals of one setup race for.
const WIDGETS_NAME: &str = "widgets";

/// A server whose GitHub shows some repositories to anyone, and its signing keys.
async fn world(repositories: &[(&str, (u16, Value))]) -> World {
    World::with_github(github(repositories).await, TestServerOptions::default()).await
}

async fn github(repositories: &[(&str, (u16, Value))]) -> GitHubByPath {
    let (status, keys) = key_set(&[Issuer::new("key").jwk()]);
    let answers = repositories
        .iter()
        .map(|(name, (status, body))| (format!("/repos/{name}"), (*status, body.to_string())))
        .chain([("/.well-known/jwks".to_owned(), (status, keys))])
        .collect::<HashMap<_, _>>();
    GitHubByPath::start(answers).await
}

/// GitHub as the GitHub App sees it, which can read 1 private repository of `acme`, whose ID is 3 and
/// which has this `name` now.
async fn github_of_app(name: &str) -> GitHubByPath {
    GitHubByPath::start(app_answers(name)).await
}

fn app_answers(name: &str) -> HashMap<String, (u16, String)> {
    let (status, keys) = key_set(&[Issuer::new("key").jwk()]);
    let token = json!({
        "token": "read_token",
        "expires_at": "2099-01-01T00:00:00Z",
        "repositories": [{ "id": 3, "name": name, "owner": { "login": "acme", "id": OWNER } }],
    });
    HashMap::from([
        ("/.well-known/jwks".to_owned(), (status, keys)),
        (
            format!("/app/installations/{INSTALLATION}/access_tokens"),
            (201, token.to_string()),
        ),
    ])
}

/// The choice of a new project.
pub(super) fn new(repository: &str, org: &TestOrg, name: &str, visibility: &str) -> Value {
    json!({
        "repository": repository,
        "organization": org.uuid,
        "name": name,
        "visibility": visibility,
    })
}

/// `choice` without its `field`.
fn without(mut choice: Value, field: &str) -> Value {
    choice.as_object_mut().unwrap().remove(field).unwrap();
    choice
}

pub(super) async fn press(
    world: &World,
    uuid: OAuthAuthorizationUuid,
    user: &TestUser,
    choice: &Value,
) -> reqwest::Response {
    decide(
        world,
        uuid,
        user,
        &json!({ "approve": true, "setup": choice }),
    )
    .await
}

async fn decide(
    world: &World,
    uuid: OAuthAuthorizationUuid,
    user: &TestUser,
    body: &Value,
) -> reqwest::Response {
    let cookie = world.harness.fresh_cookie(user);
    let headers = [
        (COOKIE.as_str(), &*cookie),
        ("Sec-Fetch-Site", "same-origin"),
    ];
    world.harness.decide(uuid, body, &headers).await
}

/// Ask for a new code, as the user in a session.
pub(super) async fn ask(
    world: &World,
    uuid: OAuthAuthorizationUuid,
    user: &TestUser,
) -> reqwest::Response {
    code_request(world, uuid)
        .headers(world.harness.server.fresh_session(user))
        .send()
        .await
        .unwrap()
}

pub(super) fn code_request(world: &World, uuid: OAuthAuthorizationUuid) -> reqwest::RequestBuilder {
    let path = format!("/v0/oauth/authorizations/{uuid}/code");
    world
        .harness
        .client
        .post(world.harness.server.api_url(&path))
}

pub(super) async fn json(resp: reqwest::Response) -> Value {
    let status = resp.status();
    let body = resp.json::<Value>().await.unwrap();
    assert_eq!(status, StatusCode::OK, "{body}");
    body
}

/// The code of an answer, which goes to the CLI.
pub(super) fn code_of(answer: &Value) -> String {
    let url: Url = answer["url"].as_str().unwrap().parse().unwrap();
    assert!(url.as_str().starts_with(LOOPBACK), "{url}");
    let answer = query(&url);
    assert_eq!(param(&answer, "state"), STATE);
    param(&answer, "code").to_owned()
}

/// The code that a press of Ada makes.
pub(super) async fn approve(world: &World, uuid: OAuthAuthorizationUuid, choice: &Value) -> String {
    code_of(&json(press(world, uuid, &world.ada, choice).await).await)
}

pub(super) async fn new_code(world: &World, uuid: OAuthAuthorizationUuid) -> String {
    code_of(&json(ask(world, uuid, &world.ada).await).await)
}

async fn exchange_with(world: &World, code: &str, verifier: &str) -> reqwest::Response {
    let params = params(&[
        ("grant_type", "authorization_code"),
        ("code", code),
        ("client_id", CLI),
        ("redirect_uri", LOOPBACK),
        ("code_verifier", verifier),
    ]);
    world.harness.token(&params).await
}

/// The project that the code is exchanged for.
pub(super) async fn redeem(world: &World, code: &str) -> QueryProject {
    let tokens = json(exchange_with(world, code, VERIFIER).await).await;
    stored_project(world, tokens["project"].as_str().unwrap())
}

/// Check that the exchange of the code is refused for `reason`.
pub(super) async fn assert_refused(world: &World, code: &str, reason: &str) -> Value {
    let resp = exchange_with(world, code, VERIFIER).await;
    let status = resp.status();
    let body = resp.json::<Value>().await.unwrap();
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["error"], "setup_refused", "{body}");
    assert_eq!(body["setup_reason"], reason, "{body}");
    body
}

/// The answer to an exchange of the code while `change` happens between its check and its write.
async fn exchange_behind<F>(world: &World, code: &str, change: F) -> Value
where
    F: FnOnce(),
{
    let resp = send_behind(world, exchange_request(world, code), change).await;
    resp.json().await.unwrap()
}

/// The answer to a request while `change` happens between its check and its write.
pub(super) async fn send_behind<F>(
    world: &World,
    request: reqwest::RequestBuilder,
    change: F,
) -> reqwest::Response
where
    F: FnOnce(),
{
    let mut writer = world.harness.server.hold_the_writer().await;
    let mut sent = JoinSet::new();
    sent.spawn(async move { request.send().await.unwrap() });
    writer.until_queued(1).await;
    change();
    drop(writer);
    sent.join_next().await.unwrap().unwrap()
}

fn exchange_request(world: &World, code: &str) -> reqwest::RequestBuilder {
    world
        .harness
        .client
        .post(world.harness.server.api_url("/oauth/token"))
        .form(&params(&[
            ("grant_type", "authorization_code"),
            ("code", code),
            ("client_id", CLI),
            ("redirect_uri", LOOPBACK),
            ("code_verifier", VERIFIER),
        ]))
}

/// Check that a code is refused as one that works no more.
pub(super) async fn assert_dead(world: &World, code: &str) {
    assert_invalid_grant(exchange_with(world, code, VERIFIER).await).await;
}

/// Check that an exchange is refused with no word of the setup.
async fn assert_invalid_grant(resp: reqwest::Response) {
    let status = resp.status();
    let body = resp.json::<Value>().await.unwrap();
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["error"], "invalid_grant", "{body}");
    assert!(body.get("setup_reason").is_none(), "{body}");
}

/// Check that whoever has the used `code` alone ends the sign-in of `tokens`.
async fn assert_ends_its_sign_in(world: &World, code: &str, tokens: &Value, case: &str) {
    let access_token = tokens["access_token"].as_str().unwrap();
    let sign_in = async || world.harness.rest_user(&world.ada, access_token).await;
    assert_eq!(sign_in().await, StatusCode::OK, "{case}");
    assert_invalid_grant(exchange_with(world, code, OTHER_VERIFIER).await).await;
    assert_eq!(sign_in().await, StatusCode::UNAUTHORIZED, "{case}");
}

/// The project of a whole setup, from the CLI's request to the exchange. Each has the steps that the
/// page with the code said before it was used.
async fn set_up(world: &World, proposal: &Value, choice: &Value) -> QueryProject {
    set_up_with_steps(world, proposal, choice).await.0
}

/// The same, with what the page says of the steps that come after the approval.
async fn set_up_with_steps(
    world: &World,
    proposal: &Value,
    choice: &Value,
) -> (QueryProject, Value) {
    let (project, next, after) = next_and_after(world, proposal, choice).await;
    assert_eq!(next, after, "{choice} of {proposal}");
    (project, next)
}

/// The same for an approval that gives no CI access where the server expected it to: GitHub still does
/// not answer at the exchange, or the repository has another name than the approved one. CI then needs a
/// key, which is the 1 step that the page did not say.
async fn set_up_with_unsaid_key(world: &World, proposal: &Value, choice: &Value) -> QueryProject {
    let (project, mut next, after) = next_and_after(world, proposal, choice).await;
    let steps = next["steps"].as_array_mut().unwrap();
    steps.insert(0, json!("key"));
    assert_eq!(next, after, "{choice} of {proposal}");
    project
}

/// A whole setup, what the page with the code says of the steps that come after the approval, and those
/// that the setup then has.
async fn next_and_after(
    world: &World,
    proposal: &Value,
    choice: &Value,
) -> (QueryProject, Value, Value) {
    let uuid = world.propose(proposal).await;
    let code = approve(world, uuid, choice).await;
    let next = json(world.view(uuid, &world.ada).await).await["next"].clone();
    let project = redeem(world, &code).await;

    let path = format!("/v0/projects/{}/setup/steps", project.uuid);
    let server = &world.harness.server;
    let request = world.harness.client.get(server.api_url(&path));
    let session = server.fresh_session(&world.ada);
    let setup = json(request.headers(session).send().await.unwrap()).await["setup"].clone();
    let steps = setup["steps"].as_array().unwrap().iter();
    let steps = steps.map(|step| &step["step"]).collect::<Vec<_>>();
    assert_eq!(steps[0], "approved", "{setup}");
    let after = json!({ "provider": setup["provider"], "steps": steps[1..] });
    (project, next, after)
}

pub(super) fn stored_project(world: &World, uuid: &str) -> QueryProject {
    schema::project::table
        .filter(schema::project::uuid.eq(uuid))
        .first(&mut world.harness.server.db_conn())
        .unwrap()
}

fn setup_of(world: &World, project: ProjectId) -> QueryProjectSetup {
    QueryProjectSetup::get(&mut world.harness.server.db_conn(), project)
        .unwrap()
        .unwrap()
}

/// The access of the project, as the ID and the name of its repository, if it is live.
fn access_of(world: &World, project: ProjectId) -> Option<(u64, String)> {
    let conn = &mut world.harness.server.db_conn();
    QueryCiAccess::newest(conn, project)
        .unwrap()
        .filter(|access| access.is_live(world.now()))
        .map(|access| (access.repository_id.into(), access.full_name.to_string()))
}

pub(super) async fn state(world: &World, uuid: OAuthAuthorizationUuid) -> Value {
    let request = json(world.harness.view(uuid).await).await;
    request["setup"]["state"].clone()
}

/// How many organizations, projects, setups, accesses, sign-ins, and tokens there are.
pub(super) fn counts(world: &World) -> [i64; 6] {
    let conn = &mut world.harness.server.db_conn();
    [
        schema::organization::table.count().get_result(conn),
        schema::project::table.count().get_result(conn),
        schema::project_setup::table.count().get_result(conn),
        schema::ci_access::table.count().get_result(conn),
        schema::oauth_grant::table.count().get_result(conn),
        schema::oauth_token::table.count().get_result(conn),
    ]
    .map(Result::unwrap)
}

fn url(url: &str) -> RepositoryUrl {
    url.parse().unwrap()
}

async fn listen(world: &World, uuid: OAuthAuthorizationUuid, seconds: i64) -> Value {
    let path = format!("/v0/oauth/authorizations/{uuid}/listener");
    let resp = world
        .harness
        .client
        .put(world.harness.server.api_url(&path))
        .json(&json!({ "seconds": seconds }))
        .send()
        .await
        .unwrap();
    json(resp).await
}

fn link(world: &World, project: &TestProject, repository: u64, full_name: &str) {
    let server = &world.harness.server;
    server.link_repository(project, &world.ada, INSTALLATION, repository, full_name);
}

/// Everything that `bencher init` says of a private repository, whose IDs the GitHub CLI knows.
fn full(repository: &str, id: u64) -> Value {
    let mut proposal = proposal(&[claimed(repository, id)]);
    proposal["default_branch"] = json!("main");
    proposal["directory"] = json!("services/gateway");
    proposal["agent"] = json!("claude-code");
    proposal
}

// Kills a press that makes anything, and an exchange that leaves out a part of the setup.
#[tokio::test]
async fn a_press_makes_nothing_and_the_exchange_makes_all() {
    let world = world(&[("acme/widgets", shown(1, "acme/widgets"))]).await;
    let ada = &world.ada;
    let org = world.org("Ada Org").await;
    let before = counts(&world);

    let uuid = world.propose(&full(WIDGETS, 1)).await;
    let code = approve(&world, uuid, &new(WIDGETS, &org, WIDGETS_NAME, "public")).await;
    assert_eq!(counts(&world), before);
    assert_eq!(state(&world, uuid).await, "approved");
    let request = json(world.harness.view(uuid).await).await;
    assert_eq!(
        request["setup"]["code_expiration"],
        json!(at(NOW + 5 * MINUTE))
    );
    assert_eq!(request["expiration"], json!(at(NOW + 30 * MINUTE)));

    // Whoever has the code and not the verifier gets nothing, and spends nothing
    let resp = exchange_with(&world, &code, OTHER_VERIFIER).await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    assert_eq!(counts(&world), before);

    let tokens = json(exchange_with(&world, &code, VERIFIER).await).await;
    assert_eq!(tokens["user"], json!(ada.uuid));
    let access_token = tokens["access_token"].as_str().unwrap();
    assert_eq!(
        world.harness.rest_user(ada, access_token).await,
        StatusCode::OK
    );
    let project = stored_project(&world, tokens["project"].as_str().unwrap());
    assert_eq!(project.name.as_ref(), WIDGETS_NAME);
    assert_eq!(project.visibility, Visibility::Public);
    assert_eq!(project.url.unwrap().as_ref(), WIDGETS);
    let conn = &mut world.harness.server.db_conn();
    let roles = schema::project_role::table
        .filter(schema::project_role::project_id.eq(project.id))
        .select((schema::project_role::user_id, schema::project_role::role))
        .load::<(UserId, String)>(conn)
        .unwrap();
    assert_eq!(roles, [(world.user_id(ada), "maintainer".to_owned())]);
    let grant_id = schema::oauth_grant::table
        .select(schema::oauth_grant::id)
        .first(conn)
        .unwrap();
    assert_eq!(
        setup_of(&world, project.id),
        QueryProjectSetup {
            project_id: project.id,
            repository: Some(url(WIDGETS).key()),
            repository_url: Some(url(WIDGETS)),
            repository_id: Some(1.try_into().unwrap()),
            default_branch: Some("main".parse().unwrap()),
            directory: Some("services/gateway".parse().unwrap()),
            push: Some(true),
            agent: Some("claude-code".parse().unwrap()),
            user_id: world.user_id(ada),
            grant_id: Some(grant_id),
            wanted: None,
            install_requested: None,
            installed: None,
            approved: at(NOW),
            progress: SetupProgress::start(at(NOW)),
            modified: at(NOW),
        }
    );
    assert_eq!(
        access_of(&world, project.id),
        Some((1, "acme/widgets".to_owned()))
    );
    let request = json(world.harness.view(uuid).await).await;
    assert_eq!(request["setup"]["state"], "redeemed");
    assert_eq!(request["setup"]["project"], json!(project.uuid));

    // The code revokes the sign-in that it made when it comes a second time
    assert_dead(&world, &code).await;
    assert_eq!(
        world.harness.rest_user(ada, access_token).await,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(counts(&world)[1], before[1] + 1);
}

// Kills a press that anything but a fresh browser session makes, one that somebody else takes over,
// and one of a choice that the page never offers.
#[tokio::test]
async fn a_press_needs_a_fresh_session_and_a_choice_that_was_offered() {
    let world = world(&[]).await;
    let ada = &world.ada;
    let server = &world.harness.server;
    let grace = server.signup("Grace", "grace@example.com").await;
    let org = world.org("Ada Org").await;
    let project = world.project(&org, "Widgets").await;
    let choice = new(WIDGETS, &org, WIDGETS_NAME, "public");
    let uuid = world.propose(&proposal(&[origin(WIDGETS)])).await;
    let body = json!({ "approve": true, "setup": choice });
    let same_origin = ("Sec-Fetch-Site", "same-origin");
    let decide_with = async |body: &Value, headers: &[(&str, &str)], status, code| {
        let resp = world.harness.decide(uuid, body, headers).await;
        assert_error(resp, status, code).await;
        assert_eq!(state(&world, uuid).await, "pending", "{code}");
    };

    let cookie = world.harness.fresh_cookie(ada);
    let session = [(COOKIE.as_str(), &*cookie), same_origin];
    let approval = json!({ "approve": true });
    let bad_request = StatusCode::BAD_REQUEST;
    decide_with(&approval, &session, bad_request, "setup_choice_missing").await;
    let with_key = with(body.clone(), "key", json!(ada.token));
    decide_with(&with_key, &[], StatusCode::FORBIDDEN, "session_required").await;
    let plain = consent(&world, &cli_request()).await;
    let answer = json(decide(&world, plain, ada, &approval).await).await;
    assert_eq!(answer, json!({ "url": answer["url"] }));
    let tokens = json(exchange_with(&world, &code_of(&answer), VERIFIER).await).await;
    assert!(tokens.get("project").is_none(), "{tokens}");
    let sign_in = format!("Bearer {}", tokens["access_token"].as_str().unwrap());
    let sign_in = [("Authorization", &*sign_in)];
    decide_with(
        &body,
        &sign_in,
        StatusCode::UNAUTHORIZED,
        "invalid_credential",
    )
    .await;
    let stale = server.session_at(ada, at(NOW - STALE));
    let stale = session_cookie(&stale);
    let stale = [(COOKIE.as_str(), &*stale), same_origin];
    decide_with(&body, &stale, StatusCode::FORBIDDEN, "fresh_sign_in").await;

    for (case, choice) in [
        ("both", with(choice.clone(), "project", json!(project.uuid))),
        (
            "a plan for a project that exists",
            with(existing(WIDGETS, &project), "pro", json!(true)),
        ),
        ("no name", without(choice.clone(), "name")),
        ("no visibility", without(choice.clone(), "visibility")),
        ("no repository", without(choice.clone(), "repository")),
        (
            "another repository",
            with(choice.clone(), "repository", json!(OTHER)),
        ),
    ] {
        let resp = press(&world, uuid, ada, &choice).await;
        let status = resp.status();
        let body = resp.json::<Value>().await.unwrap();
        assert_eq!(status, StatusCode::BAD_REQUEST, "{case} {body}");
        assert_eq!(body["error_code"], "invalid_body", "{case}");
        assert_eq!(state(&world, uuid).await, "pending", "{case}");
    }

    // Only a request with a setup takes a choice
    let plain = consent(&world, &cli_request()).await;
    let resp = press(&world, plain, ada, &choice).await;
    assert_error(resp, StatusCode::BAD_REQUEST, "invalid_body").await;

    // Once a person has pressed, nobody else can
    approve(&world, uuid, &choice).await;
    let resp = press(&world, uuid, &grace, &choice).await;
    assert_error(resp, StatusCode::CONFLICT, "oauth_request_answered").await;
    let request = json(world.harness.view(uuid).await).await;
    assert_eq!(request["setup"]["state"], "approved");

    // Nor can that person once the setup is closed
    let denied = world.propose(&proposal(&[origin(WIDGETS)])).await;
    assert_eq!(deny(&world.harness, denied).await.status(), StatusCode::OK);
    let redeemed = world.propose(&proposal(&[origin(WIDGETS)])).await;
    let code = approve(&world, redeemed, &choice).await;
    redeem(&world, &code).await;
    for uuid in [denied, redeemed] {
        let resp = press(&world, uuid, ada, &choice).await;
        assert_error(resp, StatusCode::CONFLICT, "oauth_request_answered").await;
        let resp = ask(&world, uuid, ada).await;
        let (status, code) = if uuid == denied {
            // Nobody pressed it
            (StatusCode::NOT_FOUND, "oauth_request_not_found")
        } else {
            (StatusCode::CONFLICT, "oauth_request_answered")
        };
        assert_error(resp, status, code).await;
    }
    world.harness.advance(30 * MINUTE);
    for resp in [
        press(&world, uuid, ada, &choice).await,
        ask(&world, uuid, ada).await,
    ] {
        assert_error(resp, StatusCode::NOT_FOUND, "oauth_request_not_found").await;
    }
}

// Kills a first press that says of an organization or a project that never was that it was deleted
// since somebody chose it, and one that tells a private project of others from a missing one.
#[tokio::test]
async fn a_first_press_can_name_what_never_was() {
    let world = world(&[]).await;
    let hidden = world
        .project(&world.org("Hidden Org").await, "Hidden")
        .await;
    set_visibility(&world.harness.server, &hidden, Visibility::Private);
    world.leave(&world.ada);
    diesel::delete(schema::project_role::table)
        .execute(&mut world.harness.server.db_conn())
        .unwrap();
    let org = world.org("Ada Org").await;
    let choice = new(WIDGETS, &org, WIDGETS_NAME, "public");
    let uuid = world.propose(&proposal(&[origin(WIDGETS)])).await;
    for (choice, code) in [
        (
            json!({ "repository": WIDGETS, "project": ProjectUuid::new() }),
            "project_not_found",
        ),
        (existing(WIDGETS, &hidden), "project_not_found"),
        (
            with(
                choice.clone(),
                "organization",
                json!(OrganizationUuid::new()),
            ),
            "organization_not_found",
        ),
    ] {
        let resp = press(&world, uuid, &world.ada, &choice).await;
        assert_eq!(resp.status(), StatusCode::NOT_FOUND);
        let body = resp.json::<Value>().await.unwrap();
        assert_eq!(body["error_code"], code, "{body}");
        let message = body["message"].as_str().unwrap();
        assert!(
            message.contains("not found: it does not exist or was deleted"),
            "{message}"
        );
        assert_eq!(state(&world, uuid).await, "pending", "{code}");
    }
}

/// The consent page's request that the server records for an authorization request.
async fn consent(world: &World, request: &[(&str, &str)]) -> OAuthAuthorizationUuid {
    let url = location(&world.harness.authorize(request).await);
    param(&query(&url), "request").parse().unwrap()
}

// Kills a setup that a server admin gets by that right alone, which the CLI's sign-in does not
// have.
#[tokio::test]
async fn a_server_admin_sets_up_only_where_they_have_a_role() {
    let world = world(&[]).await;
    let server = &world.harness.server;
    let org = world.org("Ada Org").await;
    let project = world.project(&org, "Widgets").await;
    let admin = server.signup("Grace", "grace@example.com").await;
    diesel::update(schema::user::table.filter(schema::user::uuid.eq(admin.uuid)))
        .set(schema::user::admin.eq(true))
        .execute(&mut server.db_conn())
        .unwrap();
    let choices = [
        new(WIDGETS, &org, "gadgets", "public"),
        existing(WIDGETS, &project),
    ];
    let proposal = proposal(&[origin(WIDGETS)]);
    // A role that allows neither is no more than none, though the admin right would add to it
    let demote = |is_member: bool| {
        world.leave(&admin);
        if is_member {
            grant_organization_role(server, &admin, &org, organization::Role::Member);
        }
    };
    let before = counts(&world);
    for is_member in [false, true] {
        for choice in &choices {
            demote(is_member);
            let uuid = world.propose(&proposal).await;
            let resp = press(&world, uuid, &admin, choice).await;
            assert_error(resp, StatusCode::FORBIDDEN, "permission_denied").await;
            assert_eq!(state(&world, uuid).await, "pending");

            // The role goes between the press and the exchange, before its check or after it
            for is_checked in [false, true] {
                demote(false);
                grant_organization_role(server, &admin, &org, organization::Role::Leader);
                let uuid = world.propose(&proposal).await;
                let code = code_of(&json(press(&world, uuid, &admin, choice).await).await);
                if is_checked {
                    let body = exchange_behind(&world, &code, || demote(is_member)).await;
                    assert_eq!(body["setup_reason"], "role_lost", "{body}");
                } else {
                    demote(is_member);
                    assert_refused(&world, &code, "role_lost").await;
                }
            }
        }
    }
    assert_eq!(counts(&world), before);
}

/// What stops a setup that was approved.
#[derive(Debug, Clone, Copy)]
enum Cause {
    OrganizationRole,
    ProjectRole,
    PrivateProjectRole,
    OrganizationDeleted,
    ProjectDeleted,
    Plan,
}

impl Cause {
    /// The reason at the exchange, and the error at a new code and at a press.
    fn refusal(self) -> (&'static str, StatusCode, &'static str) {
        match self {
            Self::OrganizationRole | Self::ProjectRole => {
                ("role_lost", StatusCode::FORBIDDEN, "permission_denied")
            },
            Self::OrganizationDeleted => (
                "organization_gone",
                StatusCode::NOT_FOUND,
                "organization_not_found",
            ),
            Self::PrivateProjectRole | Self::ProjectDeleted => {
                ("project_gone", StatusCode::NOT_FOUND, "project_not_found")
            },
            Self::Plan => (
                "plan_ended",
                StatusCode::PAYMENT_REQUIRED,
                "license_invalid",
            ),
        }
    }
}

// Kills a refusal at the exchange that spends the code, that leaves anything behind, or that comes
// back once its cause is gone, and a new code that hides the cause.
#[tokio::test]
async fn a_setup_that_is_refused_can_go_on_once_its_cause_is_gone() {
    let world = world(&[]).await;
    let ada = &world.ada;
    let server = &world.harness.server;
    let proposal = proposal(&[origin(WIDGETS)]);
    for cause in [
        Cause::OrganizationRole,
        Cause::ProjectRole,
        Cause::PrivateProjectRole,
        Cause::OrganizationDeleted,
        Cause::ProjectDeleted,
        Cause::Plan,
    ] {
        let (reason, status, code) = cause.refusal();
        let org = world.org(&format!("{cause:?}")).await;
        let project = world.project(&org, "Widgets").await;
        let license = server.sign_license(&org);
        server.store_license(&org, &license);
        if matches!(cause, Cause::PrivateProjectRole) {
            set_visibility(server, &project, Visibility::Private);
        }
        let org_deleted = |deleted: bool| {
            diesel::update(
                schema::organization::table.filter(schema::organization::uuid.eq(org.uuid)),
            )
            .set(schema::organization::deleted.eq(deleted.then_some(at(NOW))))
            .execute(&mut server.db_conn())
            .unwrap();
        };
        let project_deleted = |deleted: bool| {
            diesel::update(schema::project::table.filter(schema::project::uuid.eq(project.uuid)))
                .set(schema::project::deleted.eq(deleted.then_some(at(NOW))))
                .execute(&mut server.db_conn())
                .unwrap();
        };
        let licensed = |licensed: bool| {
            diesel::update(
                schema::organization::table.filter(schema::organization::uuid.eq(org.uuid)),
            )
            .set(schema::organization::license.eq(licensed.then_some(&license)))
            .execute(&mut server.db_conn())
            .unwrap();
        };
        let choice = match cause {
            Cause::ProjectRole | Cause::PrivateProjectRole | Cause::ProjectDeleted => {
                existing(WIDGETS, &project)
            },
            Cause::Plan => new(WIDGETS, &org, WIDGETS_NAME, "private"),
            Cause::OrganizationRole | Cause::OrganizationDeleted => {
                new(WIDGETS, &org, WIDGETS_NAME, "public")
            },
        };
        let stop = |stopped: bool| match cause {
            Cause::OrganizationRole | Cause::ProjectRole | Cause::PrivateProjectRole => {
                world.leave(ada);
                diesel::delete(schema::project_role::table)
                    .execute(&mut server.db_conn())
                    .unwrap();
                if !stopped {
                    grant_organization_role(server, ada, &org, organization::Role::Leader);
                }
            },
            Cause::OrganizationDeleted => org_deleted(stopped),
            Cause::ProjectDeleted => project_deleted(stopped),
            Cause::Plan => licensed(!stopped),
        };

        for goes_on_with_a_press in [false, true] {
            let uuid = world.propose(&proposal).await;
            let first = approve(&world, uuid, &choice).await;
            stop(true);
            let before = counts(&world);
            for _ in 0..2 {
                assert_refused(&world, &first, reason).await;
            }
            assert_eq!(counts(&world), before, "{cause:?}");
            assert_eq!(state(&world, uuid).await, "approved", "{cause:?}");
            assert_error(ask(&world, uuid, ada).await, status, code).await;
            assert_error(press(&world, uuid, ada, &choice).await, status, code).await;

            stop(false);
            let next = if goes_on_with_a_press {
                approve(&world, uuid, &choice).await
            } else {
                new_code(&world, uuid).await
            };
            assert_dead(&world, &first).await;
            redeem(&world, &next).await;
        }
    }
}

/// What can happen to a setup after its exchange.
#[derive(Debug, Clone, Copy)]
enum Since {
    Nothing,
    RoleLost,
    OrganizationDeleted,
    ProjectDeleted,
    PlanEnded,
    StripeDown,
}

// Kills a used code that is judged as a setup before it ends its sign-in. Whoever has only the code
// could then keep the sign-in alive, learn what became of the setup, and have Stripe asked.
#[tokio::test]
async fn a_used_code_ends_its_sign_in_whatever_happened_since() {
    let stub = stripe(vec![]).await;
    let world = World::cloud(&[], &stub).await;
    let server = &world.harness.server;
    let proposal = proposal(&[origin(WIDGETS)]);
    for since in [
        Since::Nothing,
        Since::RoleLost,
        Since::OrganizationDeleted,
        Since::ProjectDeleted,
        Since::PlanEnded,
        Since::StripeDown,
    ] {
        let case = format!("{since:?}");
        let org = world.org(&case).await;
        let project = world.project(&org, "Widgets").await;
        let subscription = format!("sub_{case}");
        stub.set_subscription(pro(&subscription, "active"));
        insert_metered_plan(server, &org, &subscription);
        let choice = if matches!(since, Since::ProjectDeleted) {
            existing(WIDGETS, &project)
        } else {
            new(WIDGETS, &org, WIDGETS_NAME, "private")
        };
        let code = approve(&world, world.propose(&proposal).await, &choice).await;
        let tokens = json(exchange_with(&world, &code, VERIFIER).await).await;
        match since {
            Since::Nothing => {},
            Since::RoleLost => world.leave(&world.ada),
            Since::OrganizationDeleted => {
                diesel::update(
                    schema::organization::table.filter(schema::organization::uuid.eq(org.uuid)),
                )
                .set(schema::organization::deleted.eq(Some(at(NOW))))
                .execute(&mut server.db_conn())
                .unwrap();
            },
            Since::ProjectDeleted => world.delete(&project),
            Since::PlanEnded => stub.set_subscription(pro(&subscription, "canceled")),
            Since::StripeDown => stub.set_subscription(json!({ "id": subscription })),
        }
        let asked = stub.requests().len();
        assert_ends_its_sign_in(&world, &code, &tokens, &case).await;
        assert_eq!(stub.requests().len(), asked, "{case}");
    }
}

// Kills a page that cannot go on once its person signed in again, and an old token of the session
// that still approves a setup or makes a code.
#[tokio::test]
async fn a_setup_takes_only_the_new_token_after_a_fresh_sign_in() {
    let log = LogCapture::default();
    let options = TestServerOptions {
        log: Some(log.logger()),
        ..TestServerOptions::default()
    };
    let world = World::with_github(github(&[]).await, options).await;
    let server = &world.harness.server;
    let org = world.org("Ada Org").await;
    let uuid = world.propose(&proposal(&[origin(WIDGETS)])).await;
    let approval = json!({
        "approve": true,
        "setup": new(WIDGETS, &org, WIDGETS_NAME, "public"),
    });
    let press = async |session: &SessionToken| {
        let cookie = session_cookie(session);
        let headers = [
            (COOKIE.as_str(), &*cookie),
            ("Sec-Fetch-Site", "same-origin"),
        ];
        world.harness.decide(uuid, &approval, &headers).await
    };
    let ask = async |session: &SessionToken| {
        let request = code_request(&world, uuid)
            .header(COOKIE, session_cookie(session))
            .header("Sec-Fetch-Site", "same-origin");
        request.send().await.unwrap()
    };
    let (dead, invalid) = (StatusCode::UNAUTHORIZED, "invalid_credential");
    let old = server.session_at(&world.ada, at(NOW - STALE));
    assert_error(press(&old).await, StatusCode::FORBIDDEN, "fresh_sign_in").await;

    let session = server.sign_in_again(&old, &log).await;

    assert_error(press(&old).await, dead, invalid).await;
    assert_eq!(state(&world, uuid).await, "pending");
    let first = code_of(&json(press(&session).await).await);
    assert_error(ask(&old).await, dead, invalid).await;
    let second = code_of(&json(ask(&session).await).await);
    assert_dead(&world, &first).await;
    redeem(&world, &second).await;
}

// Kills a read, an approval, a new code, or a press that leads to a checkout that counts toward the
// limit of the person's keys, that counts twice, or that counts toward nobody.
#[tokio::test]
async fn each_request_of_the_page_counts_toward_the_limit_of_sessions() {
    let stub = stripe(vec![]).await;
    let world = World::cloud(&[], &stub).await;
    let org = world.org("Ada Org").await;
    let choice = new(WIDGETS, &org, WIDGETS_NAME, "public");
    let uuid = world.propose(&proposal(&[origin(WIDGETS)])).await;
    let counted = || {
        let limits = &world.harness.server.context().rate_limiting;
        let limits = limits.snapshot_json().unwrap();
        ["requests", "session_requests"].map(|limit| {
            // A list of (time, count) for each user.
            limits["user"][limit]["day"]["events"]
                .as_object()
                .unwrap()
                .values()
                .filter_map(Value::as_array)
                .flatten()
                .map(|bucket| bucket[1].as_u64().unwrap())
                .sum::<u64>()
        })
    };
    let [keys, sessions] = counted();
    json(world.view(uuid, &world.ada).await).await;
    assert_eq!(counted(), [keys, sessions + 1], "the options");
    json(press(&world, uuid, &world.ada, &choice).await).await;
    assert_eq!(counted(), [keys, sessions + 2], "the approval");
    json(ask(&world, uuid, &world.ada).await).await;
    assert_eq!(counted(), [keys, sessions + 3], "a new code");

    let choice = new(WIDGETS, &org, WIDGETS_NAME, "private");
    let choice = with(choice, "pro", json!(true));
    let uuid = world.propose(&proposal(&[origin(WIDGETS)])).await;
    json(press(&world, uuid, &world.ada, &choice).await).await;
    assert_eq!(state(&world, uuid).await, "checkout");
    assert_eq!(counted(), [keys, sessions + 4], "a press to a checkout");
}

// Kills a refused setup that counts as a guess at a code, and a used code that anyone can send for
// ever.
#[tokio::test]
async fn a_refused_setup_is_no_guess_and_a_used_code_is_charged() {
    let rate_limiting: JsonRateLimiting =
        serde_json::from_value(json!({ "public": { "requests": { "minute": 2 } } })).unwrap();
    let options = TestServerOptions {
        rate_limiting: Some(RateLimiting::from(rate_limiting)),
        ..TestServerOptions::default()
    };
    let world = World::with_github(github(&[]).await, options).await;
    let org = world.org("Ada Org").await;
    let grant_leader = || {
        grant_organization_role(
            &world.harness.server,
            &world.ada,
            &org,
            organization::Role::Leader,
        );
    };
    let choice = new(WIDGETS, &org, WIDGETS_NAME, "public");
    let proposal = proposal(&[origin(WIDGETS)]);
    let code = approve(&world, world.propose(&proposal).await, &choice).await;

    world.leave(&world.ada);
    for _ in 0..3 {
        let resp = exchange_request(&world, &code)
            .header("Fly-Client-IP", Ipv4Addr::LOCALHOST.to_string())
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
        let body = resp.json::<Value>().await.unwrap();
        assert_eq!(body["setup_reason"], "role_lost", "{body}");
    }

    grant_leader();
    let tokens = json(exchange_with(&world, &code, VERIFIER).await).await;
    world.leave(&world.ada);
    // The one that ends the sign-in is free
    assert_ends_its_sign_in(&world, &code, &tokens, "charged").await;
    for _ in 0..2 {
        assert_invalid_grant(exchange_with(&world, &code, OTHER_VERIFIER).await).await;
    }
    let resp = exchange_with(&world, &code, OTHER_VERIFIER).await;
    assert_eq!(resp.status(), StatusCode::TOO_MANY_REQUESTS);
}

// Kills a limit on new projects that a setup goes around.
#[tokio::test]
async fn a_setup_counts_as_a_new_project() {
    let options = TestServerOptions {
        rate_limiting: Some(RateLimiting::max_with_creation_limits(1, 1)),
        ..TestServerOptions::default()
    };
    let world = World::with_github(github(&[]).await, options).await;
    let org = world.org("Ada Org").await;
    let proposal = proposal(&[origin(WIDGETS)]);
    let [first, second] = ["first", "second"].map(|name| new(WIDGETS, &org, name, "public"));
    let uuid = world.propose(&proposal).await;
    let code = approve(&world, uuid, &second).await;
    let first = approve(&world, world.propose(&proposal).await, &first).await;
    let tokens = json(exchange_with(&world, &first, VERIFIER).await).await;
    let project = stored_project(&world, tokens["project"].as_str().unwrap());
    assert_ends_its_sign_in(&world, &first, &tokens, "at the limit").await;

    assert_refused(&world, &code, "creation_limit").await;
    let resp = press(&world, uuid, &world.ada, &second).await;
    assert_error(resp, StatusCode::TOO_MANY_REQUESTS, "rate_limited").await;
    // A project that exists is no new one
    let choice = json!({ "repository": WIDGETS, "project": project.uuid });
    let same = redeem(&world, &approve(&world, uuid, &choice).await).await;
    assert_eq!(same.id, project.id);
}

// Kills a person who leaves each organization that a setup makes, and so has no limit.
#[tokio::test]
async fn a_setup_counts_as_a_new_organization() {
    let rate_limiting: JsonRateLimiting =
        serde_json::from_value(json!({ "user": { "organizations": { "minute": 1 } } })).unwrap();
    let options = TestServerOptions {
        rate_limiting: Some(RateLimiting::from(rate_limiting)),
        ..TestServerOptions::default()
    };
    let world = World::with_github(github(&[]).await, options).await;
    let proposal = proposal(&[origin(WIDGETS)]);
    let choice = json!({ "repository": WIDGETS, "name": "widgets", "visibility": "public" });
    world.leave(&world.ada);
    set_up(&world, &proposal, &choice).await;
    // One that has an organization by now needs no other
    set_up(&world, &proposal, &choice).await;
    world.leave(&world.ada);
    let uuid = world.propose(&proposal).await;
    let code = approve(&world, uuid, &choice).await;
    let before = counts(&world);
    assert_refused(&world, &code, "creation_limit").await;
    assert_eq!(counts(&world), before);
}

// Kills a new project in an organization that is there already and that counts as a new organization.
#[tokio::test]
async fn a_new_project_is_no_new_organization() {
    let rate_limiting: JsonRateLimiting =
        serde_json::from_value(json!({ "user": { "organizations": { "minute": 1 } } })).unwrap();
    let options = TestServerOptions {
        rate_limiting: Some(RateLimiting::from(rate_limiting)),
        ..TestServerOptions::default()
    };
    let world = World::with_github(github(&[]).await, options).await;
    let org = world.org("Ada Org").await;
    let proposal = proposal(&[origin(WIDGETS)]);
    for name in ["one", "two", "three"] {
        let project = set_up(&world, &proposal, &new(WIDGETS, &org, name, "public")).await;
        assert_eq!(project.name.as_ref(), name);
    }
}

// Kills a private project without a plan, a plan that the person asked for and that nobody checks
// because the project is public, and an answer that tells a person on Bencher Cloud to get a
// license.
#[tokio::test]
async fn a_setup_with_pro_needs_the_plan() {
    let stub = stripe(vec![
        pro("sub_live", "active"),
        pro("sub_past_due", "past_due"),
        pro("sub_canceled", "canceled"),
        self_hosted_deal("sub_deal", "active", "00000000-0000-4000-8000-000000000001"),
    ])
    .await;
    let world = World::cloud(&[], &stub).await;
    let ada = &world.ada;
    let server = &world.harness.server;
    let proposal = proposal(&[origin(WIDGETS)]);
    let buy = |choice: Value| with(choice, "pro", json!(true));
    let choices = |org: &TestOrg| {
        [
            new(WIDGETS, org, "private", "private"),
            buy(new(WIDGETS, org, "both", "private")),
            buy(new(WIDGETS, org, "public", "public")),
        ]
    };

    // The subscription is the one thing that an organization with no plan lacks, and a person who
    // asks for Pro can buy it
    let none = "has no Bencher Plus plan";
    for (name, subscription, reason, can_buy) in [
        ("Never", None, none, true),
        ("Canceled", Some("sub_canceled"), none, true),
        ("Gone", Some("sub_gone"), none, true),
        (
            "Past Due",
            Some("sub_past_due"),
            "plan is not active",
            false,
        ),
    ] {
        let org = world.org(name).await;
        if let Some(subscription) = subscription {
            insert_metered_plan(server, &org, subscription);
        }
        for choice in choices(&org) {
            let uuid = world.propose(&proposal).await;
            let pressed = press(&world, uuid, ada, &choice).await;
            let resp = if can_buy && choice["pro"] == true {
                assert_eq!(state(&world, uuid).await, "checkout", "{name}");
                ask(&world, uuid, ada).await
            } else {
                pressed
            };
            assert_eq!(resp.status(), StatusCode::PAYMENT_REQUIRED, "{name}");
            let body = resp.json::<Value>().await.unwrap();
            assert_eq!(body["error_code"], "plan_required", "{name}");
            let message = body["message"].as_str().unwrap();
            assert!(message.contains(reason), "{name} {message}");
        }
    }

    // A deal for another server leaves nothing to buy
    let org = world.org("Deal").await;
    insert_licensed_plan(server, &org, "sub_deal", &server.sign_license(&org));
    let [private, _, public] = choices(&org);
    for (choice, status, code) in [
        (private, StatusCode::PAYMENT_REQUIRED, "plan_required"),
        (public, StatusCode::FORBIDDEN, "permission_denied"),
    ] {
        let uuid = world.propose(&proposal).await;
        assert_error(press(&world, uuid, ada, &choice).await, status, code).await;
    }

    let org = world.org("Live").await;
    insert_metered_plan(server, &org, "sub_live");
    for choice in choices(&org) {
        stub.set_subscription(pro("sub_live", "active"));
        let uuid = world.propose(&proposal).await;
        let code = approve(&world, uuid, &choice).await;
        stub.set_subscription(pro("sub_live", "canceled"));
        assert_refused(&world, &code, "plan_ended").await;
        let resp = ask(&world, uuid, ada).await;
        assert_error(resp, StatusCode::PAYMENT_REQUIRED, "plan_required").await;
        // Stripe says nothing of the plan while it is down
        stub.set_subscription(json!({ "id": "sub_live" }));
        let resp = exchange_with(&world, &code, VERIFIER).await;
        assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);
        let resp = ask(&world, uuid, ada).await;
        assert_error(resp, StatusCode::SERVICE_UNAVAILABLE, "billing_unavailable").await;
        stub.set_subscription(pro("sub_live", "active"));
        redeem(&world, &code).await;
    }
    // A public project without Pro asks nobody for a plan
    stub.set_subscription(pro("sub_live", "canceled"));
    set_up(&world, &proposal, &new(WIDGETS, &org, "free", "public")).await;
}

// Kills a press that is refused for want of a plan and that changes anything.
#[tokio::test]
async fn a_press_without_its_plan_leaves_everything_as_it_was() {
    let stub = stripe(vec![]).await;
    let world = World::cloud(&[], &stub).await;
    let org = world.org("Ada Org").await;
    let uuid = world.propose(&proposal(&[origin(WIDGETS)])).await;
    let free = new(WIDGETS, &org, WIDGETS_NAME, "public");
    let code = approve(&world, uuid, &free).await;
    let private = new(WIDGETS, &org, WIDGETS_NAME, "private");
    let resp = press(&world, uuid, &world.ada, &private).await;
    assert_error(resp, StatusCode::PAYMENT_REQUIRED, "plan_required").await;
    redeem(&world, &code).await;
}

// Kills a server that sells no plans and that takes Pro, or that says that a plan is missing.
#[tokio::test]
async fn a_server_without_plans_needs_a_license() {
    let world = world(&[]).await;
    let ada = &world.ada;
    let server = &world.harness.server;
    let org = world.org("Ada Org").await;
    let proposal = proposal(&[origin(WIDGETS)]);
    let private = new(WIDGETS, &org, "private", "private");
    let paid = with(new(WIDGETS, &org, "public", "public"), "pro", json!(true));
    let uuid = world.propose(&proposal).await;
    let resp = press(&world, uuid, ada, &private).await;
    assert_error(resp, StatusCode::PAYMENT_REQUIRED, "license_invalid").await;
    let resp = press(&world, uuid, ada, &paid).await;
    assert_error(resp, StatusCode::LOCKED, "bencher_cloud_only").await;

    let license = server.sign_license(&org);
    for choice in [&private, &paid] {
        server.store_license(&org, &license);
        let uuid = world.propose(&proposal).await;
        let code = approve(&world, uuid, choice).await;
        diesel::update(schema::organization::table)
            .set(schema::organization::license.eq(None::<bencher_json::Jwt>))
            .execute(&mut server.db_conn())
            .unwrap();
        assert_refused(&world, &code, "plan_ended").await;
        let resp = ask(&world, uuid, ada).await;
        assert_error(resp, StatusCode::PAYMENT_REQUIRED, "license_invalid").await;
    }
}

// Kills a setup that is half made when a write fails, whichever it is.
#[tokio::test]
async fn a_write_that_fails_leaves_nothing_of_the_setup() {
    let world = world(&[("acme/widgets", shown(1, "acme/widgets"))]).await;
    world.leave(&world.ada);
    let choice = without(
        json!({
            "repository": WIDGETS,
            "organization": null,
            "name": WIDGETS_NAME,
            "visibility": "public",
        }),
        "organization",
    );
    let uuid = world.propose(&proposal(&[origin(WIDGETS)])).await;
    let code = approve(&world, uuid, &choice).await;
    let before = counts(&world);
    for write in [
        "INSERT ON project",
        "INSERT ON ci_access",
        "INSERT ON project_setup",
        "UPDATE ON oauth_setup",
        "INSERT ON oauth_token",
    ] {
        let conn = &mut world.harness.server.db_conn();
        conn.batch_execute(&format!(
            "CREATE TRIGGER fail BEFORE {write} BEGIN SELECT RAISE(ABORT, 'injected'); END"
        ))
        .unwrap();
        let resp = exchange_with(&world, &code, VERIFIER).await;
        assert_eq!(resp.status(), StatusCode::INTERNAL_SERVER_ERROR, "{write}");
        conn.batch_execute("DROP TRIGGER fail").unwrap();
        assert_eq!(counts(&world), before, "{write}");
        assert_eq!(state(&world, uuid).await, "approved", "{write}");
    }
    redeem(&world, &code).await;
    let [organizations, projects, setups, accesses, grants, tokens] = before;
    assert_eq!(
        counts(&world),
        [
            organizations + 1,
            projects + 1,
            setups + 1,
            accesses + 1,
            grants + 1,
            tokens + 2
        ]
    );
}

// Kills a second project for one setup that two agents opened together, and one project for two
// setups.
#[tokio::test]
async fn two_approvals_of_one_setup_make_one_project() {
    let world = world(&[]).await;
    let server = &world.harness.server;
    let org = world.org("Ada Org").await;
    let license = server.sign_license(&org);
    server.store_license(&org, &license);
    let widgets = proposal(&[origin(WIDGETS)]);
    let other_org = world.org("Other Org").await;
    let public = |name: &str| new(WIDGETS, &org, name, "public");
    let elsewhere = with(public("elsewhere"), "repository", json!(OTHER));
    let both = proposal(&[
        origin(WIDGETS),
        json!({ "repository": OTHER, "remotes": [] }),
    ]);
    let no_remote = proposal(&[]);
    let bare = without(public("bare"), "repository");
    for (case, proposal, first, second, is_one) in [
        ("one name", &widgets, public("one"), public("one"), true),
        ("two names", &widgets, public("two"), public("three"), false),
        ("no remote", &no_remote, bare.clone(), bare, false),
        (
            "two repositories",
            &both,
            public("elsewhere"),
            elsewhere,
            false,
        ),
        (
            "two organizations",
            &widgets,
            public("four"),
            new(WIDGETS, &other_org, "four", "public"),
            false,
        ),
    ] {
        let uuids = [world.propose(proposal).await, world.propose(proposal).await];
        let first_code = approve(&world, uuids[0], &first).await;
        let second_code = approve(&world, uuids[1], &second).await;
        let first = redeem(&world, &first_code).await;
        let second = redeem(&world, &second_code).await;
        assert_eq!(first.id == second.id, is_one, "{case}");
    }

    // A setup that was approved as private never becomes a public project, nor the other way round
    for (name, first, second) in [
        ("open", "public", "private"),
        ("closed", "private", "public"),
    ] {
        let open = world.propose(&widgets).await;
        let refused = world.propose(&widgets).await;
        let choice = new(WIDGETS, &org, name, second);
        let code = approve(&world, refused, &choice).await;
        let first_choice = new(WIDGETS, &org, name, first);
        let project = redeem(&world, &approve(&world, open, &first_choice).await).await;
        let before = counts(&world);
        let body = assert_refused(&world, &code, "other_visibility").await;
        assert_eq!(body["project"], json!(project.slug), "{body}");
        let resp = press(&world, refused, &world.ada, &choice).await;
        assert_eq!(resp.status(), StatusCode::CONFLICT);
        let body = resp.json::<Value>().await.unwrap();
        assert_eq!(body["error_code"], "setup_refused", "{body}");
        let message = body["message"].as_str().unwrap();
        let slug: &str = project.slug.as_ref();
        assert!(message.contains(slug), "{message}");
        assert_eq!(counts(&world), before);
        let kept = stored_project(&world, &project.uuid.to_string());
        assert_eq!(kept.visibility, project.visibility);
        // The way on is that project, or the visibility that it has
        let same = redeem(&world, &approve(&world, refused, &first_choice).await).await;
        assert_eq!(same.id, project.id);
    }
}

// Kills a twin that is looked for by the project's name, which is another one when the chosen name
// was taken, and one that is forgotten before the longest request ends.
#[tokio::test]
async fn a_twin_is_found_by_the_name_that_was_chosen() {
    let world = world(&[]).await;
    let server = &world.harness.server;
    let widgets = proposal(&[origin(WIDGETS)]);
    for is_deleted in [false, true] {
        let org = world.org(&format!("Org {is_deleted}")).await;
        let license = server.sign_license(&org);
        server.store_license(&org, &license);
        let taken = world.project(&org, WIDGETS_NAME).await;
        if is_deleted {
            world.delete(&taken);
        }
        let choice = new(WIDGETS, &org, WIDGETS_NAME, "public");
        let first = world.propose(&widgets).await;
        let second = world.propose(&widgets).await;
        let third = world.propose(&widgets).await;
        let project = redeem(&world, &approve(&world, first, &choice).await).await;
        assert_eq!(project.name.as_ref(), "widgets (1)");

        let private = new(WIDGETS, &org, WIDGETS_NAME, "private");
        let resp = press(&world, third, &world.ada, &private).await;
        assert_error(resp, StatusCode::CONFLICT, "setup_refused").await;
        // The end of the longest request is 2 hours after it began
        for table in ["oauth_authorization", "oauth_setup"] {
            let end = world.now().timestamp() + 3 * 60 * MINUTE;
            server
                .db_conn()
                .batch_execute(&format!(
                    "UPDATE {table} SET expiration = {end} WHERE {} = '{second}'",
                    if table == "oauth_setup" {
                        "authorization"
                    } else {
                        "uuid"
                    }
                ))
                .unwrap();
        }
        world.harness.advance(2 * 60 * MINUTE - 1);
        // Another request drops the rows that have ended
        world.propose(&widgets).await;
        let same = redeem(&world, &approve(&world, second, &choice).await).await;
        assert_eq!(same.id, project.id);

        // A request from after that is a setup of its own
        world.harness.advance(1);
        let later = world.propose(&widgets).await;
        let last = world.propose(&widgets).await;
        let made = redeem(&world, &approve(&world, later, &choice).await).await;
        assert_eq!(made.name.as_ref(), "widgets (2)");
        // Nor is a project that is gone since the twin of anything
        diesel::update(schema::project::table.filter(schema::project::id.eq(made.id)))
            .set(schema::project::deleted.eq(Some(world.now())))
            .execute(&mut server.db_conn())
            .unwrap();
        let made = redeem(&world, &approve(&world, last, &choice).await).await;
        assert_eq!(made.name.as_ref(), "widgets (3)");
        world.harness.advance(DAY);
    }
}

// Kills an exchange that says when its request came and not when it was written, while it asked
// Stripe and GitHub and waited: a second agent's request of those seconds then has no twin. Also
// kills one that makes a setup after the end of its request.
#[tokio::test]
async fn a_setup_counts_from_its_write() {
    let world = world(&[]).await;
    let org = world.org("Ada Org").await;
    let choice = new(WIDGETS, &org, WIDGETS_NAME, "public");
    let widgets = proposal(&[origin(WIDGETS)]);
    let [first, second] = [world.propose(&widgets).await, world.propose(&widgets).await];
    let code = approve(&world, first, &choice).await;
    let tokens = exchange_behind(&world, &code, || {
        world.harness.advance(5);
        diesel::update(
            schema::oauth_setup::table.filter(schema::oauth_setup::authorization.eq(second)),
        )
        .set(schema::oauth_setup::created.eq(world.now()))
        .execute(&mut world.harness.server.db_conn())
        .unwrap();
    })
    .await;
    assert_eq!(tokens["expires_in"], 3600, "{tokens}");
    let project = stored_project(&world, tokens["project"].as_str().unwrap());
    let row = setup_of(&world, project.id);
    assert_eq!([row.approved, row.modified], [at(NOW + 5); 2]);
    let same = redeem(&world, &approve(&world, second, &choice).await).await;
    assert_eq!(same.id, project.id);

    let late = world.propose(&widgets).await;
    let choice = with(choice, "name", json!("late"));
    let code = approve(&world, late, &choice).await;
    let before = counts(&world);
    let body = exchange_behind(&world, &code, || world.harness.advance(30 * MINUTE)).await;
    assert_eq!(body["error"], "invalid_grant", "{body}");
    assert_eq!(counts(&world), before);
    assert_eq!(state(&world, late).await, "ended");
}

// Kills a press and a new code that say when they came and not when they were written: a request that
// ended while they waited then goes on, or the person gets a code that is dead.
#[tokio::test]
async fn a_press_and_a_new_code_count_from_their_write() {
    let world = world(&[]).await;
    let server = &world.harness.server;
    let org = world.org("Ada Org").await;
    let choice = new(WIDGETS, &org, WIDGETS_NAME, "public");
    let widgets = proposal(&[origin(WIDGETS)]);
    let press = |uuid: OAuthAuthorizationUuid| {
        let path = format!("/v0/oauth/authorizations/{uuid}");
        world
            .harness
            .client
            .post(server.api_url(&path))
            .headers(server.fresh_session(&world.ada))
            .json(&json!({ "approve": true, "setup": choice }))
    };
    let new_code = |uuid| code_request(&world, uuid).headers(server.fresh_session(&world.ada));
    let start = world.now().timestamp();
    let request = async |uuid| json(world.harness.view(uuid).await).await;

    let uuid = world.propose(&widgets).await;
    json(send_behind(&world, press(uuid), || world.harness.advance(5)).await).await;
    assert_eq!(
        request(uuid).await["expiration"],
        json!(at(start + 5 + 30 * MINUTE))
    );
    json(send_behind(&world, new_code(uuid), || world.harness.advance(5)).await).await;
    assert_eq!(
        request(uuid).await["setup"]["code_expiration"],
        json!(at(start + 10 + 5 * MINUTE))
    );

    let missing = (StatusCode::NOT_FOUND, "oauth_request_not_found");
    let late = || world.harness.advance(30 * MINUTE);
    let resp = send_behind(&world, new_code(uuid), late).await;
    assert_error(resp, missing.0, missing.1).await;
    assert_eq!(state(&world, uuid).await, "ended");

    let uuid = world.propose(&widgets).await;
    let resp = send_behind(&world, press(uuid), late).await;
    assert_error(resp, missing.0, missing.1).await;
    assert_eq!(state(&world, uuid).await, "ended");
}

// Kills an old twin that wins over a newer one.
#[tokio::test]
async fn the_newest_twin_is_the_one() {
    let world = world(&[]).await;
    let org = world.org("Ada Org").await;
    let choice = new(WIDGETS, &org, WIDGETS_NAME, "public");
    let widgets = proposal(&[origin(WIDGETS)]);
    let first = world.propose(&widgets).await;
    let last = world.propose(&widgets).await;
    redeem(&world, &approve(&world, first, &choice).await).await;
    world.harness.advance(1);
    let second = world.propose(&widgets).await;
    let newest = redeem(&world, &approve(&world, second, &choice).await).await;
    assert_eq!(newest.name.as_ref(), "widgets (1)");
    let twin = redeem(&world, &approve(&world, last, &choice).await).await;
    assert_eq!(twin.id, newest.id);
}

// Kills a private project that goes to an organization with no plan while another one has it.
#[tokio::test]
async fn a_choice_with_no_organization_takes_the_one_with_the_plan() {
    let world = world(&[]).await;
    let server = &world.harness.server;
    world.org("A").await;
    let licensed = world.org("B").await;
    world.org("C").await;
    server.store_license(&licensed, &server.sign_license(&licensed));
    let choice = json!({ "repository": WIDGETS, "name": "widgets", "visibility": "private" });
    let project = set_up(&world, &proposal(&[origin(WIDGETS)]), &choice).await;
    let organization = schema::organization::table
        .find(project.organization_id)
        .select(schema::organization::uuid)
        .first::<OrganizationUuid>(&mut server.db_conn())
        .unwrap();
    assert_eq!(organization, licensed.uuid);
}

// Kills a setup and a project that keep the old name of a repository that was renamed, and a setup
// that forgets the one that the person approved.
#[tokio::test]
async fn a_renamed_repository_is_set_up_by_its_new_name() {
    let renamed = shown(5, "acme/new");
    let world = world(&[("acme/old", renamed.clone()), ("acme/new", renamed)]).await;
    let org = world.org("Ada Org").await;
    let (old, new_url) = ("https://github.com/acme/old", "https://github.com/acme/new");
    let choice = new(old, &org, WIDGETS_NAME, "public");
    let project = set_up(&world, &proposal(&[origin(old)]), &choice).await;
    assert_eq!(
        access_of(&world, project.id),
        Some((5, "acme/new".to_owned()))
    );
    assert_eq!(project.url.unwrap().as_ref(), new_url);
    let row = setup_of(&world, project.id);
    assert_eq!(row.repository_url, Some(url(new_url)));
    assert_eq!(row.repository, Some(url(old).key()));
}

// An approval says who the user is, and not that they hold their email, with a setup or without one.
// Kills a press or an exchange that counts as proof of the address.
#[tokio::test]
async fn a_setup_never_verifies_the_email() {
    let world = world(&[]).await;
    let org = world.org("Ada Org").await;
    let ada = schema::user::table.filter(schema::user::uuid.eq(world.ada.uuid));
    for (name, unproved) in [("first", None), ("second", Some(0))] {
        diesel::update(ada)
            .set(schema::user::email_verified.eq(unproved))
            .execute(&mut world.harness.server.db_conn())
            .unwrap();
        let uuid = world.propose(&proposal(&[origin(WIDGETS)])).await;
        let code = approve(&world, uuid, &new(WIDGETS, &org, name, "public")).await;
        redeem(&world, &code).await;
        let verified: Option<i64> = ada
            .select(schema::user::email_verified)
            .first(&mut world.harness.server.db_conn())
            .unwrap();
        assert_eq!(verified, unproved, "{name}");
    }
}

// Kills a server error for a request that goes while it is answered, and for a code whose setup has
// no choice.
#[tokio::test]
async fn a_setup_that_is_gone_is_not_found() {
    let world = world(&[]).await;
    let server = &world.harness.server;
    let org = world.org("Ada Org").await;
    let choice = new(WIDGETS, &org, WIDGETS_NAME, "public");
    let proposal = proposal(&[origin(WIDGETS)]);
    let gone = |uuid: OAuthAuthorizationUuid| {
        let conn = &mut server.db_conn();
        diesel::delete(
            schema::oauth_setup::table.filter(schema::oauth_setup::authorization.eq(uuid)),
        )
        .execute(conn)
        .unwrap();
        diesel::delete(
            schema::oauth_authorization::table.filter(schema::oauth_authorization::uuid.eq(uuid)),
        )
        .execute(conn)
        .unwrap();
    };
    let session = || server.fresh_session(&world.ada);
    let not_found = async |resp| {
        assert_error(resp, StatusCode::NOT_FOUND, "oauth_request_not_found").await;
    };

    let uuid = world.propose(&proposal).await;
    let path = format!("/v0/oauth/authorizations/{uuid}");
    let request = world
        .harness
        .client
        .post(server.api_url(&path))
        .headers(session())
        .json(&json!({ "approve": true, "setup": choice }));
    not_found(send_behind(&world, request, || gone(uuid)).await).await;

    let uuid = world.propose(&proposal).await;
    approve(&world, uuid, &choice).await;
    let request = code_request(&world, uuid).headers(session());
    not_found(send_behind(&world, request, || gone(uuid)).await).await;

    let before = counts(&world);
    let forget = |uuid: OAuthAuthorizationUuid| {
        diesel::update(
            schema::oauth_setup::table.filter(schema::oauth_setup::authorization.eq(uuid)),
        )
        .set(schema::oauth_setup::choice.eq(None::<String>))
        .execute(&mut server.db_conn())
        .unwrap();
    };
    let uuid = world.propose(&proposal).await;
    let code = approve(&world, uuid, &choice).await;
    let body = exchange_behind(&world, &code, || forget(uuid)).await;
    assert_eq!(body["error"], "invalid_grant", "{body}");
    assert_dead(&world, &code).await;
    assert_eq!(counts(&world), before);
}

// Kills a setup whose new project or organization the rest of the server never hears of, and one
// that tells it of what was there before.
#[tokio::test]
async fn the_server_hears_of_what_a_setup_makes() {
    let (exporter, meters) = metrics();
    let made = || {
        meters.force_flush().unwrap();
        ["organization.create", "project.create"].map(|name| counted(&exporter, name))
    };
    let world = world(&[]).await;
    let proposal = proposal(&[origin(WIDGETS)]);
    world.leave(&world.ada);
    assert_eq!(made(), [0, 0]);

    let choice = json!({ "repository": WIDGETS, "name": "one", "visibility": "public" });
    let project = set_up(&world, &proposal, &choice).await;
    assert_eq!(made(), [1, 1]);
    set_up(&world, &proposal, &with(choice, "name", json!("two"))).await;
    assert_eq!(made(), [1, 2]);
    let again = json!({ "repository": WIDGETS, "project": project.uuid });
    set_up(&world, &proposal, &again).await;
    assert_eq!(made(), [1, 2]);
}

/// Keep the server's metrics in memory, from before the server starts.
pub(super) fn metrics() -> (InMemoryMetricExporter, SdkMeterProvider) {
    let exporter = InMemoryMetricExporter::default();
    let meters = SdkMeterProvider::builder()
        .with_reader(PeriodicReader::builder(exporter.clone()).build())
        .build();
    opentelemetry::global::set_meter_provider(meters.clone());
    (exporter, meters)
}

/// What the counter says in the newest export.
pub(super) fn counted(exporter: &InMemoryMetricExporter, name: &str) -> u64 {
    let exports = exporter.get_finished_metrics().unwrap();
    let Some(newest) = exports.last() else {
        return 0;
    };
    newest
        .scope_metrics()
        .flat_map(ScopeMetrics::metrics)
        .filter(|metric| metric.name() == name)
        .filter_map(|metric| {
            if let AggregatedMetrics::U64(MetricData::Sum(sum)) = metric.data() {
                Some(sum)
            } else {
                None
            }
        })
        .flat_map(Sum::data_points)
        .map(SumDataPoint::value)
        .sum()
}

// Kills a second personal organization of one person, and one that brings back what they deleted.
#[tokio::test]
async fn a_person_with_no_organization_gets_one_of_their_own() {
    let world = world(&[]).await;
    let ada = &world.ada;
    let choice = json!({ "repository": WIDGETS, "name": "one", "visibility": "public" });
    let proposal = proposal(&[origin(WIDGETS)]);
    let conn = &mut world.harness.server.db_conn();
    // The one of the sign-up has the user's own UUID, and a delete is soft
    diesel::update(
        schema::organization::table.filter(schema::organization::uuid.eq(ada.uuid.to_string())),
    )
    .set(schema::organization::deleted.eq(Some(at(NOW))))
    .execute(conn)
    .unwrap();
    let before = counts(&world);

    let codes = [
        approve(&world, world.propose(&proposal).await, &choice).await,
        approve(
            &world,
            world.propose(&proposal).await,
            &with(choice.clone(), "name", json!("two")),
        )
        .await,
    ];
    assert_eq!(counts(&world), before);
    // Neither exchange finds an organization before its write
    let mut exchanges = JoinSet::new();
    let mut writer = world.harness.server.hold_the_writer().await;
    for code in &codes {
        let request = exchange_request(&world, code);
        exchanges.spawn(async move { json(request.send().await.unwrap()).await });
        writer.until_queued(1).await;
    }
    drop(writer);
    let made = exchanges
        .join_all()
        .await
        .iter()
        .map(|tokens| stored_project(&world, tokens["project"].as_str().unwrap()))
        .collect::<Vec<_>>();
    let first = &made[0];
    assert_ne!(first.id, made[1].id);
    assert_eq!(first.organization_id, made[1].organization_id);
    assert_eq!(counts(&world)[0], before[0] + 1);
    let organizations = schema::organization::table
        .order(schema::organization::id.desc())
        .limit(1)
        .select((schema::organization::id, schema::organization::uuid))
        .load::<(OrganizationId, OrganizationUuid)>(conn)
        .unwrap();
    assert_eq!(organizations[0].0, first.organization_id);
    assert_ne!(organizations[0].1.to_string(), ada.uuid.to_string());
    let role = schema::organization_role::table
        .filter(schema::organization_role::organization_id.eq(first.organization_id))
        .select((
            schema::organization_role::user_id,
            schema::organization_role::role,
        ))
        .load::<(UserId, String)>(conn)
        .unwrap();
    assert_eq!(role, [(world.user_id(ada), "leader".to_owned())]);
}

// Kills a server admin who is refused for want of an organization, because the admin right alone made
// one that they lead nothing in look like theirs.
#[tokio::test]
async fn an_admin_who_leads_no_organization_gets_one_of_their_own() {
    let world = world(&[]).await;
    let server = &world.harness.server;
    let other = world.org("Ada Org").await;
    server.store_license(&other, &server.sign_license(&other));
    let admin = server.signup("Grace", "grace@example.com").await;
    diesel::update(schema::user::table.filter(schema::user::uuid.eq(admin.uuid)))
        .set(schema::user::admin.eq(true))
        .execute(&mut server.db_conn())
        .unwrap();
    world.leave(&admin);
    grant_organization_role(server, &admin, &other, organization::Role::Member);
    let choice = json!({ "repository": WIDGETS, "name": "widgets", "visibility": "public" });
    let uuid = world.propose(&proposal(&[origin(WIDGETS)])).await;

    let code = code_of(&json(press(&world, uuid, &admin, &choice).await).await);

    let project = redeem(&world, &code).await;
    let organization = schema::organization::table
        .find(project.organization_id)
        .select(schema::organization::uuid)
        .first::<OrganizationUuid>(&mut server.db_conn())
        .unwrap();
    assert_ne!(organization, other.uuid);
}

/// What holds a project for another repository than the approved one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Hold {
    Link,
    Access,
}

/// The project that `acme/other`, whose ID is 2, holds.
async fn held(world: &World, org: &TestOrg, name: &str, hold: Hold) -> TestProject {
    let project = world.project(org, name).await;
    match hold {
        Hold::Link => link(world, &project, 2, "acme/other"),
        Hold::Access => world.give_access(&project, 2, "acme/other"),
    }
    project
}

fn wanted(repository: &str, ids: Option<(u64, u64)>, has_facts: bool) -> SetupWanted {
    SetupWanted {
        repository: url(repository),
        repository_id: ids.map(|(id, _)| id.try_into().unwrap()),
        owner_id: ids.map(|(_, owner)| owner.try_into().unwrap()),
        default_branch: has_facts.then(|| "main".parse().unwrap()),
        directory: has_facts.then(|| "services/gateway".parse().unwrap()),
        push: has_facts.then_some(true),
    }
}

type Approval = (
    &'static str,
    Hold,
    bool,
    Value,
    &'static str,
    Option<(u64, u64)>,
);

/// What holds a project, whether it has a setup, and which repository a person approves for it, with
/// the IDs that anyone knows.
fn approvals() -> Vec<Approval> {
    vec![
        (
            "a link beside a public one",
            Hold::Link,
            false,
            full(WIDGETS, 1),
            WIDGETS,
            Some((1, OWNER)),
        ),
        (
            "an access beside a public one",
            Hold::Access,
            false,
            full(WIDGETS, 1),
            WIDGETS,
            Some((1, OWNER)),
        ),
        (
            "a link beside a private one",
            Hold::Link,
            true,
            full(SECRET, 3),
            SECRET,
            Some((3, OWNER)),
        ),
        (
            "an access beside a private one",
            Hold::Access,
            true,
            full(SECRET, 3),
            SECRET,
            Some((3, OWNER)),
        ),
        (
            "a link beside one that nobody knows",
            Hold::Link,
            false,
            proposal(&[origin(SECRET)]),
            SECRET,
            None,
        ),
        (
            "an access beside one that nobody knows",
            Hold::Access,
            true,
            proposal(&[origin(SECRET)]),
            SECRET,
            None,
        ),
        (
            "a link while GitHub fails",
            Hold::Link,
            true,
            full(BROKEN, 4),
            BROKEN,
            Some((4, OWNER)),
        ),
        (
            "an access while GitHub fails",
            Hold::Access,
            false,
            full(BROKEN, 4),
            BROKEN,
            Some((4, OWNER)),
        ),
        (
            "a link beside another host",
            Hold::Link,
            true,
            // What the CLI says of an ID counts on the server's GitHub alone
            full(ELSEWHERE, 2),
            ELSEWHERE,
            None,
        ),
        (
            "an access beside another host",
            Hold::Access,
            false,
            full(ELSEWHERE, 2),
            ELSEWHERE,
            None,
        ),
    ]
}

// Kills an approval that takes a project from the repository that holds it, one that is refused for
// that, a setup that names another repository than the one that holds the project, and a repository
// that waits and that nobody can offer later.
#[tokio::test]
async fn another_repository_keeps_its_project_and_the_approved_one_waits() {
    let world = world(&[
        ("acme/widgets", shown(1, "acme/widgets")),
        ("acme/broken", (500, json!({}))),
    ])
    .await;
    let org = world.org("Ada Org").await;
    for (name, hold, has_setup, proposal, repository, ids) in approvals() {
        let project = held(&world, &org, name, hold).await;
        let project_id = world.project_id(&project);
        let kept = has_setup.then(|| {
            let kept = QueryProjectSetup {
                default_branch: Some("trunk".parse().unwrap()),
                directory: Some("other".parse().unwrap()),
                push: Some(false),
                wanted: Some(StoredJson(wanted(
                    "https://github.com/acme/before",
                    None,
                    false,
                ))),
                approved: at(NOW - DAY),
                modified: at(NOW - DAY),
                ..setup_row(&world, project_id, OTHER, Some(2))
            };
            kept.replace(&mut world.harness.server.db_conn()).unwrap();
            kept
        });
        let has_facts = proposal.get("agent").is_some();

        let same = set_up(&world, &proposal, &existing(repository, &project)).await;
        assert_eq!(same.id, project_id, "{name}");
        let accesses = (hold == Hold::Access).then(|| (2, "acme/other".to_owned()));
        assert_eq!(access_of(&world, project_id), accesses, "{name}");
        let row = setup_of(&world, project_id);
        let kept = kept.unwrap_or_else(|| setup_row(&world, project_id, OTHER, Some(2)));
        assert_eq!(
            row,
            QueryProjectSetup {
                agent: has_facts.then(|| "claude-code".parse().unwrap()),
                grant_id: row.grant_id,
                wanted: Some(StoredJson(wanted(repository, ids, has_facts))),
                approved: at(NOW),
                modified: at(NOW),
                ..kept
            },
            "{name}"
        );
        assert!(row.grant_id.is_some(), "{name}");

        assert_later_approvals(&world, &project, &row).await;
    }
}

// Kills the ID that the caller claims for a public repository and that wins over GitHub's own.
#[tokio::test]
async fn github_knows_the_id_of_a_repository_that_waits() {
    let world = world(&[("acme/widgets", shown(1, "acme/widgets"))]).await;
    let org = world.org("Ada Org").await;
    // The ID of the repository that holds the project, and one of nothing
    for claim in [2, 666] {
        let project = held(&world, &org, &format!("Held {claim}"), Hold::Access).await;
        set_up(&world, &full(WIDGETS, claim), &existing(WIDGETS, &project)).await;
        let id = world.project_id(&project);
        assert_eq!(access_of(&world, id), Some((2, "acme/other".to_owned())));
        let StoredJson(wanted) = setup_of(&world, id).wanted.unwrap();
        assert_eq!(wanted.repository, url(WIDGETS), "{claim}");
        assert_eq!(wanted.repository_id, Some(1.try_into().unwrap()), "{claim}");
    }
}

/// Check what each later approval does to `row`, the setup of a project that `acme/other` holds while
/// another repository waits.
async fn assert_later_approvals(world: &World, project: &TestProject, row: &QueryProjectSetup) {
    let project_id = row.project_id;
    // An approval with no repository says nothing of the one that waits
    let bare = without(existing(WIDGETS, project), "repository");
    set_up(world, &proposal(&[]), &bare).await;
    assert_eq!(setup_of(world, project_id).wanted, row.wanted);
    assert_eq!(setup_of(world, project_id).repository_url, Some(url(OTHER)),);
    // A later one takes its place
    set_up(
        world,
        &proposal(&[origin("https://git.example.com/acme/later")]),
        &existing("https://git.example.com/acme/later", project),
    )
    .await;
    assert_eq!(
        setup_of(world, project_id).wanted,
        Some(StoredJson(wanted(
            "https://git.example.com/acme/later",
            None,
            false
        ))),
    );
    // And one from the repository that holds the project ends the wait
    set_up(world, &full(OTHER, 2), &existing(OTHER, project)).await;
    let row = setup_of(world, project_id);
    assert_eq!(row.wanted, None);
    assert_eq!(row.default_branch, Some("main".parse().unwrap()));
    assert_eq!(
        access_of(world, project_id),
        Some((2, "acme/other".to_owned())),
    );

    // Each repository finds the project only while it holds it
    for (repository, is_found) in [(claimed(OTHER, 2), true), (origin(WIDGETS), false)] {
        let options = world.options(&proposal(&[repository])).await;
        let mut slugs = options["projects"]
            .as_array()
            .unwrap()
            .iter()
            .map(|project| &project["slug"]);
        assert_eq!(slugs.any(|slug| *slug == json!(project.slug)), is_found);
    }
}

/// A setup of `repository`, which says nothing more than its ID and was approved at [`NOW`].
fn setup_row(
    world: &World,
    project_id: ProjectId,
    repository: &str,
    repository_id: Option<u64>,
) -> QueryProjectSetup {
    QueryProjectSetup {
        project_id,
        repository: Some(url(repository).key()),
        repository_url: Some(url(repository)),
        repository_id: repository_id.map(|id| id.try_into().unwrap()),
        default_branch: None,
        directory: None,
        push: None,
        agent: None,
        user_id: world.user_id(&world.ada),
        grant_id: None,
        wanted: None,
        install_requested: None,
        installed: None,
        approved: at(NOW),
        progress: SetupProgress::start(at(NOW)),
        modified: at(NOW),
    }
}

// Kills a project that a removed access still holds, and a name that the project does not have.
#[tokio::test]
async fn a_removed_access_holds_nothing() {
    let world = world(&[("acme/broken", (500, json!({})))]).await;
    let org = world.org("Ada Org").await;
    for (name, proposal, repository) in [
        ("Hidden", proposal(&[origin(SECRET)]), SECRET),
        ("Unanswered", full(BROKEN, 4), BROKEN),
        ("Elsewhere", full(ELSEWHERE, 2), ELSEWHERE),
    ] {
        let project = held(&world, &org, name, Hold::Access).await;
        let project_id = world.project_id(&project);
        QueryProjectSetup {
            install_requested: Some(at(NOW)),
            installed: Some(at(NOW)),
            ..setup_row(&world, project_id, OTHER, Some(2))
        }
        .replace(&mut world.harness.server.db_conn())
        .unwrap();
        diesel::update(schema::ci_access::table)
            .set((
                schema::ci_access::ended.eq(Some(world.now())),
                schema::ci_access::end_reason.eq(Some(CiAccessEnd::Removed)),
            ))
            .execute(&mut world.harness.server.db_conn())
            .unwrap();
        world.harness.advance(1);

        let choice = existing(repository, &project);
        if repository == BROKEN {
            set_up_with_unsaid_key(&world, &proposal, &choice).await;
        } else {
            set_up(&world, &proposal, &choice).await;
        }
        assert_eq!(access_of(&world, project_id), None);
        let row = setup_of(&world, project_id);
        assert_eq!(row.repository_url, Some(url(repository)));
        assert_eq!(row.repository, Some(url(repository).key()));
        assert_eq!(row.wanted, None);
        // What GitHub said of the app was of the other repository
        assert_eq!((row.install_requested, row.installed), (None, None));
        let options = world.options(&proposal).await;
        assert_eq!(options["projects"][0]["slug"], json!(project.slug));
        assert_eq!(options["projects"][0]["repository"], repository);
    }
}

// Kills an approval that starts the setup of its own repository again, that leaves it closed or
// refused, or that goes on with the setup of an earlier repository of the same name. The access that
// the approval gives ends the one that tells the two apart.
#[tokio::test]
async fn a_later_approval_goes_on_with_the_setup_of_its_own_repository() {
    let world = world(&[]).await;
    let org = world.org("Ada Org").await;
    for (name, id, goes_on) in [("Same", 3, true), ("Made again", 7, false)] {
        let choice = new(SECRET, &org, name, "public");
        let project = set_up(&world, &full(SECRET, 3), &choice).await;
        let row = setup_of(&world, project.id);
        assert_eq!(row.progress, SetupProgress::start(world.now()), "{name}");
        let far = seed_setup_progress(
            &world.harness.server,
            &TestProject {
                uuid: project.uuid,
                name: project.name.clone(),
                slug: project.slug.clone(),
            },
            &world.ada,
            at(NOW - DAY),
        );
        QueryProjectSetup {
            progress: far.clone(),
            ..row
        }
        .replace(&mut world.harness.server.db_conn())
        .unwrap();
        // An access that holds the project would make another repository wait
        world.harness.advance(1);
        diesel::update(schema::ci_access::table)
            .set((
                schema::ci_access::ended.eq(Some(world.now())),
                schema::ci_access::end_reason.eq(Some(CiAccessEnd::Removed)),
            ))
            .execute(&mut world.harness.server.db_conn())
            .unwrap();

        let again = json!({ "repository": SECRET, "project": project.uuid });
        set_up(&world, &full(SECRET, id), &again).await;

        let access = Some((id, "acme/secret".to_owned()));
        assert_eq!(access_of(&world, project.id), access, "{name}");
        let after = setup_of(&world, project.id);
        assert_eq!(after.approved, world.now(), "{name}");
        let expected = if goes_on {
            SetupProgress {
                refusal: None,
                closed: None,
                closed_by: None,
                ..far
            }
        } else {
            SetupProgress::start(world.now())
        };
        assert_eq!(after.progress, expected, "{name}");
    }
}

// The checkout has the old git remote of a repository, whose new name a row has. Kills an approval that
// puts the old name back because the GitHub CLI said the ID, so that a fresh clone finds no project, and
// one that gives the new name to another repository.
#[tokio::test]
async fn an_approval_by_the_old_name_and_the_id_keeps_the_new_name() {
    // Nobody can see one of them, and GitHub fails for the other, so only its approval names it
    let world = world(&[("acme/broken", (500, json!({})))]).await;
    let org = world.org("Ada Org").await;
    let renamed = "https://github.com/acme/renamed";
    for (name, repository, id, keeps_name) in [
        ("Same", SECRET, 3, true),
        ("Made again", SECRET, 7, false),
        ("Same with no access", BROKEN, 3, true),
        ("Made again with no access", BROKEN, 7, false),
    ] {
        let project = world.project(&org, name).await;
        let project_id = world.project_id(&project);
        QueryProjectSetup {
            repository_url: Some(url(renamed)),
            ..setup_row(&world, project_id, repository, Some(3))
        }
        .replace(&mut world.harness.server.db_conn())
        .unwrap();
        let newest = if keeps_name { renamed } else { repository };
        // The first approval gives the access, whose name is the old one
        for approval in ["first", "second"] {
            let case = format!("{name} {approval}");
            let (proposal, choice) = (full(repository, id), existing(repository, &project));
            if repository == BROKEN {
                set_up_with_unsaid_key(&world, &proposal, &choice).await;
            } else {
                set_up(&world, &proposal, &choice).await;
            }
            let row = setup_of(&world, project_id);
            assert_eq!(row.repository, Some(url(repository).key()), "{case}");
            assert_eq!(row.repository_url, Some(url(newest)), "{case}");
            assert_eq!(row.repository_id, Some(id.try_into().unwrap()), "{case}");
            assert_eq!(row.wanted, None, "{case}");
        }
        let options = world.options(&proposal(&[origin(renamed)])).await;
        let found = options["projects"].as_array().unwrap().len();
        assert_eq!(found, usize::from(keeps_name), "{name}");
        world.delete(&project);
    }
}

// A repository got its old name back, which GitHub says at the approval, about a public one to anyone and
// about a private one to the GitHub App. Kills a setup that keeps the name that a row had in between.
#[tokio::test]
async fn a_repository_that_got_its_old_name_back_shows_it_at_once() {
    let public = github(&[("acme/secret", shown(3, "acme/secret"))]).await;
    let private = github_of_app("secret").await;
    for (case, github, is_linked) in [("public", public, false), ("private", private, true)] {
        let options = TestServerOptions {
            github_app: is_linked.then(|| Arc::new(app(github.base()))),
            ..TestServerOptions::default()
        };
        let world = World::with_github(github, options).await;
        let org = world.org("Ada Org").await;
        let project = world.project(&org, "Widgets").await;
        let project_id = world.project_id(&project);
        if is_linked {
            link(&world, &project, 3, "acme/renamed");
        }
        for by in [proposal(&[origin(SECRET)]), full(SECRET, 3)] {
            QueryProjectSetup {
                repository_url: Some(url("https://github.com/acme/renamed")),
                ..setup_row(&world, project_id, SECRET, Some(3))
            }
            .replace(&mut world.harness.server.db_conn())
            .unwrap();
            // Only the GitHub App knows the name of today, which no option asks for the steps
            let uuid = world.propose(&by).await;
            let code = approve(&world, uuid, &existing(SECRET, &project)).await;
            redeem(&world, &code).await;
            let row = setup_of(&world, project_id);
            assert_eq!(row.repository_url, Some(url(SECRET)), "{case}: {by}");
            assert_eq!(
                row.repository_id,
                Some(3.try_into().unwrap()),
                "{case}: {by}"
            );
        }
    }
}

// Nobody knew the ID of the repository at its first approval, and GitHub answers the old name of the git
// remote with the new one. Kills an approval that takes the two for different repositories and starts the
// setup again, and one that goes on with the setup of another repository.
#[tokio::test]
async fn an_approval_by_the_same_name_goes_on_with_a_setup_that_has_no_id() {
    let renamed = "https://github.com/acme/new";
    let world = world(&[
        ("acme/old", shown(5, "acme/new")),
        ("acme/new", shown(5, "acme/new")),
        ("acme/widgets", shown(1, "acme/widgets")),
    ])
    .await;
    let org = world.org("Ada Org").await;
    let old = "https://github.com/acme/old";
    let progress = SetupProgress {
        baseline: Some(at(NOW)),
        ..SetupProgress::start(at(NOW))
    };
    world.harness.advance(1);
    for (name, approved, newest, goes_on) in [
        ("Old name", old, renamed, true),
        // Nothing tells that it is the same repository
        ("New name", renamed, renamed, false),
        ("Another one", WIDGETS, WIDGETS, false),
    ] {
        let project = world.project(&org, name).await;
        let project_id = world.project_id(&project);
        QueryProjectSetup {
            install_requested: Some(at(NOW)),
            progress: progress.clone(),
            ..setup_row(&world, project_id, old, None)
        }
        .replace(&mut world.harness.server.db_conn())
        .unwrap();
        let by_name = proposal(&[origin(approved)]);
        set_up(&world, &by_name, &existing(approved, &project)).await;
        let row = setup_of(&world, project_id);
        assert_eq!(row.repository, Some(url(approved).key()), "{approved}");
        assert_eq!(row.repository_url, Some(url(newest)), "{approved}");
        assert!(row.repository_id.is_some(), "{approved}");
        assert_eq!(row.install_requested.is_some(), goes_on, "{approved}");
        let expected = if goes_on {
            progress.clone()
        } else {
            SetupProgress::start(world.now())
        };
        assert_eq!(row.progress, expected, "{approved}");
    }
}

// GitHub gave a private repository a new name, which the GitHub App tells the first approval by the old
// git remote. Some approvals have the ID from the GitHub CLI. Kills an approval that stores the name of
// the answer as the approved one, so that the next one finds no project, waits for its own repository,
// and starts the setup again.
#[tokio::test]
async fn each_approval_by_the_old_name_goes_on_with_the_setup() {
    for knows_id in [
        [false, false, false],
        [true, false, false],
        [false, true, false],
    ] {
        let github = github_of_app("renamed").await;
        let options = TestServerOptions {
            github_app: Some(Arc::new(app(github.base()))),
            ..TestServerOptions::default()
        };
        let world = World::with_github(github, options).await;
        let org = world.org("Ada Org").await;
        let project = world.project(&org, "Widgets").await;
        let project_id = world.project_id(&project);
        link(&world, &project, 3, "acme/secret");
        let baseline = SetupProgress {
            baseline: Some(at(NOW)),
            ..SetupProgress::start(at(NOW))
        };
        QueryProjectSetup {
            progress: baseline.clone(),
            ..setup_row(&world, project_id, SECRET, Some(3))
        }
        .replace(&mut world.harness.server.db_conn())
        .unwrap();

        for (approval, knows_id) in knows_id.into_iter().enumerate() {
            let case = format!("{approval} {knows_id}");
            world.harness.advance(1);
            let proposal = if knows_id {
                full(SECRET, 3)
            } else {
                proposal(&[origin(SECRET)])
            };
            let options = world.options(&proposal).await;
            assert_eq!(options["projects"][0]["slug"], "widgets", "{case}");
            set_up(&world, &proposal, &existing(SECRET, &project)).await;
            let row = setup_of(&world, project_id);
            assert_eq!(row.approved, world.now(), "{case}");
            assert_eq!(row.wanted, None, "{case}");
            assert_eq!(row.repository, Some(url(SECRET).key()), "{case}");
            let renamed = url("https://github.com/acme/renamed");
            assert_eq!(row.repository_url, Some(renamed), "{case}");
            assert_eq!(row.repository_id, Some(3.try_into().unwrap()), "{case}");
            assert_eq!(row.progress, baseline, "{case}");
        }
    }
}

/// What shows the server the new name of a repository.
#[derive(Debug, Clone, Copy)]
enum Shows {
    /// The token that the GitHub App gets for the link.
    Mint,
    Job,
}

/// GitHub gives `acme/secret`, whose ID is 3, the name `acme/renamed`.
fn rename(world: &World, project: ProjectId, shows: Shows) {
    let context = world.harness.server.context();
    let actions = &context.github_actions;
    let conn = &mut world.harness.server.db_conn();
    match shows {
        Shows::Mint => {
            let link = QueryLinkedRepository::get(conn, project).unwrap().unwrap();
            let renamed = "acme/renamed".parse().unwrap();
            assert!(
                link.write_full_name(conn, actions.host(), &renamed)
                    .unwrap()
            );
        },
        Shows::Job => {
            // An access takes the new name of its repository once a job has used it
            for name in ["acme/secret", "acme/renamed"] {
                let job = GitHubActionsClaims {
                    repository_id: 3.try_into().unwrap(),
                    owner_id: OWNER.try_into().unwrap(),
                    repository: name.parse().unwrap(),
                    event_name: "push".parse().unwrap(),
                    git_ref: "refs/heads/main".parse().unwrap(),
                };
                QueryCiAccess::exchange(
                    conn,
                    actions.host(),
                    project,
                    actions.issuer(),
                    &job,
                    &CiToken::generate(),
                    world.now(),
                )
                .unwrap()
                .unwrap();
            }
        },
    }
}

// A private repository was renamed on GitHub, and the checkout has the old git remote and no GitHub CLI
// that says the ID, or has one. Kills an approval that starts the setup again, that takes the new name
// from it, or that lets the project wait for its own repository, and one that does so only the next
// time.
#[tokio::test]
async fn an_approval_by_the_old_name_goes_on_after_a_rename() {
    for shows in [Shows::Mint, Shows::Job] {
        let world = world(&[]).await;
        let org = world.org("Ada Org").await;
        let project = world.project(&org, "Widgets").await;
        let project_id = world.project_id(&project);
        match shows {
            Shows::Mint => link(&world, &project, 3, "acme/secret"),
            Shows::Job => world.give_access(&project, 3, "acme/secret"),
        }
        let (by_name, choice) = (proposal(&[origin(SECRET)]), existing(SECRET, &project));
        set_up(&world, &by_name, &choice).await;
        let far = seed_setup_progress(&world.harness.server, &project, &world.ada, at(NOW));
        QueryProjectSetup {
            progress: far.clone(),
            ..setup_of(&world, project_id)
        }
        .replace(&mut world.harness.server.db_conn())
        .unwrap();
        rename(&world, project_id, shows);

        for (approval, by) in [&by_name, &full(SECRET, 3), &by_name].iter().enumerate() {
            let case = format!("{shows:?} {approval}");
            world.harness.advance(1);
            let fresh = proposal(&[origin("https://github.com/acme/renamed")]);
            for checkout in [by, &fresh] {
                let options = world.options(checkout).await;
                assert_eq!(options["projects"][0]["slug"], "widgets", "{case}");
            }
            set_up(&world, by, &choice).await;
            let row = setup_of(&world, project_id);
            assert_eq!(row.approved, world.now(), "{case}");
            assert_eq!(row.wanted, None, "{case}");
            assert_eq!(row.repository, Some(url(SECRET).key()), "{case}");
            let renamed = Some(url("https://github.com/acme/renamed"));
            assert_eq!(row.repository_url, renamed, "{case}");
            assert_eq!(row.repository_id, Some(3.try_into().unwrap()), "{case}");
            let went_on = SetupProgress {
                refusal: None,
                closed: None,
                closed_by: None,
                ..far.clone()
            };
            assert_eq!(row.progress, went_on, "{case}");
        }
    }
}

// Kills a checkout with no remote that takes the repository from a setup, and one whose facts are
// lost.
#[tokio::test]
async fn a_checkout_with_no_remote_says_nothing_of_the_repository() {
    let world = world(&[]).await;
    let org = world.org("Ada Org").await;
    let mut proposal = proposal(&[]);
    proposal["directory"] = json!("bench");
    proposal["default_branch"] = json!("main");
    let project = world.project(&org, "Widgets").await;
    let project_id = world.project_id(&project);
    let row = QueryProjectSetup {
        push: Some(false),
        directory: Some("services/gateway".parse().unwrap()),
        ..setup_row(&world, project_id, WIDGETS, None)
    };
    row.replace(&mut world.harness.server.db_conn()).unwrap();
    world.harness.advance(1);
    let choice = json!({ "project": project.uuid });
    set_up(&world, &proposal, &choice).await;
    let after = setup_of(&world, project_id);
    let approved = QueryProjectSetup {
        grant_id: after.grant_id,
        approved: at(NOW + 1),
        modified: at(NOW + 1),
        ..row
    };
    assert_eq!(after, approved);

    // A project with no setup has the repository that holds it, and nothing that the checkout says
    for hold in [Hold::Link, Hold::Access] {
        let project = held(&world, &org, &format!("Held {hold:?}"), hold).await;
        let project_id = world.project_id(&project);
        set_up(&world, &proposal, &json!({ "project": project.uuid })).await;
        let row = setup_of(&world, project_id);
        assert!(row.grant_id.is_some(), "{hold:?}");
        let expected = QueryProjectSetup {
            grant_id: row.grant_id,
            approved: at(NOW + 1),
            progress: SetupProgress::start(at(NOW + 1)),
            modified: at(NOW + 1),
            ..setup_row(&world, project_id, OTHER, Some(2))
        };
        assert_eq!(row, expected, "{hold:?}");
    }

    let choice = without(new("", &org, "bare", "private"), "repository");
    let choice = with(choice, "visibility", json!("public"));
    let made = set_up(&world, &proposal, &choice).await;
    assert_eq!(made.url, None);
    let row = setup_of(&world, made.id);
    assert_eq!(row.repository, None);
    assert_eq!(row.repository_url, None);
    assert_eq!(row.directory, Some("bench".parse().unwrap()));
    assert_eq!(row.default_branch, Some("main".parse().unwrap()));
    assert_eq!(row.push, None);
}

// Kills an access that the IDs of the GitHub CLI give while GitHub does not answer, a setup that
// fails for that or forgets the ID that somebody knew, and an access to a repository that somebody else
// owns now.
#[tokio::test]
async fn a_setup_without_ci_access_is_a_setup() {
    let repositories = [
        ("acme/broken", (500, json!({}))),
        ("acme/old", shown(5, "hubot/new")),
        ("hubot/new", shown(5, "hubot/new")),
    ];
    let world = world(&repositories).await;
    let org = world.org("Ada Org").await;
    for (name, proposal, repository, id, access) in [
        (
            "GitHub fails",
            full("https://github.com/acme/broken", 4),
            "https://github.com/acme/broken",
            Some(4),
            None,
        ),
        (
            "the old name",
            full("https://github.com/acme/old", 5),
            "https://github.com/acme/old",
            Some(5),
            None,
        ),
        (
            "the new name",
            full("https://github.com/acme/old", 5),
            "https://github.com/hubot/new",
            Some(5),
            Some("hubot/new"),
        ),
        (
            "a private one that the CLI knows",
            full(SECRET, 3),
            SECRET,
            Some(3),
            Some("acme/secret"),
        ),
        (
            "a private one that nobody knows",
            proposal(&[origin(SECRET)]),
            SECRET,
            None,
            None,
        ),
        // What the CLI says of an ID counts on the server's GitHub alone
        ("another host", full(ELSEWHERE, 1), ELSEWHERE, None, None),
    ] {
        let choice = new(repository, &org, name, "public");
        let project = if repository == BROKEN {
            set_up_with_unsaid_key(&world, &proposal, &choice).await
        } else {
            set_up(&world, &proposal, &choice).await
        };
        let access = id.zip(access.map(ToOwned::to_owned));
        assert_eq!(access_of(&world, project.id), access, "{name}");
        let row = setup_of(&world, project.id);
        assert_eq!(row.repository_id.map(u64::from), id, "{name}");
        assert_eq!(row.repository_url, Some(url(repository)), "{name}");
        let has_facts = proposal.get("agent").is_some();
        // The GitHub CLI followed the same redirect, so its word is for the new name too
        assert_eq!(row.push, has_facts.then_some(true), "{name}");
        // The old name leads anyone to the public repository of its new owner
        let is_public = name.starts_with("the ");
        assert_eq!(project.url.is_some(), is_public, "{name}");
    }

    // A server that cannot read GitHub's keys gives no access at all
    let answers = HashMap::from([(
        "/repos/acme/widgets".to_owned(),
        (200, shown(1, "acme/widgets").1.to_string()),
    )]);
    let github = GitHubByPath::start(answers).await;
    let world = World::with_github(github, TestServerOptions::default()).await;
    let org = world.org("Ada Org").await;
    let choice = new(WIDGETS, &org, WIDGETS_NAME, "public");
    let project = set_up(&world, &full(WIDGETS, 1), &choice).await;
    assert_eq!(access_of(&world, project.id), None);
    assert_eq!(
        setup_of(&world, project.id).repository_url,
        Some(url(WIDGETS))
    );
    // Nor does one whose console has no address of its own
    let options = TestServerOptions {
        console_url: Some("http://localhost:3000".parse().unwrap()),
        ..TestServerOptions::default()
    };
    let github = github_of_widgets().await;
    let world = World::with_github(github, options).await;
    let org = world.org("Ada Org").await;
    let choice = new(WIDGETS, &org, WIDGETS_NAME, "public");
    let project = set_up(&world, &full(WIDGETS, 1), &choice).await;
    assert_eq!(access_of(&world, project.id), None);
    assert_eq!(project.url.unwrap().as_ref(), WIDGETS);
}

// GitHub does not answer, so nothing but the project's rows and the claim tells the name. Kills an
// approval by the old name of a git remote that takes the place of the one that the app gave the link,
// and a link that the app has lost whose old name wins over the approved one.
#[tokio::test]
async fn an_approval_has_the_name_that_the_app_gave_the_link() {
    let world = world(&[("acme/broken", (500, json!({})))]).await;
    let org = world.org("Ada Org").await;
    for (status, expected) in [
        (LinkedRepositoryStatus::Connected, "acme/linked"),
        (LinkedRepositoryStatus::Disconnected, "acme/broken"),
    ] {
        let project = world.project(&org, &format!("{status:?}")).await;
        link(&world, &project, 4, "acme/linked");
        diesel::update(schema::linked_repository::table)
            .set(schema::linked_repository::status.eq(status))
            .execute(&mut world.harness.server.db_conn())
            .unwrap();
        set_up_with_unsaid_key(&world, &full(BROKEN, 4), &existing(BROKEN, &project)).await;
        let row = setup_of(&world, world.project_id(&project));
        let expected = url(&format!("https://github.com/{expected}"));
        assert_eq!(row.repository, Some(url(BROKEN).key()), "{status:?}");
        assert_eq!(row.repository_url, Some(expected), "{status:?}");
        assert_eq!(row.repository_id, Some(4.try_into().unwrap()));
        assert_eq!(row.wanted, None, "{status:?}");
    }
}

// The link has the name that its repository had when the server last asked the GitHub App. Kills a page
// that says nothing of the CI access that an approval gives to a repository which was renamed since.
#[tokio::test]
async fn the_options_say_that_a_renamed_repository_gets_ci_access() {
    for (linked, newest, is_given) in [
        ("acme/old", "secret", true),
        // The checkout has an old name, which looks the same to a server that does not ask the app
        ("acme/renamed", "renamed", false),
    ] {
        let github = github_of_app(newest).await;
        let options = TestServerOptions {
            github_app: Some(Arc::new(app(github.base()))),
            ..TestServerOptions::default()
        };
        let world = World::with_github(github, options).await;
        let org = world.org("Ada Org").await;
        let project = world.project(&org, "Widgets").await;
        link(&world, &project, 3, linked);

        let proposal = full(SECRET, 3);
        let options = world.options(&proposal).await;
        let said = &options["projects"][0]["ci_repositories"];
        assert_eq!(*said, json!([SECRET]), "{linked}");
        let choice = existing(SECRET, &project);
        let project = if is_given {
            set_up(&world, &proposal, &choice).await
        } else {
            set_up_with_unsaid_key(&world, &proposal, &choice).await
        };
        let access = is_given.then(|| (3, "acme/secret".to_owned()));
        assert_eq!(access_of(&world, project.id), access, "{linked}");
    }
}

/// What a project has before an approval.
#[derive(Debug, Clone, Copy)]
enum Before {
    New,
    Nothing,
    /// A link to the private repository.
    Linked,
    LinkedToOther,
    /// A link to the private repository, which the app has lost.
    Lost,
    OtherAccess,
}

// Kills a page that says of an approval that it gives CI access and is wrong, in either direction: on a
// server that gives none, for a repository that another one keeps out, and for the second repository of
// a checkout that only the project's own link knows.
#[tokio::test]
async fn the_options_say_what_each_approval_gives() {
    const WIDGETS_ID: u64 = 1;
    const SECRET_ID: u64 = 3;
    let everything = async |has_keys: bool| {
        let (status, body) = shown(WIDGETS_ID, "acme/widgets");
        let mut answers = app_answers("secret");
        answers.insert("/repos/acme/widgets".to_owned(), (status, body.to_string()));
        if !has_keys {
            answers.remove("/.well-known/jwks");
        }
        GitHubByPath::start(answers).await
    };
    for (server, has_keys, has_app, console) in [
        ("whole", true, true, CONSOLE_URL),
        ("no app", true, false, CONSOLE_URL),
        ("no keys", false, true, CONSOLE_URL),
        ("local", true, true, "http://localhost:3000"),
    ] {
        let github = everything(has_keys).await;
        let options = TestServerOptions {
            github_app: has_app.then(|| Arc::new(app(github.base()))),
            console_url: Some(console.parse().unwrap()),
            ..TestServerOptions::default()
        };
        let world = World::with_github(github, options).await;
        let org = world.org("Ada Org").await;
        let gives = has_keys && console == CONSOLE_URL;
        for (before, widgets, secret) in [
            (Before::New, true, false),
            (Before::Nothing, true, false),
            (Before::Linked, false, has_app),
            (Before::LinkedToOther, false, false),
            (Before::Lost, false, false),
            (Before::OtherAccess, false, false),
        ] {
            for (chosen, id, expected) in
                [(WIDGETS, WIDGETS_ID, widgets), (SECRET, SECRET_ID, secret)]
            {
                let case = format!("{server} {before:?} {chosen}");
                let proposal = proposal(&[origin(WIDGETS), origin(SECRET)]);
                let (proposal, project, choice) = if matches!(before, Before::New) {
                    (
                        proposal,
                        None,
                        new(chosen, &org, &format!("New {id}"), "public"),
                    )
                } else {
                    let project = world.project(&org, &format!("{before:?} {id}")).await;
                    match before {
                        Before::New | Before::Nothing => {},
                        Before::Linked | Before::Lost => {
                            link(&world, &project, SECRET_ID, "acme/secret");
                        },
                        Before::LinkedToOther => link(&world, &project, 8, "acme/other"),
                        Before::OtherAccess => world.give_access(&project, 8, "acme/other"),
                    }
                    if matches!(before, Before::Lost) {
                        diesel::update(schema::linked_repository::table.filter(
                            schema::linked_repository::project_id.eq(world.project_id(&project)),
                        ))
                        .set(
                            schema::linked_repository::status
                                .eq(LinkedRepositoryStatus::Disconnected),
                        )
                        .execute(&mut world.harness.server.db_conn())
                        .unwrap();
                    }
                    let slug = json!(project.slug.to_string());
                    let choice = existing(chosen, &project);
                    (with(proposal, "project", slug), Some(project), choice)
                };

                let options = world.options(&proposal).await;
                let is_said = if let Some(project) = &project {
                    let projects = options["projects"].as_array().unwrap();
                    let listed = projects
                        .iter()
                        .find(|listed| listed["uuid"] == json!(project.uuid));
                    let repositories = listed.unwrap()["ci_repositories"].as_array().unwrap();
                    repositories.contains(&json!(chosen))
                } else {
                    let repositories = options["repositories"].as_array().unwrap();
                    let listed = repositories
                        .iter()
                        .find(|listed| listed["repository"] == chosen);
                    listed.unwrap()["ci"] == true
                };
                let project = set_up(&world, &proposal, &choice).await;
                let access = access_of(&world, project.id);
                let is_given = access.is_some_and(|(repository_id, _)| repository_id == id);
                assert_eq!(is_said, is_given, "{case}");
                assert_eq!(is_given, expected && gives, "{case}");
            }
        }
    }
}

// Kills steps that the page with the code says before anything was chosen, those of a choice that is
// gone since, and those of a project that the exchange would refuse.
#[tokio::test]
async fn no_steps_are_said_of_a_choice_that_is_not_there() {
    let world = world(&[("acme/widgets", shown(1, "acme/widgets"))]).await;
    let org = world.org("Ada Org").await;
    let widgets = proposal(&[origin(WIDGETS)]);
    let options = async |uuid| json(world.view(uuid, &world.ada).await).await;

    // The project is deleted after its approval, and the page selects a new one
    let gone = world.project(&org, "Gone").await;
    let uuid = world.propose(&widgets).await;
    assert_eq!(options(uuid).await["next"], Value::Null);
    approve(&world, uuid, &existing(WIDGETS, &gone)).await;
    let steps = ["baseline", "pull_request", "checked"];
    assert_eq!(options(uuid).await["next"]["steps"], json!(steps));
    world.delete(&gone);
    let after = options(uuid).await;
    assert_eq!(after["next"], Value::Null, "{after}");
    assert_eq!(after["selected"]["name"], WIDGETS_NAME);

    // Another request has made the project since, and with another visibility
    let org = world.org("Licensed Org").await;
    let server = &world.harness.server;
    server.store_license(&org, &server.sign_license(&org));
    let first = world.propose(&widgets).await;
    let second = world.propose(&widgets).await;
    let choice = |visibility| new(WIDGETS, &org, WIDGETS_NAME, visibility);
    approve(&world, second, &choice("private")).await;
    assert_ne!(options(second).await["next"], Value::Null);
    redeem(&world, &approve(&world, first, &choice("public")).await).await;
    let refused = options(second).await;
    assert_eq!(refused["next"], Value::Null, "{refused}");
    assert_eq!(refused["selected"]["visibility"], "private");
}

/// What a project has before an approval that gives no CI access.
#[derive(Debug, Clone, Copy)]
enum Own {
    New,
    Nothing,
    /// An access of the private repository, which works.
    Access,
    /// The same, which a person removed.
    Removed,
    /// The same, with a key of its setup that CI uses in its place.
    RemovedWithKey,
    /// The access of another repository.
    Held,
    /// A link to the private repository.
    Linked,
    /// A link to the public repository, which waits for a suspended GitHub App.
    Suspended,
    /// A setup for a repository on GitLab.
    Elsewhere,
}

// Kills a key that the page with the code names and that nobody has to make, and a step that changes
// once the code is used: for a project that has CI access or had one, for the second repository of a
// checkout, for one on another host, and for a checkout with no git remote.
#[tokio::test]
async fn the_steps_after_an_approval_are_those_of_its_setup() {
    const GITLAB: &str = "https://gitlab.com/acme/widgets";
    const LINK: &[&str] = &["repository_linked"];
    const KEY_LINK: &[&str] = &["key", "repository_linked"];
    const CI_LINK: &[&str] = &["ci_access", "repository_linked"];
    for (has_app, console) in [
        (true, CONSOLE_URL),
        (false, CONSOLE_URL),
        (true, "http://localhost:3000"),
    ] {
        let (status, body) = shown(1, "acme/widgets");
        let mut answers = app_answers("secret");
        answers.insert("/repos/acme/widgets".to_owned(), (status, body.to_string()));
        let github = GitHubByPath::start(answers).await;
        let options = TestServerOptions {
            github_app: has_app.then(|| Arc::new(app(github.base()))),
            console_url: Some(console.parse().unwrap()),
            ..TestServerOptions::default()
        };
        let world = World::with_github(github, options).await;
        let org = world.org("Ada Org").await;
        let gives = console == CONSOLE_URL;
        for (before, repository, expected, without_access) in [
            (Own::New, Some(SECRET), KEY_LINK, KEY_LINK),
            (Own::New, Some(GITLAB), &["key"][..], &["key"][..]),
            (Own::New, None, &[], &[]),
            (Own::Nothing, Some(SECRET), KEY_LINK, KEY_LINK),
            (Own::Nothing, None, &[], &[]),
            (Own::Access, Some(SECRET), LINK, KEY_LINK),
            (Own::Access, Some(GITLAB), &["key"], &["key"]),
            (Own::Access, None, LINK, KEY_LINK),
            (Own::Removed, Some(SECRET), CI_LINK, KEY_LINK),
            (Own::Removed, None, &[], &[]),
            (Own::RemovedWithKey, Some(SECRET), KEY_LINK, KEY_LINK),
            (Own::Held, Some(SECRET), CI_LINK, KEY_LINK),
            (Own::Held, Some(GITLAB), &["key"], &["key"]),
            (Own::Linked, None, KEY_LINK, KEY_LINK),
            (Own::Suspended, Some(WIDGETS), CI_LINK, KEY_LINK),
            (Own::Elsewhere, Some(SECRET), KEY_LINK, KEY_LINK),
            (Own::Elsewhere, None, &["key"], &["key"]),
        ] {
            let case = format!("{console} {has_app} {before:?} {repository:?}");
            let name = match repository {
                Some(GITLAB) => format!("{before:?} GitLab"),
                Some(_) => format!("{before:?} GitHub"),
                None => format!("{before:?}"),
            };
            let project = if matches!(before, Own::New) {
                None
            } else {
                Some(project_with(&world, &org, &name, before).await)
            };
            let choice = match &project {
                Some(project) => json!({ "project": project.uuid }),
                None => without(new("", &org, &name, "public"), "repository"),
            };
            // The second git remote is the one that is chosen
            let (proposal, choice) = match repository {
                Some(chosen) => (
                    proposal(&[origin(OTHER), origin(chosen)]),
                    with(choice, "repository", json!(chosen)),
                ),
                None => (proposal(&[]), choice),
            };
            let (_, next) = set_up_with_steps(&world, &proposal, &choice).await;
            let first = if gives { expected } else { without_access };
            let steps = first
                .iter()
                .filter(|step| has_app || **step != "repository_linked")
                .chain(&["baseline", "pull_request", "checked"])
                .collect::<Vec<_>>();
            assert_eq!(next["steps"], json!(steps), "{case}");
            world.harness.advance(1);
        }
    }
}

/// A project that has this before its approval.
async fn project_with(world: &World, org: &TestOrg, name: &str, own: Own) -> TestProject {
    let project = world.project(org, name).await;
    let project_id = world.project_id(&project);
    match own {
        Own::New | Own::Nothing => {},
        Own::Access | Own::Removed | Own::RemovedWithKey => {
            world.give_access(&project, 3, "acme/secret");
        },
        Own::Held => world.give_access(&project, 8, "acme/held"),
        Own::Linked => link(world, &project, 3, "acme/secret"),
        Own::Suspended => {
            link(world, &project, 1, "acme/widgets");
            diesel::update(schema::linked_repository::table.find(project_id))
                .set((
                    schema::linked_repository::status.eq(LinkedRepositoryStatus::Disconnected),
                    schema::linked_repository::reason.eq(LinkedRepositoryReason::Suspended),
                ))
                .execute(&mut world.harness.server.db_conn())
                .unwrap();
        },
        Own::Elsewhere => world.set_up(&project, ELSEWHERE),
    }
    if matches!(own, Own::Removed | Own::RemovedWithKey) {
        let conn = &mut world.harness.server.db_conn();
        QueryCiAccess::remove(conn, project_id, world.now()).unwrap();
    }
    if matches!(own, Own::RemovedWithKey) {
        world.set_up(&project, SECRET);
        let server = &world.harness.server;
        let path = format!("/v0/projects/{}/setup/key", project.uuid);
        let request = world.harness.client.post(server.api_url(&path));
        let session = server.fresh_session(&world.ada);
        let resp = request.headers(session).send().await.unwrap();
        assert_eq!(resp.status(), StatusCode::CREATED);
        diesel::update(schema::project_setup::table)
            .filter(schema::project_setup::project_id.eq(project_id))
            .set(schema::project_setup::key_used.eq(Some(world.now())))
            .execute(&mut server.db_conn())
            .unwrap();
    }
    project
}

async fn github_of_widgets() -> GitHubByPath {
    github(&[("acme/widgets", shown(1, "acme/widgets"))]).await
}

// Kills a public project that shows the name of a repository that is not public, a private one that
// does not say what it is of, and an existing one that an approval changes.
#[tokio::test]
async fn a_project_shows_its_repository_only_to_those_who_can_see_it() {
    let world = world(&[("acme/widgets", shown(1, "acme/widgets"))]).await;
    let server = &world.harness.server;
    let org = world.org("Ada Org").await;
    let license = server.sign_license(&org);
    server.store_license(&org, &license);
    for (repository, visibility, is_shown) in [
        (WIDGETS, "public", true),
        (WIDGETS, "private", true),
        (SECRET, "public", false),
        (SECRET, "private", true),
        (ELSEWHERE, "public", false),
        (ELSEWHERE, "private", true),
    ] {
        let name = format!("{visibility} {}", url(repository).key().as_ref().len());
        let project = set_up(
            &world,
            &proposal(&[origin(repository)]),
            &new(repository, &org, &name, visibility),
        )
        .await;
        let shown = project.url.map(|url| url.to_string());
        let expected = is_shown.then(|| repository.to_owned());
        assert_eq!(shown, expected, "{repository} {visibility}");
    }

    let project = world.project(&org, "Kept").await;
    set_visibility(server, &project, Visibility::Private);
    let before = stored_project(&world, &project.uuid.to_string());
    set_up(
        &world,
        &proposal(&[origin(WIDGETS)]),
        &existing(WIDGETS, &project),
    )
    .await;
    let after = stored_project(&world, &project.uuid.to_string());
    assert_eq!(format!("{after:?}"), format!("{before:?}"));
}

// Kills a claim that the server makes up, or that decides a permission.
#[tokio::test]
async fn the_push_claim_is_kept_as_it_was_sent() {
    let world = world(&[
        ("acme/widgets", shown(1, "acme/widgets")),
        ("ada/widgets", fork(2, "ada/widgets", "acme/widgets")),
    ])
    .await;
    let org = world.org("Ada Org").await;
    for (name, push) in [("yes", Some(true)), ("no", Some(false)), ("unknown", None)] {
        let mut proposal = full(WIDGETS, 1);
        proposal["repositories"][0]["github"]["push"] = json!(push);
        let project = set_up(&world, &proposal, &new(WIDGETS, &org, name, "public")).await;
        assert_eq!(setup_of(&world, project.id).push, push, "{name}");
        assert!(access_of(&world, project.id).is_some(), "{name}");

        // An approval of the same repository keeps what GitHub said of the app
        QueryProjectSetup {
            install_requested: Some(at(NOW)),
            installed: Some(at(NOW + 1)),
            ..setup_of(&world, project.id)
        }
        .replace(&mut world.harness.server.db_conn())
        .unwrap();
        let again = json!({ "repository": WIDGETS, "project": project.uuid });
        set_up(&world, &proposal, &again).await;
        let row = setup_of(&world, project.id);
        assert_eq!(row.push, push, "{name}");
        assert_eq!(row.install_requested, Some(at(NOW)), "{name}");
        assert_eq!(row.installed, Some(at(NOW + 1)), "{name}");
    }

    // The server found the parent of a fork, so nobody said a word of it
    let mut fork = full("https://github.com/ada/widgets", 2);
    fork["repositories"][0]["github"]["push"] = json!(true);
    let project = set_up(&world, &fork, &new(WIDGETS, &org, "parent", "public")).await;
    assert_eq!(setup_of(&world, project.id).push, None);
    assert_eq!(
        access_of(&world, project.id),
        Some((1, "acme/widgets".to_owned()))
    );
}

// Kills a browser that leaves for a CLI that does not listen, one that waits for a listener that
// the answer does not need, and a denial that has a rule of its own.
#[tokio::test]
async fn an_answer_says_whether_the_browser_can_leave() {
    let world = world(&[]).await;
    let ada = &world.ada;
    let org = world.org("Ada Org").await;
    let choice = new(WIDGETS, &org, WIDGETS_NAME, "public");
    let proposal = proposal(&[origin(WIDGETS)]);
    let waits = |answer: &Value| (answer.get("hold").cloned(), answer.get("promise").cloned());
    let hold = (Some(json!(true)), None);
    let leave = |promise: u32| (None, Some(json!(promise)));

    let uuid = world.propose(&proposal).await;
    let pressed = async || json(press(&world, uuid, ada, &choice).await).await;
    let asked = async || json(ask(&world, uuid, ada).await).await;
    assert_eq!(waits(&pressed().await), hold);
    assert_eq!(waits(&asked().await), hold);
    listen(&world, uuid, 100).await;
    assert_eq!(waits(&pressed().await), leave(1));
    assert_eq!(waits(&asked().await), leave(1));
    listen(&world, uuid, 100).await;
    world.harness.advance(99);
    assert_eq!(waits(&asked().await), leave(2));
    world.harness.advance(1);
    assert_eq!(waits(&asked().await), hold);

    let refuse = async |uuid| json(deny(&world.harness, uuid).await).await;
    let quiet = world.propose(&proposal).await;
    assert_eq!(waits(&refuse(quiet).await), hold);
    let listening = world.propose(&proposal).await;
    listen(&world, listening, 100).await;
    assert_eq!(waits(&refuse(listening).await), leave(1));

    // The page with the code needs no listener
    let page = format!("{CONSOLE_URL}/auth/cli");
    let setup = proposal.to_string();
    let request = cli_request_with(&[("setup", Some(&setup)), ("redirect_uri", Some(&page))]);
    for is_listening in [false, true] {
        for is_approved in [false, true] {
            let uuid = consent(&world, &request).await;
            if is_listening {
                listen(&world, uuid, 100).await;
            }
            let answer = if is_approved {
                json(press(&world, uuid, ada, &choice).await).await
            } else {
                refuse(uuid).await
            };
            assert_eq!(waits(&answer), (None, None), "{answer}");
            assert!(answer["url"].as_str().unwrap().starts_with(&page));
        }
    }
}

// Kills a new code that needs another sign-in, that anyone else gets, that leaves the old one
// working, or that keeps a request open for good.
#[tokio::test]
async fn a_new_code_takes_the_place_of_the_old_one() {
    let world = world(&[]).await;
    let ada = &world.ada;
    let server = &world.harness.server;
    let grace = server.signup("Grace", "grace@example.com").await;
    let org = world.org("Ada Org").await;
    let choice = new(WIDGETS, &org, WIDGETS_NAME, "public");
    let proposal = proposal(&[origin(WIDGETS)]);
    let uuid = world.propose(&proposal).await;
    // Nobody has pressed yet
    let missing = (StatusCode::NOT_FOUND, "oauth_request_not_found");
    assert_error(ask(&world, uuid, ada).await, missing.0, missing.1).await;
    let first = approve(&world, uuid, &choice).await;

    // The session is an old one by now, and the code has ended
    let session = server.fresh_session(ada);
    world.harness.advance(12 * MINUTE);
    assert_dead(&world, &first).await;
    assert_error(ask(&world, uuid, &grace).await, missing.0, missing.1).await;
    let resp = code_request(&world, uuid)
        .headers(bearer(&ada.token))
        .send()
        .await
        .unwrap();
    assert_error(resp, StatusCode::FORBIDDEN, "session_required").await;
    let resp = code_request(&world, uuid).send().await.unwrap();
    assert_error(resp, StatusCode::UNAUTHORIZED, "authentication_required").await;
    let resp = code_request(&world, uuid)
        .headers(session)
        .send()
        .await
        .unwrap();
    let second = code_of(&json(resp).await);
    let end = async || json(world.harness.view(uuid).await).await["expiration"].clone();
    assert_eq!(end().await, json!(at(NOW + 30 * MINUTE)));

    let third = new_code(&world, uuid).await;
    assert_dead(&world, &second).await;
    // A second press ends the code too, and takes the new choice
    let renamed = with(choice, "name", json!("renamed"));
    let last = approve(&world, uuid, &renamed).await;
    assert_dead(&world, &third).await;
    assert_eq!(end().await, json!(at(NOW + 30 * MINUTE)));

    // A code ends with its request
    world.harness.advance(17 * MINUTE);
    let last_minute = new_code(&world, uuid).await;
    assert_dead(&world, &last).await;
    let request = json(world.harness.view(uuid).await).await;
    assert_eq!(
        request["setup"]["code_expiration"],
        json!(at(NOW + 30 * MINUTE))
    );
    world.harness.advance(MINUTE - 1);
    assert_eq!(redeem(&world, &last_minute).await.name.as_ref(), "renamed");

    // Neither a request without a setup nor one that does not exist has another code
    let plain = consent(&world, &cli_request()).await;
    for uuid in [plain, OAuthAuthorizationUuid::new()] {
        assert_error(ask(&world, uuid, ada).await, missing.0, missing.1).await;
    }
}

// Kills two calls at once that both write: two people who take one setup, two codes that work, and
// two projects of one code.
#[tokio::test]
async fn two_calls_at_once_write_one_after_the_other() {
    let world = world(&[]).await;
    let ada = &world.ada;
    let server = &world.harness.server;
    let grace = server.signup("Grace", "grace@example.com").await;
    let org = world.org("Ada Org").await;
    grant_organization_role(server, &grace, &org, organization::Role::Leader);
    let choice = new(WIDGETS, &org, WIDGETS_NAME, "public");
    let proposal = proposal(&[origin(WIDGETS)]);
    let client = &world.harness.client;

    let uuid = world.propose(&proposal).await;
    let press = |user| {
        let path = format!("/v0/oauth/authorizations/{uuid}");
        vec![
            client
                .post(server.api_url(&path))
                .headers(server.fresh_session(user))
                .json(&json!({ "approve": true, "setup": choice })),
        ]
    };
    let answers = server
        .send_behind_the_writer(vec![press(ada), press(&grace)])
        .await;
    assert_eq!(answers[0].0, StatusCode::OK, "{answers:?}");
    assert_eq!(answers[1].0, StatusCode::CONFLICT, "{answers:?}");
    let code_in = |body: &str| code_of(&serde_json::from_str(body).unwrap());
    let first = code_in(&answers[0].1);

    let ask = || vec![code_request(&world, uuid).headers(server.fresh_session(ada))];
    let answers = server.send_behind_the_writer(vec![ask(), ask()]).await;
    assert_eq!([answers[0].0, answers[1].0], [StatusCode::OK; 2]);
    let codes = [code_in(&answers[0].1), code_in(&answers[1].1)];
    assert_dead(&world, &first).await;
    assert_dead(&world, &codes[0]).await;

    // A press between the check of a new code and its write leaves no code for the new choice
    let renamed = with(choice.clone(), "name", json!("renamed"));
    let path = format!("/v0/oauth/authorizations/{uuid}");
    let press = client
        .post(server.api_url(&path))
        .headers(server.fresh_session(ada))
        .json(&json!({ "approve": true, "setup": renamed }));
    let answers = server
        .send_behind_the_writer(vec![vec![press], ask()])
        .await;
    assert_eq!(answers[0].0, StatusCode::OK, "{answers:?}");
    assert_eq!(answers[1].0, StatusCode::CONFLICT, "{answers:?}");

    let code = code_in(&answers[0].1);
    let before = counts(&world);
    let mut exchanges = JoinSet::new();
    let mut writer = server.hold_the_writer().await;
    for _ in 0..2 {
        let request = exchange_request(&world, &code);
        exchanges.spawn(async move { request.send().await.unwrap().status() });
        writer.until_queued(1).await;
    }
    drop(writer);
    let mut statuses = exchanges.join_all().await;
    statuses.sort();
    assert_eq!(statuses, [StatusCode::OK, StatusCode::BAD_REQUEST]);
    let after = counts(&world);
    assert_eq!(after[1], before[1] + 1);
    assert_eq!(after[2], before[2] + 1);

    // A setup that has another person by the time of the write leaves no code for the first one
    let uuid = world.propose(&proposal).await;
    let code = approve(&world, uuid, &choice).await;
    let ask = code_request(&world, uuid).headers(server.fresh_session(ada));
    let give_away = || {
        diesel::update(schema::oauth_setup::table)
            .set(schema::oauth_setup::user_id.eq(world.user_id(&grace)))
            .execute(&mut server.db_conn())
            .unwrap();
    };
    let resp = send_behind(&world, ask, give_away).await;
    assert_error(resp, StatusCode::CONFLICT, "oauth_request_answered").await;
    // Nothing took the place of the code of the press
    diesel::update(schema::oauth_setup::table)
        .set(schema::oauth_setup::user_id.eq(world.user_id(ada)))
        .execute(&mut server.db_conn())
        .unwrap();
    redeem(&world, &code).await;

    // An exchange between the check of a new code and its write leaves no code
    let uuid = world.propose(&proposal).await;
    let code = approve(&world, uuid, &choice).await;
    let ask = code_request(&world, uuid).headers(server.fresh_session(ada));
    let answers = server
        .send_behind_the_writer(vec![vec![exchange_request(&world, &code)], vec![ask]])
        .await;
    assert_eq!(answers[0].0, StatusCode::OK, "{answers:?}");
    assert_eq!(answers[1].0, StatusCode::CONFLICT, "{answers:?}");
}

// Kills a choice for an outside app's request, whose approval stays as it was.
#[tokio::test]
async fn an_outside_app_takes_no_choice() {
    let harness = crate::cli::Harness::new(true).await;
    let user = harness.server.signup("Ada", "ada@example.com").await;
    let request = [
        ("response_type", "code"),
        ("client_id", OUTSIDE_CLIENT),
        ("redirect_uri", OUTSIDE_REDIRECT),
        ("code_challenge", CHALLENGE),
        ("code_challenge_method", "S256"),
    ];
    let uuid = consent_request(&harness.authorize(&request).await);
    let cookie = harness.fresh_cookie(&user);
    let headers = [
        (COOKIE.as_str(), &*cookie),
        ("Sec-Fetch-Site", "same-origin"),
    ];
    let body = json!({
        "approve": true,
        "setup": { "name": WIDGETS_NAME, "visibility": "public" },
    });
    let resp = harness.decide(uuid, &body, &headers).await;
    assert_error(resp, StatusCode::BAD_REQUEST, "invalid_body").await;
    let answer = json(harness.approve(uuid, &cookie).await).await;
    assert_eq!(answer, json!({ "url": answer["url"] }));
}

// Kills a maintainer of a project who cannot approve it because they do not lead its organization.
#[tokio::test]
async fn a_maintainer_can_approve_a_project_that_exists() {
    let world = world(&[]).await;
    let server = &world.harness.server;
    let org = world.org("Ada Org").await;
    let project = world.project(&org, "Widgets").await;
    let grace = server.signup("Grace", "grace@example.com").await;
    grant_project_role(server, &grace, project.slug.as_ref(), Role::Maintainer);
    let uuid = world.propose(&proposal(&[origin(WIDGETS)])).await;
    let answer = press(&world, uuid, &grace, &existing(WIDGETS, &project)).await;
    let approved = redeem(&world, &code_of(&json(answer).await)).await;
    assert_eq!(approved.uuid, project.uuid);
    assert_eq!(setup_of(&world, approved.id).user_id, world.user_id(&grace));
}
