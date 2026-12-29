#![cfg(feature = "plus")]
#![expect(
    clippy::indexing_slicing,
    clippy::missing_assert_message,
    clippy::tests_outside_test_module,
    clippy::unwrap_used,
    reason = "integration test file"
)]
//! Integration tests for a setup that buys a plan first: the Stripe session of a press, the one
//! that stands in the way of the next press, and the payment that comes back late.

use bencher_api_tests::{
    LogCapture, TestOrg, TestServerOptions, TestUser,
    helpers::{grant_organization_role, insert_metered_plan},
    license::stripe_cloud,
    stripe_stub::{StripeStub, StubObjects, customer},
};
use bencher_json::{OAuthAuthorizationUuid, OrganizationUuid, system::config::JsonRateLimiting};
use bencher_rbac::organization;
use bencher_schema::{context::RateLimiting, model::user::oauth_setup::QueryOAuthSetup, schema};
use diesel::{ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _};
use http::StatusCode;
use serde_json::{Value, json};
use tokio::task::JoinSet;

use crate::{
    cli::NOW,
    setup::{assert_error, at, deny},
    setup_options::{
        CONSOLE_URL, MINUTE, WIDGETS, World, existing, origin, pro, proposal, stripe, with,
    },
    setup_press::{
        approve, ask, assert_dead, assert_refused, code_of, code_request, counted, counts, json,
        metrics, new, new_code, press, redeem, send_behind, state,
    },
};

const DAY: i64 = 24 * 60 * MINUTE;
const OTHER: &str = "https://github.com/acme/other";
const SESSIONS: &str = "/v1/checkout/sessions";
const STRIPE: &str = "https://checkout.stripe.com/c/pay/";
const NAME: &str = "widgets";

/// A new private project, and Pro for its organization.
fn buy(org: &TestOrg) -> Value {
    with(new(WIDGETS, org, NAME, "private"), "pro", json!(true))
}

fn free(org: &TestOrg) -> Value {
    new(WIDGETS, org, NAME, "public")
}

fn widgets() -> Value {
    proposal(&[origin(WIDGETS)])
}

/// The Stripe session of an answer, which sends the browser to Stripe and to no CLI.
fn session_of(answer: &Value) -> String {
    let url = answer["url"].as_str().unwrap();
    assert_eq!(answer, &json!({ "url": url }));
    url.strip_prefix(STRIPE).unwrap().to_owned()
}

/// The Stripe session that a press of Ada leads to.
async fn go(world: &World, uuid: OAuthAuthorizationUuid, choice: &Value) -> String {
    session_of(&json(press(world, uuid, &world.ada, choice).await).await)
}

/// How many sessions Stripe was asked to make.
fn made(stub: &StripeStub) -> usize {
    stub.requests()
        .iter()
        .filter(|request| request.method == "POST" && request.path == SESSIONS)
        .count()
}

fn status(stub: &StripeStub, session: &str) -> String {
    stub.session(session)["status"].as_str().unwrap().to_owned()
}

/// Record the plan that the session paid for, as the console does on a return from Stripe.
async fn record(world: &World, checkout: &Value) -> StatusCode {
    let organization = checkout["organization"].as_str().unwrap();
    let server = &world.harness.server;
    server
        .client
        .post(server.api_url(&format!("/v0/organizations/{organization}/plan")))
        .headers(server.fresh_session(&world.ada))
        .json(&json!({ "checkout": checkout["session"] }))
        .send()
        .await
        .unwrap()
        .status()
}

async fn options(world: &World, uuid: OAuthAuthorizationUuid) -> Value {
    json(world.view(uuid, &world.ada).await).await
}

async fn checkout_of(world: &World, uuid: OAuthAuthorizationUuid) -> Value {
    options(world, uuid).await["checkout"].clone()
}

fn checkout(session: &str, org: OrganizationUuid, paid: bool, recorded: bool) -> Value {
    json!({ "session": session, "organization": org, "paid": paid, "recorded": recorded })
}

async fn end_of(world: &World, uuid: OAuthAuthorizationUuid) -> Value {
    json(world.harness.view(uuid).await).await["expiration"].clone()
}

/// The session that the setup keeps.
fn stored(world: &World, uuid: OAuthAuthorizationUuid) -> Option<String> {
    schema::oauth_setup::table
        .filter(schema::oauth_setup::authorization.eq(uuid))
        .select(schema::oauth_setup::checkout)
        .first(&mut world.harness.server.db_conn())
        .unwrap()
}

fn delete_org(world: &World, org: OrganizationUuid) {
    diesel::update(schema::organization::table.filter(schema::organization::uuid.eq(org)))
        .set(schema::organization::deleted.eq(Some(at(NOW))))
        .execute(&mut world.harness.server.db_conn())
        .unwrap();
}

/// A server that sells plans, with its log.
async fn logged(stub: &StripeStub) -> (World, LogCapture) {
    let capture = LogCapture::default();
    let options = TestServerOptions {
        cloud_routes: true,
        cloud: Some(stripe_cloud(stub)),
        log: Some(capture.logger()),
        ..TestServerOptions::default()
    };
    (World::with(&[], options).await, capture)
}

/// Whether a line of the log names the session with its organization.
fn names(capture: &LogCapture, session: &str, org: &TestOrg) -> bool {
    let organization = org.uuid.to_string();
    // The next one has a longer name, so the end of this one counts
    let session = format!("({session})");
    capture
        .lines()
        .iter()
        .any(|line| line.contains(&session) && line.contains(&organization))
}

async fn refused(world: &World, uuid: OAuthAuthorizationUuid, choice: &Value) {
    let resp = press(world, uuid, &world.ada, choice).await;
    assert_error(resp, StatusCode::CONFLICT, "setup_refused").await;
}

/// A press of the user, to send at the right moment.
fn press_request(
    world: &World,
    uuid: OAuthAuthorizationUuid,
    user: &TestUser,
    choice: &Value,
) -> reqwest::RequestBuilder {
    let server = &world.harness.server;
    server
        .client
        .post(server.api_url(&format!("/v0/oauth/authorizations/{uuid}")))
        .headers(server.fresh_session(user))
        .json(&json!({ "approve": true, "setup": choice }))
}

// Kills a checkout that leads nowhere or that lasts longer than its setup, a press that makes
// anything or that gives a code before the payment, and a return that needs another sign-in.
#[tokio::test]
async fn a_checkout_comes_before_the_code() {
    let stub = stripe(vec![]).await;
    let world = World::cloud(&[], &stub).await;
    let org = world.org("Ada Org").await;
    let uuid = world.propose(&widgets()).await;
    let before = counts(&world);
    let signed_in = world.harness.server.fresh_session(&world.ada);

    let session = go(&world, uuid, &buy(&org)).await;
    let page = format!("{CONSOLE_URL}/auth/authorize?request={uuid}");
    let asked = stub.session(&session);
    assert_eq!(
        asked["success_url"],
        format!("{page}&checkout={{CHECKOUT_SESSION_ID}}")
    );
    assert_eq!(asked["cancel_url"], page);
    assert_eq!(asked["expires_at"], NOW + 35 * MINUTE);
    assert_eq!(state(&world, uuid).await, "checkout");
    assert_eq!(end_of(&world, uuid).await, json!(at(NOW + 60 * MINUTE)));
    assert_eq!(counts(&world), before);
    let shown = options(&world, uuid).await;
    assert_eq!(shown["selected"], buy(&org));
    assert_eq!(
        shown["checkout"],
        checkout(&session, org.uuid, false, false)
    );

    let unpaid = async || {
        let resp = ask(&world, uuid, &world.ada).await;
        assert_error(resp, StatusCode::PAYMENT_REQUIRED, "plan_required").await;
    };
    unpaid().await;
    world.harness.advance(34 * MINUTE);
    stub.pay(&session);
    let paid = checkout_of(&world, uuid).await;
    assert_eq!(paid, checkout(&session, org.uuid, true, false));
    unpaid().await;
    assert_eq!(record(&world, &paid).await, StatusCode::CREATED);
    // A page that died here finds the same at its next load
    assert_eq!(
        checkout_of(&world, uuid).await,
        checkout(&session, org.uuid, true, true)
    );
    assert_eq!(state(&world, uuid).await, "checkout");
    let resp = code_request(&world, uuid).headers(signed_in).send().await;
    let code = code_of(&json(resp.unwrap()).await);
    let project = redeem(&world, &code).await;
    assert!(!project.visibility.is_public());
    assert_eq!(made(&stub), 1);

    // The page of a setup that is done still knows the plan
    let done = options(&world, uuid).await;
    assert_eq!(done["checkout"], checkout(&session, org.uuid, true, true));
    assert_eq!(done["organizations"], json!([]));
}

// Kills a canceled plan that counts as one, and a second plan for an organization that owes a
// payment.
#[tokio::test]
async fn an_organization_whose_plan_ended_buys_again() {
    let stub = stripe(vec![
        pro("sub_canceled", "canceled"),
        pro("sub_past_due", "past_due"),
    ])
    .await;
    let world = World::cloud(&[], &stub).await;
    let server = &world.harness.server;

    let owes = world.org("Past Due").await;
    insert_metered_plan(server, &owes, "sub_past_due");
    let uuid = world.propose(&widgets()).await;
    for choice in [buy(&owes), new(WIDGETS, &owes, NAME, "private")] {
        let resp = press(&world, uuid, &world.ada, &choice).await;
        assert_error(resp, StatusCode::PAYMENT_REQUIRED, "plan_required").await;
    }
    assert_eq!(made(&stub), 0);

    let org = world.org("Canceled").await;
    insert_metered_plan(server, &org, "sub_canceled");
    let session = go(&world, uuid, &buy(&org)).await;
    stub.pay(&session);
    let paid = checkout_of(&world, uuid).await;
    assert_eq!(paid, checkout(&session, org.uuid, true, false));
    refused(&world, uuid, &buy(&org)).await;
    assert_eq!(record(&world, &paid).await, StatusCode::CREATED);
    redeem(&world, &new_code(&world, uuid).await).await;
}

// Kills a payment that nobody can record and that every page waits for, and a session that a
// person can still pay for an organization that they have lost.
#[tokio::test]
async fn a_payment_for_an_organization_that_is_lost_stands_in_no_way() {
    let stub = stripe(vec![]).await;
    let world = World::cloud(&[], &stub).await;
    let ada = &world.ada;
    let home = world.org("Home").await;
    for is_deleted in [true, false] {
        let lost = world.org(&format!("Lost {is_deleted}")).await;
        let kept = world.project(&lost, "Kept").await;
        let uuid = world.propose(&widgets()).await;
        let session = go(&world, uuid, &buy(&lost)).await;
        stub.pay(&session);
        let next = world.propose(&widgets()).await;
        assert_eq!(checkout_of(&world, next).await["session"], session);

        if is_deleted {
            delete_org(&world, lost.uuid);
        } else {
            world.leave(ada);
            let server = &world.harness.server;
            grant_organization_role(server, ada, &home, organization::Role::Leader);
            grant_organization_role(server, ada, &lost, organization::Role::Member);
            // Which the options still list, for a project that the person can manage
            world.set_up(&kept, WIDGETS);
        }
        for uuid in [next, uuid] {
            assert_eq!(checkout_of(&world, uuid).await, Value::Null, "{is_deleted}");
        }
        approve(&world, uuid, &free(&home)).await;
        assert_eq!(status(&stub, &session), "complete");

        let uuid = next;
        let lost = world.org(&format!("Lost too {is_deleted}")).await;
        let open = go(&world, uuid, &buy(&lost)).await;
        if is_deleted {
            delete_org(&world, lost.uuid);
        } else {
            world.leave(ada);
            let server = &world.harness.server;
            grant_organization_role(server, ada, &home, organization::Role::Leader);
        }
        redeem(&world, &approve(&world, uuid, &free(&home)).await).await;
        assert_eq!(status(&stub, &open), "expired");
    }
}

// Kills 2 sessions that a person can both pay, a payment that a press forgets, and a choice that a
// refused press records.
#[tokio::test]
async fn a_person_has_one_checkout_at_a_time() {
    let stub = stripe(vec![]).await;
    let world = World::cloud(&[], &stub).await;
    let ada = &world.ada;
    let org = world.org("Ada Org").await;
    let other = world.org("Other Org").await;
    let project = world.project(&other, "Widgets").await;

    let uuid = world.propose(&widgets()).await;
    let first = go(&world, uuid, &buy(&org)).await;
    // The same organization goes on with the same session, whatever else is chosen
    let renamed = with(buy(&org), "name", json!("renamed"));
    let public = with(free(&org), "pro", json!(true));
    for choice in [&renamed, &public, &buy(&org)] {
        assert_eq!(go(&world, uuid, choice).await, first);
        assert_eq!(&options(&world, uuid).await["selected"], choice);
    }
    assert_eq!(made(&stub), 1);

    // A press that no plan could help ends nothing
    let private = new(WIDGETS, &other, NAME, "private");
    let resp = press(&world, uuid, ada, &private).await;
    assert_error(resp, StatusCode::PAYMENT_REQUIRED, "plan_required").await;
    assert_eq!(status(&stub, &first), "open");

    let second = go(&world, uuid, &buy(&other)).await;
    assert_eq!(status(&stub, &first), "expired");
    assert_eq!(stored(&world, uuid).as_ref(), Some(&second));
    approve(&world, uuid, &free(&other)).await;
    assert_eq!(status(&stub, &second), "expired");
    let third = go(&world, uuid, &buy(&other)).await;
    approve(&world, uuid, &existing(WIDGETS, &project)).await;
    assert_eq!(status(&stub, &third), "expired");
    // Which the setup still knows, for an organization that it does not go to
    let ended = checkout(&third, other.uuid, false, false);
    assert_eq!(checkout_of(&world, uuid).await, ended);
    assert_eq!(state(&world, uuid).await, "approved");

    // One that is paid stops each press until its plan is recorded
    let paid = go(&world, uuid, &buy(&org)).await;
    stub.pay(&paid);
    let sessions = made(&stub);
    for choice in [
        buy(&org),
        buy(&other),
        free(&org),
        new(WIDGETS, &org, NAME, "private"),
        private,
        existing(WIDGETS, &project),
    ] {
        refused(&world, uuid, &choice).await;
        assert_eq!(options(&world, uuid).await["selected"], buy(&org));
    }
    assert_eq!(made(&stub), sessions);
    let unrecorded = checkout_of(&world, uuid).await;
    assert_eq!(record(&world, &unrecorded).await, StatusCode::CREATED);
    redeem(&world, &approve(&world, uuid, &renamed).await).await;
}

// Kills an older request whose session stays open beside a new one for the same organization.
#[tokio::test]
async fn a_new_checkout_ends_that_of_an_older_request() {
    let stub = stripe(vec![]).await;
    let world = World::cloud(&[], &stub).await;
    let org = world.org("Ada Org").await;
    let other = world.org("Other Org").await;
    let grace = world.harness.server.signup("Grace", "grace@example.com");
    let grace = grace.await;
    grant_organization_role(
        &world.harness.server,
        &grace,
        &org,
        organization::Role::Leader,
    );

    let older = world.propose(&widgets()).await;
    let first = go(&world, older, &buy(&org)).await;
    let elsewhere = go(&world, world.propose(&widgets()).await, &buy(&other)).await;
    let hers = world.propose(&widgets()).await;
    let hers = session_of(&json(press(&world, hers, &grace, &buy(&org)).await).await);
    let newer = world.propose(&proposal(&[origin(OTHER)])).await;
    let of_other = with(buy(&org), "repository", json!(OTHER));
    let second = go(&world, newer, &of_other).await;
    assert_eq!(status(&stub, &first), "expired");
    for session in [&second, &elsewhere, &hers] {
        assert_eq!(status(&stub, session), "open");
    }

    // One that is paid is recorded first
    let third = go(&world, older, &buy(&org)).await;
    assert_eq!(status(&stub, &second), "expired");
    let subscription = stub.pay(&third);
    refused(&world, newer, &of_other).await;
    // Another organization has nothing to wait for
    go(
        &world,
        newer,
        &with(buy(&other), "repository", json!(OTHER)),
    )
    .await;
    // Nor has anything once the subscription has ended
    stub.set_subscription(pro(&subscription, "canceled"));
    go(&world, newer, &of_other).await;
}

// Kills a payment that is lost because it came just before the end of its session.
#[tokio::test]
async fn a_payment_that_wins_against_a_press_is_kept() {
    let stub = stripe(vec![]).await;
    let world = World::cloud(&[], &stub).await;
    let org = world.org("Ada Org").await;
    let other = world.org("Other Org").await;
    let older = world.propose(&widgets()).await;
    let newer = world.propose(&widgets()).await;
    for (uuid, choice) in [
        (older, free(&org)),
        (older, buy(&other)),
        (newer, buy(&org)),
    ] {
        let session = go(&world, older, &buy(&org)).await;
        let mut held = stub.hold_request("POST", "/expire");
        let request = press_request(&world, uuid, &world.ada, &choice);
        let mut sent = JoinSet::new();
        sent.spawn(async move { request.send().await.unwrap() });
        held.reached().await;
        let subscription = stub.pay(&session);
        drop(held);
        let resp = sent.join_next().await.unwrap().unwrap();
        assert_error(resp, StatusCode::CONFLICT, "setup_refused").await;
        let paid = checkout_of(&world, older).await;
        assert_eq!(paid, checkout(&session, org.uuid, true, false), "{choice}");
        // A subscription that has ended is no payment to wait for
        stub.set_subscription(pro(&subscription, "canceled"));
        assert_eq!(checkout_of(&world, older).await["paid"], json!(false));
    }
}

// Kills a paid checkout that ties the person to the choices that they paid for.
#[tokio::test]
async fn a_person_who_paid_chooses_again_freely() {
    let stub = stripe(vec![]).await;
    let world = World::cloud(&[], &stub).await;
    let org = world.org("Ada Org").await;
    let other = world.org("Other Org").await;
    let project = world.project(&org, "Widgets").await;

    let uuid = world.propose(&widgets()).await;
    let session = go(&world, uuid, &buy(&org)).await;
    let subscription = stub.pay(&session);
    let paid = checkout_of(&world, uuid).await;
    assert_eq!(record(&world, &paid).await, StatusCode::CREATED);
    let code = new_code(&world, uuid).await;
    world.leave(&world.ada);
    assert_refused(&world, &code, "role_lost").await;
    let server = &world.harness.server;
    for org in [&org, &other] {
        grant_organization_role(server, &world.ada, org, organization::Role::Leader);
    }

    // The organization that pays now needs no checkout
    for choice in [
        existing(WIDGETS, &project),
        free(&org),
        new(WIDGETS, &org, NAME, "private"),
        buy(&org),
    ] {
        approve(&world, uuid, &choice).await;
    }
    assert_eq!(made(&stub), 1);
    let second = go(&world, uuid, &buy(&other)).await;
    assert_ne!(second, session);

    // Nor does a plan that ended since hold anything back
    let mut ended = stub.subscription(&subscription);
    ended["status"] = json!("canceled");
    stub.set_subscription(ended);
    let third = go(&world, uuid, &buy(&org)).await;
    assert_eq!(status(&stub, &second), "expired");
    stub.pay(&third);
    let paid = checkout_of(&world, uuid).await;
    assert_eq!(record(&world, &paid).await, StatusCode::CREATED);
    let project = redeem(
        &world,
        &approve(&world, uuid, &existing(WIDGETS, &project)).await,
    )
    .await;
    assert_eq!(project.name.as_ref(), "Widgets");
}

// Kills a code of the free choice that redeems the paid one, and a cancel that forgets the choices.
#[tokio::test]
async fn free_and_then_pro_on_one_request() {
    let stub = stripe(vec![]).await;
    let world = World::cloud(&[], &stub).await;
    let org = world.org("Ada Org").await;
    let uuid = world.propose(&widgets()).await;
    let first = approve(&world, uuid, &free(&org)).await;

    let session = go(&world, uuid, &buy(&org)).await;
    assert_dead(&world, &first).await;
    assert_eq!(state(&world, uuid).await, "checkout");
    // Back from Stripe with nothing paid
    let shown = options(&world, uuid).await;
    assert_eq!(shown["selected"], buy(&org));
    assert_eq!(shown["checkout"]["paid"], json!(false));

    stub.pay(&session);
    let paid = checkout_of(&world, uuid).await;
    assert_eq!(record(&world, &paid).await, StatusCode::CREATED);
    let project = redeem(&world, &new_code(&world, uuid).await).await;
    assert!(!project.visibility.is_public());
}

// Kills a plan that the organization got in another way, beside a session that can still be paid.
#[tokio::test]
async fn a_plan_from_elsewhere_ends_the_checkout() {
    let stub = stripe(vec![pro("sub_live", "active")]).await;
    let world = World::cloud(&[], &stub).await;
    let org = world.org("Ada Org").await;
    let uuid = world.propose(&widgets()).await;
    let session = go(&world, uuid, &buy(&org)).await;
    insert_metered_plan(&world.harness.server, &org, "sub_live");

    let code = approve(&world, uuid, &buy(&org)).await;
    assert_eq!(status(&stub, &session), "expired");
    redeem(&world, &code).await;
}

// Kills a new code that leaves a session open which nobody has to pay any more.
#[tokio::test]
async fn a_new_code_ends_the_checkout_beside_a_plan_from_elsewhere() {
    let stub = stripe(vec![pro("sub_live", "active")]).await;
    let world = World::cloud(&[], &stub).await;
    let org = world.org("Ada Org").await;
    let uuid = world.propose(&widgets()).await;
    let session = go(&world, uuid, &buy(&org)).await;
    let resp = ask(&world, uuid, &world.ada).await;
    assert_error(resp, StatusCode::PAYMENT_REQUIRED, "plan_required").await;
    assert_eq!(status(&stub, &session), "open");
    insert_metered_plan(&world.harness.server, &org, "sub_live");

    let code = new_code(&world, uuid).await;
    assert_eq!(status(&stub, &session), "expired");
    redeem(&world, &code).await;
}

// Kills a session for an organization that has a plan by the time that the press writes: one that a
// person without any joins, and one that gets a plan before the write, while Stripe makes the
// session, or while the person goes on with an open one.
#[tokio::test]
async fn a_press_sees_a_plan_that_comes_meanwhile() {
    let plans = ["sub_joined", "sub_before", "sub_during", "sub_open"];
    let stub = stripe(plans.map(|id| pro(id, "active")).into()).await;
    let world = World::cloud(&[], &stub).await;
    let server = &world.harness.server;
    let ada = &world.ada;
    let changed = async |resp| {
        assert_error(resp, StatusCode::CONFLICT, "oauth_request_answered").await;
    };

    let grace = server.signup("Grace", "grace@example.com").await;
    let joined = server.create_org(&grace, "Joined").await;
    insert_metered_plan(server, &joined, "sub_joined");
    world.leave(ada);
    let choice = json!({
        "repository": WIDGETS,
        "name": NAME,
        "visibility": "private",
        "pro": true,
    });
    let uuid = world.propose(&widgets()).await;
    let resp = send_behind(&world, press_request(&world, uuid, ada, &choice), || {
        grant_organization_role(server, ada, &joined, organization::Role::Leader);
    })
    .await;
    changed(resp).await;
    assert_eq!(state(&world, uuid).await, "pending");
    approve(&world, uuid, &choice).await;

    let org = world.org("Before").await;
    let uuid = world.propose(&widgets()).await;
    let resp = send_behind(&world, press_request(&world, uuid, ada, &buy(&org)), || {
        insert_metered_plan(server, &org, "sub_before");
    })
    .await;
    changed(resp).await;
    approve(&world, uuid, &buy(&org)).await;
    assert_eq!(made(&stub), 0);

    let org = world.org("During").await;
    let uuid = world.propose(&widgets()).await;
    let mut held = stub.hold_request("POST", SESSIONS);
    let request = press_request(&world, uuid, ada, &buy(&org));
    let mut sent = JoinSet::new();
    sent.spawn(async move { request.send().await.unwrap() });
    held.reached().await;
    insert_metered_plan(server, &org, "sub_during");
    drop(held);
    changed(sent.join_next().await.unwrap().unwrap()).await;
    assert_eq!(status(&stub, "cs_stub_1"), "expired");
    assert_eq!(stored(&world, uuid), None);

    let org = world.org("Open").await;
    let uuid = world.propose(&widgets()).await;
    let session = go(&world, uuid, &buy(&org)).await;
    let resp = send_behind(&world, press_request(&world, uuid, ada, &buy(&org)), || {
        insert_metered_plan(server, &org, "sub_open");
    })
    .await;
    changed(resp).await;
    approve(&world, uuid, &buy(&org)).await;
    assert_eq!(status(&stub, &session), "expired");
}

// Kills a payment that is forgotten because the person could not record it for a while, and one that
// nobody hears of.
#[tokio::test]
async fn a_payment_waits_for_a_role_that_comes_back() {
    let stub = stripe(vec![]).await;
    let (world, capture) = logged(&stub).await;
    let server = &world.harness.server;
    let ada = &world.ada;
    let home = world.org("Home").await;
    let org = world.org("Lost").await;
    let uuid = world.propose(&widgets()).await;
    let session = go(&world, uuid, &buy(&org)).await;
    let is_logged = || names(&capture, &session, &org);
    assert!(!is_logged());
    stub.pay(&session);
    world.leave(ada);
    grant_organization_role(server, ada, &home, organization::Role::Leader);
    let code = approve(&world, uuid, &free(&home)).await;
    assert!(is_logged());
    assert_eq!(state(&world, uuid).await, "approved");
    assert_eq!(checkout_of(&world, uuid).await, Value::Null);

    grant_organization_role(server, ada, &org, organization::Role::Leader);
    let paid = checkout(&session, org.uuid, true, false);
    let next = world.propose(&proposal(&[origin(OTHER)])).await;
    for uuid in [uuid, next] {
        assert_eq!(checkout_of(&world, uuid).await, paid);
    }
    // Also once the setup itself is done without it
    redeem(&world, &code).await;
    for uuid in [uuid, next] {
        assert_eq!(checkout_of(&world, uuid).await, paid);
    }
    assert_eq!(record(&world, &paid).await, StatusCode::CREATED);
    assert_eq!(checkout_of(&world, next).await, Value::Null);
}

// Kills a payment that a session for another organization takes the place of, so that nothing offers
// it and the person pays again, and a setup that keeps one that is recorded.
#[tokio::test]
async fn a_new_checkout_never_replaces_a_payment_that_waits() {
    let stub = stripe(vec![pro("sub_live", "active")]).await;
    let (world, capture) = logged(&stub).await;
    let server = &world.harness.server;
    let ada = &world.ada;
    let home = world.org("Home").await;
    let lead = |orgs: &[&TestOrg]| {
        for org in orgs {
            grant_organization_role(server, ada, org, organization::Role::Leader);
        }
    };

    let org = world.org("Lost").await;
    let uuid = world.propose(&widgets()).await;
    let first = go(&world, uuid, &buy(&org)).await;
    stub.pay(&first);
    world.leave(ada);
    let personal = json!({
        "repository": WIDGETS,
        "name": NAME,
        "visibility": "private",
        "pro": true,
    });
    let before = counts(&world);
    refused(&world, uuid, &personal).await;
    assert_eq!(counts(&world), before);
    lead(&[&home]);
    refused(&world, uuid, &buy(&home)).await;
    assert!(names(&capture, &first, &org));
    assert_eq!(stored(&world, uuid).as_ref(), Some(&first));
    assert_eq!(made(&stub), 1);
    let resp = press(&world, uuid, ada, &buy(&home)).await;
    let error = resp.json::<Value>().await.unwrap().to_string();
    // An open request is the one that the command goes on with
    assert!(
        error.contains("deny this setup, and run `bencher init` again"),
        "{error}"
    );
    // A choice that needs no payment leaves it where it is
    approve(&world, uuid, &free(&home)).await;
    refused(&world, uuid, &buy(&home)).await;

    // Another request has room for a session
    let next = world.propose(&widgets()).await;
    let second = go(&world, next, &buy(&home)).await;
    stub.pay(&second);
    let paid = checkout_of(&world, next).await;
    assert_eq!(paid, checkout(&second, home.uuid, true, false));
    assert_eq!(record(&world, &paid).await, StatusCode::CREATED);

    lead(&[&org]);
    let last = world.propose(&widgets()).await;
    let paid = checkout(&first, org.uuid, true, false);
    for uuid in [uuid, last] {
        assert_eq!(checkout_of(&world, uuid).await, paid);
        refused(&world, uuid, &buy(&org)).await;
    }
    assert_eq!(made(&stub), 2);
    assert_eq!(record(&world, &paid).await, StatusCode::CREATED);

    // One that is recorded has nothing to wait for, also once the person has lost their role
    world.leave(ada);
    let other = world.org("Other").await;
    let third = go(&world, uuid, &buy(&other)).await;
    assert_eq!(stored(&world, uuid).as_ref(), Some(&third));

    // Nor is it forgotten beside a plan from elsewhere
    insert_metered_plan(server, &other, "sub_live");
    stub.pay(&third);
    let more = world.org("More").await;
    refused(&world, uuid, &buy(&more)).await;
    assert_eq!(stored(&world, uuid).as_ref(), Some(&third));
}

// Kills a payment beside a plan from elsewhere that nobody hears of, whichever request it belongs
// to, and one that is recorded and that the log calls lost.
#[tokio::test]
async fn a_payment_beside_a_plan_from_elsewhere_is_logged() {
    let plans = ["sub_code", "sub_press", "sub_older"];
    let stub = stripe(plans.map(|id| pro(id, "active")).into()).await;
    let (world, capture) = logged(&stub).await;
    let server = &world.harness.server;

    let org = world.org("Recorded").await;
    let uuid = world.propose(&widgets()).await;
    let recorded = go(&world, uuid, &buy(&org)).await;
    stub.pay(&recorded);
    let paid = checkout_of(&world, uuid).await;
    assert_eq!(record(&world, &paid).await, StatusCode::CREATED);
    new_code(&world, uuid).await;
    approve(&world, uuid, &buy(&org)).await;
    approve(&world, world.propose(&widgets()).await, &buy(&org)).await;
    world.leave(&world.ada);
    let home = world.org("Home").await;
    approve(&world, uuid, &free(&home)).await;
    assert!(!names(&capture, &recorded, &org));

    for plan in plans {
        let org = world.org(&plan.replace('_', " ")).await;
        let uuid = world.propose(&widgets()).await;
        let session = go(&world, uuid, &buy(&org)).await;
        insert_metered_plan(server, &org, plan);
        stub.pay(&session);
        assert!(!names(&capture, &session, &org), "{plan}");
        match plan {
            "sub_code" => drop(new_code(&world, uuid).await),
            "sub_press" => drop(approve(&world, uuid, &buy(&org)).await),
            _ => {
                let newer = world.propose(&widgets()).await;
                approve(&world, newer, &buy(&org)).await;
            },
        }
        assert!(names(&capture, &session, &org), "{plan}");
    }
}

// Kills a session of an older request that can still be paid once the organization has a plan, and
// an end of one for another organization.
#[tokio::test]
async fn a_plan_from_elsewhere_ends_the_checkouts_of_older_requests() {
    let plans = ["sub_press", "sub_code"];
    let stub = stripe(plans.map(|id| pro(id, "active")).into()).await;
    let world = World::cloud(&[], &stub).await;
    let server = &world.harness.server;
    let elsewhere = world.org("Elsewhere").await;
    let stays = go(&world, world.propose(&widgets()).await, &buy(&elsewhere)).await;
    // A public project with Free needs no plan, so it ends nothing
    approve(&world, world.propose(&widgets()).await, &free(&elsewhere)).await;
    for plan in plans {
        let org = world.org(&plan.replace('_', " ")).await;
        let older = world.propose(&widgets()).await;
        let newer = world.propose(&widgets()).await;
        if plan == "sub_press" {
            let open = go(&world, older, &buy(&org)).await;
            insert_metered_plan(server, &org, plan);
            approve(&world, newer, &buy(&org)).await;
            assert_eq!(status(&stub, &open), "expired");
        } else {
            // The older request goes to Stripe again after the plan of the newer one has ended
            insert_metered_plan(server, &org, plan);
            approve(&world, newer, &buy(&org)).await;
            stub.set_subscription(pro(plan, "canceled"));
            let open = go(&world, older, &buy(&org)).await;
            stub.set_subscription(pro(plan, "active"));
            new_code(&world, newer).await;
            assert_eq!(status(&stub, &open), "expired");
        }
    }
    assert_eq!(status(&stub, &stays), "open");
}

// Kills a session that another person can still pay once the organization has its plan, whether they
// still lead it or not, and a payment of theirs that nobody hears of.
#[tokio::test]
async fn a_plan_ends_every_checkout_of_its_organization() {
    let stub = stripe(vec![]).await;
    let (world, capture) = logged(&stub).await;
    let server = &world.harness.server;
    let [org, elsewhere] = [world.org("Ada Org").await, world.org("Elsewhere").await];
    let mut sessions = Vec::new();
    for name in ["Grace", "Alan", "Edsger"] {
        let user = server
            .signup(name, &format!("{}@example.com", name.to_lowercase()))
            .await;
        for org in [&org, &elsewhere] {
            grant_organization_role(server, &user, org, organization::Role::Leader);
            let uuid = world.propose(&widgets()).await;
            let answer = json(press(&world, uuid, &user, &buy(org)).await).await;
            sessions.push(session_of(&answer));
        }
        if name == "Alan" {
            world.leave(&user);
        }
    }
    let [hers, stays, his, _, paid, _] = sessions.as_slice() else {
        panic!("{sessions:?}");
    };
    let uuid = world.propose(&widgets()).await;
    let session = go(&world, uuid, &buy(&org)).await;
    stub.pay(&session);
    let checkout = checkout_of(&world, uuid).await;
    assert_eq!(record(&world, &checkout).await, StatusCode::CREATED);
    for open in [hers, his] {
        assert_eq!(status(&stub, open), "open");
    }
    // Before the plan's own person is back
    stub.pay(paid);
    assert!(!names(&capture, paid, &org));

    new_code(&world, uuid).await;

    for ended in [hers, his] {
        assert_eq!(status(&stub, ended), "expired");
        assert!(!names(&capture, ended, &org));
    }
    assert!(names(&capture, paid, &org));
    assert!(!names(&capture, &session, &org));
    assert_eq!(status(&stub, stays), "open");
}

/// The open session of a Leader of the organization, once another one has begun 8 newer ones.
async fn behind_newer_ones(world: &World, org: &TestOrg) -> String {
    let server = &world.harness.server;
    let begin = async |leader| {
        let uuid = world.propose(&widgets()).await;
        session_of(&json(press(world, uuid, leader, &buy(org)).await).await)
    };
    let grace = server.signup("Grace", "grace@example.com").await;
    let alan = server.signup("Alan", "alan@example.com").await;
    for leader in [&grace, &alan] {
        grant_organization_role(server, leader, org, organization::Role::Leader);
    }
    let session = begin(&grace).await;
    for _ in 0..8 {
        begin(&alan).await;
    }
    session
}

// Kills an open session that stays open behind the newer ones of another person, so that somebody
// pays for the organization a second time.
#[tokio::test]
async fn no_open_session_hides_behind_the_newer_ones_of_another_person() {
    let stub = stripe(vec![]).await;
    let world = World::cloud(&[], &stub).await;
    let org = world.org("Ada Org").await;
    let hers = behind_newer_ones(&world, &org).await;
    let uuid = world.propose(&widgets()).await;
    stub.pay(&go(&world, uuid, &buy(&org)).await);
    let checkout = checkout_of(&world, uuid).await;
    assert_eq!(record(&world, &checkout).await, StatusCode::CREATED);
    assert_eq!(status(&stub, &hers), "open");

    new_code(&world, uuid).await;

    assert_eq!(status(&stub, &hers), "expired");
}

// Kills a payment that the newer sessions of another person hide from whoever buys next.
#[tokio::test]
async fn no_payment_hides_behind_the_newer_sessions_of_another_person() {
    let stub = stripe(vec![]).await;
    let world = World::cloud(&[], &stub).await;
    let org = world.org("Ada Org").await;
    let hers = behind_newer_ones(&world, &org).await;
    stub.pay(&hers);
    let before = made(&stub);

    refused(&world, world.propose(&widgets()).await, &buy(&org)).await;

    assert_eq!(made(&stub), before);
}

// Kills a payment that nobody hears of because its person cannot approve the setup any more, a log
// that calls one lost which they can still record, and a refusal that depends on Stripe's answer.
#[tokio::test]
async fn a_payment_is_logged_before_the_refusal_for_a_lost_role() {
    let stub = stripe(vec![]).await;
    let (world, capture) = logged(&stub).await;
    for (read, is_deleted, is_press) in [
        ("/v1/checkout/sessions/cs_stub_1", false, false),
        ("/v1/checkout/sessions/cs_stub_2", false, true),
        ("/v1/checkout/sessions/cs_stub_3", true, false),
        ("/v1/checkout/sessions/cs_stub_4", true, true),
    ] {
        let case = format!("deleted {is_deleted}, press {is_press}");
        let org = world.org(&case.replace(',', "")).await;
        let uuid = world.propose(&widgets()).await;
        let session = go(&world, uuid, &buy(&org)).await;
        stub.pay(&session);
        let answer = async || {
            if is_press {
                press(&world, uuid, &world.ada, &buy(&org)).await
            } else {
                ask(&world, uuid, &world.ada).await
            }
        };
        assert!(answer().await.status().is_client_error(), "{case}");
        assert!(!names(&capture, &session, &org), "{case}");

        let refusal = if is_deleted {
            delete_org(&world, org.uuid);
            (StatusCode::NOT_FOUND, "organization_not_found")
        } else {
            world.leave(&world.ada);
            (StatusCode::FORBIDDEN, "permission_denied")
        };
        let unread = || {
            let lines = capture.lines();
            let unread = |line: &&String| line.contains("checkout of a refused setup");
            lines.iter().filter(unread).count()
        };
        let before = unread();
        stub.set_broken(Some(("GET", read, 500)));
        assert_error(answer().await, refusal.0, refusal.1).await;
        assert_eq!(unread(), before + 1, "{case}");
        assert!(!names(&capture, &session, &org), "{case}");

        stub.set_broken(None);
        assert_error(answer().await, refusal.0, refusal.1).await;
        assert_eq!(unread(), before + 1, "{case}");
        assert!(names(&capture, &session, &org), "{case}");
    }
}

// Kills an error of a checkout that is not the server's own text.
#[tokio::test]
async fn an_error_of_a_checkout_is_the_servers_own_text() {
    let ada = "ada@example.com";
    let customers = ["cus_first", "cus_second"]
        .map(|id| {
            let customer = with(customer(&json!({}), None), "id", json!(id));
            (id.to_owned(), with(customer, "email", json!(ada)))
        })
        .into();
    let stub = StripeStub::new(StubObjects {
        customers,
        ..StubObjects::default()
    })
    .await;
    let (world, capture) = logged(&stub).await;
    let org = world.org("Ada Org").await;
    let uuid = world.propose(&widgets()).await;
    let resp = press(&world, uuid, &world.ada, &buy(&org)).await;
    assert_eq!(resp.status(), StatusCode::INTERNAL_SERVER_ERROR);
    let error = resp.text().await.unwrap();
    assert!(!error.contains("cus_"), "{error}");
    assert!(!error.contains(ada), "{error}");
    let logs = capture.lines().join("\n");
    assert!(logs.contains("cus_first"), "{logs}");
}

// Kills a checkout that counts from the press and not from its write: Stripe then takes no session
// that ends so soon, and one is kept for a request that ended while Stripe made it.
#[tokio::test]
async fn a_checkout_counts_from_its_write() {
    let stub = stripe(vec![]).await;
    let world = World::cloud(&[], &stub).await;
    let org = world.org("Ada Org").await;
    let uuid = world.propose(&widgets()).await;
    let request = press_request(&world, uuid, &world.ada, &buy(&org));
    let resp = send_behind(&world, request, || world.harness.advance(5)).await;
    let session = session_of(&json(resp).await);
    assert_eq!(stub.session(&session)["expires_at"], NOW + 5 + 35 * MINUTE);
    assert_eq!(end_of(&world, uuid).await, json!(at(NOW + 5 + 60 * MINUTE)));

    let missing = (StatusCode::NOT_FOUND, "oauth_request_not_found");
    let uuid = world.propose(&widgets()).await;
    let request = press_request(&world, uuid, &world.ada, &buy(&org));
    let before = made(&stub);
    let resp = send_behind(&world, request, || world.harness.advance(30 * MINUTE)).await;
    assert_error(resp, missing.0, missing.1).await;
    assert_eq!(made(&stub), before);

    let uuid = world.propose(&widgets()).await;
    let request = press_request(&world, uuid, &world.ada, &buy(&org));
    let mut held = stub.hold_request("POST", SESSIONS);
    let mut sent = JoinSet::new();
    sent.spawn(async move { request.send().await.unwrap() });
    held.reached().await;
    world.harness.advance(60 * MINUTE);
    drop(held);
    let resp = sent.join_next().await.unwrap().unwrap();
    assert_error(resp, missing.0, missing.1).await;
    assert_eq!(stored(&world, uuid), None);
    let last = format!("cs_stub_{}", made(&stub));
    assert_eq!(status(&stub, &last), "expired");
}

// Kills a second payment for an organization that another Leader has paid for, and a payment that
// nobody can record and that stands in everybody's way.
#[tokio::test]
async fn an_organization_is_paid_for_once() {
    let stub = stripe(vec![]).await;
    let world = World::cloud(&[], &stub).await;
    let server = &world.harness.server;
    let org = world.org("Ada Org").await;
    let grace = server.signup("Grace", "grace@example.com").await;
    grant_organization_role(server, &grace, &org, organization::Role::Leader);
    let uuid = world.propose(&widgets()).await;
    let session = go(&world, uuid, &buy(&org)).await;
    let to_stripe =
        async |uuid| session_of(&json(press(&world, uuid, &grace, &buy(&org)).await).await);
    // Each of the 2 can go to Stripe until one of them has paid
    let hers = world.propose(&widgets()).await;
    let open = to_stripe(hers).await;
    let subscription = stub.pay(&session);

    let refused = async |uuid| {
        let resp = press(&world, uuid, &grace, &buy(&org)).await;
        let error = resp.json::<Value>().await.unwrap().to_string();
        assert!(error.contains("setup_refused"), "{error}");
        assert!(error.contains("Another Leader"), "{error}");
        assert!(!error.contains("Ada"), "{error}");
    };
    // Which ends the one that she could still pay, also from another request of hers
    refused(world.propose(&widgets()).await).await;
    assert_eq!(status(&stub, &open), "expired");
    refused(hers).await;
    assert_eq!(made(&stub), 2);
    // A subscription that has ended is no payment to wait for
    stub.set_subscription(pro(&subscription, "canceled"));
    let open = to_stripe(hers).await;
    let mut live = stub.subscription(&subscription);
    live["status"] = json!("active");
    stub.set_subscription(live);
    refused(hers).await;
    assert_eq!(status(&stub, &open), "expired");
    let resp = press(&world, hers, &grace, &free(&org)).await;
    assert_eq!(resp.status(), StatusCode::OK);

    world.leave(&world.ada);
    grant_organization_role(server, &world.ada, &org, organization::Role::Member);
    session_of(&json(press(&world, hers, &grace, &buy(&org)).await).await);
}

// Kills a chain of presses that keeps a request open, and a session that somebody pays for a
// request that has ended.
#[tokio::test]
async fn a_request_has_one_hard_end() {
    let stub = stripe(vec![]).await;
    let world = World::cloud(&[], &stub).await;
    let org = world.org("Ada Org").await;
    let other = world.org("Other Org").await;
    let end = json!(at(NOW + 65 * MINUTE));

    let uuid = world.propose(&widgets()).await;
    approve(&world, uuid, &free(&org)).await;
    world.harness.advance(5 * MINUTE);
    let first = go(&world, uuid, &buy(&org)).await;
    assert_eq!(end_of(&world, uuid).await, end);

    world.harness.advance(20 * MINUTE);
    // Neither the same session, another one, a free choice, nor a new code moves the end
    assert_eq!(go(&world, uuid, &buy(&org)).await, first);
    approve(&world, uuid, &free(&org)).await;
    new_code(&world, uuid).await;
    let second = go(&world, uuid, &buy(&other)).await;
    assert_eq!(end_of(&world, uuid).await, end);
    assert_eq!(stub.session(&second)["expires_at"], NOW + 60 * MINUTE);

    // At the last moment that has time for a session
    world.harness.advance(5 * MINUTE);
    let third = go(&world, uuid, &buy(&org)).await;
    assert_eq!(stub.session(&third)["expires_at"], NOW + 65 * MINUTE);
    assert_eq!(end_of(&world, uuid).await, end);
    world.harness.advance(10 * MINUTE);
    // One that needs no new session has all the time that is left
    assert_eq!(go(&world, uuid, &buy(&org)).await, third);
    let sessions = made(&stub);
    let resp = press(&world, uuid, &world.ada, &buy(&other)).await;
    assert_error(resp, StatusCode::NOT_FOUND, "oauth_request_not_found").await;
    assert_eq!(made(&stub), sessions);
    assert_eq!(status(&stub, &third), "expired");
    assert_eq!(state(&world, uuid).await, "ended");
    // The next request goes on with the choices of the last checkout
    let next = world.propose(&widgets()).await;
    assert_eq!(options(&world, next).await["selected"], buy(&org));
}

// Kills a payment that is lost once its request has ended, or that only the same repository finds.
#[tokio::test]
async fn a_late_payment_is_found_for_a_week() {
    let stub = stripe(vec![]).await;
    let world = World::cloud(&[], &stub).await;
    let org = world.org("Ada Org").await;
    let other = world.org("Other Org").await;
    let nothing = |options: &Value| {
        for list in ["repositories", "organizations", "projects", "no_access"] {
            assert_eq!(options[list], json!([]), "{list}");
        }
        assert_eq!(options["selected"], json!({ "pro": false }));
    };

    // A denial ends a session that nobody paid
    let denied = world.propose(&widgets()).await;
    let session = go(&world, denied, &buy(&org)).await;
    assert_eq!(deny(&world.harness, denied).await.status(), StatusCode::OK);
    assert_eq!(status(&stub, &session), "expired");
    let shown = options(&world, denied).await;
    nothing(&shown);
    assert_eq!(
        shown["checkout"],
        checkout(&session, org.uuid, false, false)
    );

    // One that was paid just before is found, as is one after the end of its request
    let denied = world.propose(&widgets()).await;
    let paid_first = go(&world, denied, &buy(&org)).await;
    stub.pay(&paid_first);
    assert_eq!(deny(&world.harness, denied).await.status(), StatusCode::OK);
    let ended = world.propose(&widgets()).await;
    let paid_late = go(&world, ended, &buy(&other)).await;
    stub.pay(&paid_late);
    world.harness.advance(60 * MINUTE);
    assert_eq!(state(&world, denied).await, "denied");
    assert_eq!(state(&world, ended).await, "ended");
    let late = checkout(&paid_late, other.uuid, true, false);
    for (uuid, checkout) in [
        (denied, &checkout(&paid_first, org.uuid, true, false)),
        (ended, &late),
    ] {
        let shown = options(&world, uuid).await;
        nothing(&shown);
        assert_eq!(&shown["checkout"], checkout);
    }

    // The newest one comes first, for another repository too, and before a checkout of the
    // request's own that nobody has paid
    let next = world.propose(&proposal(&[origin(OTHER)])).await;
    assert_eq!(checkout_of(&world, next).await, late);
    let third = world.org("Third Org").await;
    let own = with(buy(&third), "repository", json!(OTHER));
    let own_session = go(&world, next, &own).await;
    assert_eq!(checkout_of(&world, next).await, late);
    assert_eq!(record(&world, &late).await, StatusCode::CREATED);
    let first = checkout(&paid_first, org.uuid, true, false);
    assert_eq!(checkout_of(&world, next).await, first);
    // Its own comes before the others once it is paid
    stub.pay(&own_session);
    let own = checkout(&own_session, third.uuid, true, false);
    assert_eq!(checkout_of(&world, next).await, own);
    assert_eq!(record(&world, &own).await, StatusCode::CREATED);
    assert_eq!(checkout_of(&world, next).await, first);
    // Nobody else hears of it
    let grace = world.harness.server.signup("Grace", "grace@example.com");
    let grace = grace.await;
    let hers = world.propose(&widgets()).await;
    let shown = json(world.view(hers, &grace).await).await;
    assert_eq!(shown["checkout"], Value::Null);

    world.harness.advance(7 * DAY - 60 * MINUTE - 1);
    let last = world.propose(&widgets()).await;
    assert_eq!(checkout_of(&world, last).await, first);
    world.harness.advance(1);
    assert_eq!(checkout_of(&world, last).await, Value::Null);
}

// Kills a person with no organization who cannot buy a plan, one who gets back the organization
// that they deleted, and a press on Free that makes one.
#[tokio::test]
async fn a_checkout_makes_the_personal_organization() {
    let stub = stripe(vec![]).await;
    let world = World::cloud(&[], &stub).await;
    let ada = &world.ada;
    let own: OrganizationUuid = ada.uuid.into();
    let choice = |name: &str| {
        json!({
            "repository": WIDGETS,
            "name": name,
            "visibility": "private",
            "pro": true,
        })
    };
    delete_org(&world, own);
    let before = counts(&world);
    let uuid = world.propose(&widgets()).await;
    let public = json!({ "repository": WIDGETS, "name": NAME, "visibility": "public" });
    approve(&world, uuid, &public).await;
    assert_eq!(counts(&world), before);

    // Neither press finds an organization before its write
    let twin = world.propose(&widgets()).await;
    let requests = [(uuid, choice("one")), (twin, choice("two"))]
        .map(|(uuid, choice)| vec![press_request(&world, uuid, ada, &choice)]);
    let answers = world
        .harness
        .server
        .send_behind_the_writer(requests.into())
        .await;
    assert_eq!(counts(&world)[0], before[0] + 1);
    let mut statuses = [answers[0].0, answers[1].0];
    statuses.sort();
    assert_eq!(statuses, [StatusCode::OK, StatusCode::CONFLICT]);
    let uuid = if answers[0].0 == StatusCode::OK {
        uuid
    } else {
        twin
    };

    let shown = options(&world, uuid).await;
    let made_for = &shown["selected"]["organization"];
    assert_ne!(made_for, &json!(own));
    let session = stored(&world, uuid).unwrap();
    stub.pay(&session);
    let paid = checkout_of(&world, uuid).await;
    assert_eq!(&paid["organization"], made_for);
    assert_eq!(record(&world, &paid).await, StatusCode::CREATED);
    let project = redeem(&world, &new_code(&world, uuid).await).await;
    let holds = schema::organization::table
        .filter(schema::organization::id.eq(project.organization_id))
        .select(schema::organization::uuid)
        .first::<OrganizationUuid>(&mut world.harness.server.db_conn())
        .unwrap();
    assert_eq!(&json!(holds), made_for);
    assert_eq!(counts(&world)[0], before[0] + 1);
}

// Kills a checkout that the server's metrics leave out, with the organization that it makes, and one
// that counts again as the person goes on with it.
#[tokio::test]
async fn a_checkout_is_counted() {
    let (exporter, meters) = metrics();
    let stub = stripe(vec![]).await;
    let world = World::cloud(&[], &stub).await;
    world.leave(&world.ada);
    let choice = json!({
        "repository": WIDGETS,
        "name": NAME,
        "visibility": "private",
        "pro": true,
    });
    let uuid = world.propose(&widgets()).await;
    for _ in 0..2 {
        go(&world, uuid, &choice).await;
        let choice = options(&world, uuid).await["selected"].clone();
        go(&world, uuid, &choice).await;
    }
    meters.force_flush().unwrap();
    for name in ["organization.create", "user.checkout"] {
        assert_eq!(counted(&exporter, name), 1, "{name}");
    }
}

// Kills a checkout that makes organizations without a limit.
#[tokio::test]
async fn the_personal_organization_of_a_checkout_has_a_limit() {
    let stub = stripe(vec![]).await;
    let rate_limiting: JsonRateLimiting =
        serde_json::from_value(json!({ "user": { "organizations": { "minute": 1 } } })).unwrap();
    let options = TestServerOptions {
        cloud_routes: true,
        cloud: Some(stripe_cloud(&stub)),
        rate_limiting: Some(RateLimiting::from(rate_limiting)),
        ..TestServerOptions::default()
    };
    let world = World::with(&[], options).await;
    let choice = json!({
        "repository": WIDGETS,
        "name": NAME,
        "visibility": "private",
        "pro": true,
    });
    world.leave(&world.ada);
    go(&world, world.propose(&widgets()).await, &choice).await;
    world.leave(&world.ada);
    let before = counts(&world);
    let uuid = world.propose(&widgets()).await;
    let resp = press(&world, uuid, &world.ada, &choice).await;
    assert_eq!(resp.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(counts(&world), before);
    assert_eq!(state(&world, uuid).await, "pending");
    assert_eq!(made(&stub), 1);
}

// Kills a person whose every press makes the server read more sessions from Stripe, a limit that
// counts only new sessions, one that all people share, and a refused press that changes something or
// that stands in the way of a choice with no checkout.
#[tokio::test]
async fn a_person_can_go_to_only_so_many_checkouts() {
    /// The presses of 1 person that can go to a checkout in a minute.
    const CHECKOUTS: usize = 8;
    let stub = stripe(vec![]).await;
    let options = TestServerOptions {
        cloud_routes: true,
        cloud: Some(stripe_cloud(&stub)),
        rate_limiting: Some(RateLimiting::default()),
        ..TestServerOptions::default()
    };
    let world = World::with(&[], options).await;
    let server = &world.harness.server;
    let org = world.org("Ada Org").await;
    let grace = server.signup("Grace", "grace@example.com").await;
    grant_organization_role(server, &grace, &org, organization::Role::Leader);
    let hers = async || {
        let uuid = world.propose(&widgets()).await;
        session_of(&json(press(&world, uuid, &grace, &buy(&org)).await).await)
    };
    // A session that each press of Ada reads
    hers().await;
    let uuid = world.propose(&widgets()).await;
    let first = go(&world, uuid, &buy(&org)).await;
    assert_eq!(go(&world, uuid, &buy(&org)).await, first);
    let mut last = first;
    for _ in 2..CHECKOUTS {
        last = go(&world, world.propose(&widgets()).await, &buy(&org)).await;
    }

    let uuid = world.propose(&widgets()).await;
    let before = stub.requests().len();
    let resp = press(&world, uuid, &world.ada, &buy(&org)).await;
    assert_error(resp, StatusCode::TOO_MANY_REQUESTS, "rate_limited").await;
    assert_eq!(stub.requests().len(), before);
    assert_eq!(state(&world, uuid).await, "pending");
    assert_eq!(status(&stub, &last), "open");

    approve(&world, uuid, &free(&org)).await;
    hers().await;
}

// Kills a request that a failure of Stripe ends, one whose choices are lost with it, and one that
// each failure keeps open for longer.
#[tokio::test]
async fn a_checkout_that_never_began_can_begin_again() {
    let stub = stripe(vec![]).await;
    let world = World::cloud(&[], &stub).await;
    let org = world.org("Ada Org").await;
    let uuid = world.propose(&widgets()).await;
    let end = json!(at(NOW + 60 * MINUTE));
    let unavailable = async |choice: &Value| {
        let resp = press(&world, uuid, &world.ada, choice).await;
        assert_error(resp, StatusCode::SERVICE_UNAVAILABLE, "billing_unavailable").await;
    };

    stub.set_broken(Some(("POST", SESSIONS, 500)));
    unavailable(&buy(&org)).await;
    assert_eq!(state(&world, uuid).await, "pending");
    assert_eq!(options(&world, uuid).await["selected"], buy(&org));
    assert_eq!(end_of(&world, uuid).await, end);
    world.harness.advance(10 * MINUTE);
    unavailable(&buy(&org)).await;
    stub.set_broken(None);
    let session = go(&world, uuid, &buy(&org)).await;
    assert_eq!(end_of(&world, uuid).await, end);

    // One that Stripe says nothing of can be paid, so a press leaves it and its choice
    let path: &'static str = format!("{SESSIONS}/{session}").leak();
    let expire: &'static str = format!("{path}/expire").leak();
    for broken in [("GET", path, 500), ("POST", expire, 500)] {
        stub.set_broken(Some(broken));
        unavailable(&free(&org)).await;
        stub.set_broken(None);
        assert_eq!(options(&world, uuid).await["selected"], buy(&org));
    }
    // The denial counts all the same
    stub.set_broken(Some(("POST", expire, 500)));
    assert_eq!(deny(&world.harness, uuid).await.status(), StatusCode::OK);
    assert_eq!(state(&world, uuid).await, "denied");
}

// Kills a session that is left open, or that is kept, for a request that was denied while Stripe
// made it.
#[tokio::test]
async fn a_denial_wins_against_a_checkout_that_begins() {
    let stub = stripe(vec![]).await;
    let world = World::cloud(&[], &stub).await;
    let org = world.org("Ada Org").await;
    let uuid = world.propose(&widgets()).await;
    let mut held = stub.hold_request("POST", SESSIONS);
    let request = press_request(&world, uuid, &world.ada, &buy(&org));
    let mut sent = JoinSet::new();
    sent.spawn(async move { request.send().await.unwrap() });
    held.reached().await;
    assert_eq!(deny(&world.harness, uuid).await.status(), StatusCode::OK);
    drop(held);
    let resp = sent.join_next().await.unwrap().unwrap();
    assert_error(resp, StatusCode::CONFLICT, "oauth_request_answered").await;
    assert_eq!(status(&stub, "cs_stub_1"), "expired");
    assert_eq!(stored(&world, uuid), None);
}

// Kills 2 presses at once that leave 2 sessions to pay, for one request or for two.
#[tokio::test]
async fn two_presses_at_once_leave_one_checkout() {
    let stub = stripe(vec![]).await;
    let world = World::cloud(&[], &stub).await;
    let server = &world.harness.server;
    for (case, is_same_request, is_same_choice) in [
        ("a double click", true, true),
        ("2 tabs", true, false),
        ("2 requests", false, false),
    ] {
        let org = world.org(case).await;
        let first = world.propose(&widgets()).await;
        let second = if is_same_request {
            first
        } else {
            world.propose(&widgets()).await
        };
        let name = if is_same_choice { NAME } else { "renamed" };
        let choices = [buy(&org), with(buy(&org), "name", json!(name))];
        let requests = [first, second]
            .iter()
            .zip(&choices)
            .map(|(uuid, choice)| vec![press_request(&world, *uuid, &world.ada, choice)])
            .collect();
        let before = made(&stub);
        let answers = server.send_behind_the_writer(requests).await;

        assert_eq!(made(&stub), before + 2, "{case} {answers:?}");
        let winners = answers
            .iter()
            .enumerate()
            .filter(|(_, (status, _))| *status == StatusCode::OK)
            .collect::<Vec<_>>();
        let [(winner, (_, body))] = winners.as_slice() else {
            panic!("{case}: {answers:?}");
        };
        let (status_of_loser, _) = &answers[1 - winner];
        assert_eq!(*status_of_loser, StatusCode::CONFLICT, "{case}");
        let session = session_of(&serde_json::from_str(body).unwrap());
        let uuid = [first, second][*winner];
        assert_eq!(stored(&world, uuid).as_ref(), Some(&session), "{case}");
        assert_eq!(
            options(&world, uuid).await["selected"],
            choices[*winner],
            "{case}"
        );
        let open = (1..=made(&stub))
            .map(|index| format!("cs_stub_{index}"))
            .filter(|session| status(&stub, session) == "open")
            .collect::<Vec<_>>();
        assert_eq!(open.as_slice(), std::slice::from_ref(&session), "{case}");
        stub.run_out(&session);
    }
    // Stripe takes 2 customers with 1 email, and Bencher refuses each checkout of theirs
    let customers = stub.requests();
    let customers = customers
        .iter()
        .filter(|request| request.method == "POST" && request.path == "/v1/customers");
    assert_eq!(customers.count(), 1);
}

// Kills a press that goes on with what it judged after another press has changed it: a session that
// the other one keeps would be ended, or a new one would stand beside it.
#[tokio::test]
async fn a_press_counts_only_for_the_checkout_that_it_judged() {
    let stub = stripe(vec![]).await;
    let world = World::cloud(&[], &stub).await;
    let org = world.org("Ada Org").await;
    let uuid = world.propose(&widgets()).await;
    let session = go(&world, uuid, &buy(&org)).await;
    let renamed = with(buy(&org), "name", json!("renamed"));
    let requests =
        [&renamed, &free(&org)].map(|choice| vec![press_request(&world, uuid, &world.ada, choice)]);
    let answers = world
        .harness
        .server
        .send_behind_the_writer(requests.into())
        .await;
    assert_eq!(answers[0].0, StatusCode::OK, "{answers:?}");
    assert_eq!(answers[1].0, StatusCode::CONFLICT, "{answers:?}");
    assert_eq!(options(&world, uuid).await["selected"], renamed);
    assert_eq!(status(&stub, &session), "expired");
    // The person presses once more
    go(&world, uuid, &renamed).await;

    // The session of a press with the choice that stood before counts too
    let uuid = world.propose(&widgets()).await;
    stub.set_broken(Some(("POST", SESSIONS, 500)));
    let resp = press(&world, uuid, &world.ada, &buy(&org)).await;
    assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);
    let request = press_request(&world, uuid, &world.ada, &free(&org));
    let resp = send_behind(&world, request, || {
        let conn = &mut world.harness.server.db_conn();
        QueryOAuthSetup::checkout(conn, uuid, &"cs_test".parse().unwrap(), at(NOW))
            .unwrap()
            .unwrap();
    })
    .await;
    assert_error(resp, StatusCode::CONFLICT, "oauth_request_answered").await;
    assert_eq!(stored(&world, uuid).as_deref(), Some("cs_test"));
}

// Kills a closed setup whose options need Stripe although it never had a checkout, or that answer
// anyone but the person who pressed.
#[tokio::test]
async fn a_closed_setup_shows_its_checkout_to_its_person() {
    let stub = stripe(vec![]).await;
    let world = World::cloud(&[], &stub).await;
    let org = world.org("Ada Org").await;
    let grace = world.harness.server.signup("Grace", "grace@example.com");
    let grace = grace.await;
    let uuid = world.propose(&widgets()).await;
    approve(&world, uuid, &free(&org)).await;
    world.harness.advance(30 * MINUTE);
    let asked = stub.requests().len();
    assert_eq!(checkout_of(&world, uuid).await, Value::Null);
    assert_eq!(stub.requests().len(), asked);

    let uuid = world.propose(&widgets()).await;
    stub.pay(&go(&world, uuid, &buy(&org)).await);
    world.harness.advance(60 * MINUTE);
    let resp = world.view(uuid, &grace).await;
    assert_error(resp, StatusCode::NOT_FOUND, "oauth_request_not_found").await;
    stub.set_broken(Some(("GET", "/v1/checkout/sessions/cs_stub_1", 500)));
    let resp = world.view(uuid, &world.ada).await;
    assert_error(resp, StatusCode::SERVICE_UNAVAILABLE, "billing_unavailable").await;
}
