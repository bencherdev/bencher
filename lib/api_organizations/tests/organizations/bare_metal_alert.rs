#![cfg(feature = "plus")]
#![expect(
    clippy::expect_used,
    clippy::tests_outside_test_module,
    reason = "integration test file"
)]
//! Integration tests for an organization's bare metal usage alert, on the plan endpoint. Every
//! Stripe request goes to the biller's stand-in.

use std::{sync::Arc, time::Duration};

use bencher_api_tests::{
    TestOrg, TestServer, TestServerOptions, TestUser, bearer,
    helpers::{
        base_timestamp, grant_organization_role, insert_licensed_plan, insert_metered_plan,
        seed_token,
    },
    license::{DAY, after, sign_license, stripe_cloud},
    stripe_stub::{
        self as stub, BARE_METAL_PRODUCT, NOW, StripeStub, StubObjects, bare_metal_item, deal_item,
        pro_item,
    },
};
use bencher_json::{Clock, DateTime};
use bencher_rbac::organization::Role;
use bencher_schema::schema;
use diesel::{QueryDsl as _, RunQueryDsl as _};
use http::{HeaderMap, StatusCode};
use serde_json::{Value, json};

const SUBSCRIPTION: &str = "sub_plan";

/// A Bencher Cloud server, whose clock is frozen at `NOW`, with an organization on the metered
/// plan that `items` price.
struct Plan {
    stub: StripeStub,
    server: TestServer,
    leader: TestUser,
    org: TestOrg,
}

impl Plan {
    async fn new(items: Vec<Value>) -> Self {
        let stub = StripeStub::new(StubObjects::default()).await;
        let now = date(NOW);
        let server = TestServer::new_with_options(TestServerOptions {
            cloud_routes: true,
            cloud: Some(stripe_cloud(&stub)),
            clock: Some(Clock::Custom(Arc::new(move || now))),
            ..TestServerOptions::default()
        })
        .await;
        // The first user to sign up is the server admin, who can do more than a Leader.
        server.signup("Admin", "alertadmin@example.com").await;
        let leader = server.signup("Leader", "alertleader@example.com").await;
        let org = server.create_org(&leader, "Alert Org").await;
        insert_metered_plan(&server, &org, SUBSCRIPTION);
        let plan = Self {
            stub,
            server,
            leader,
            org,
        };
        plan.bill("active", items);
        plan
    }

    /// Bill the plan for `items` from now on.
    fn bill(&self, status: &str, items: Vec<Value>) {
        self.stub.set_subscription(stub::subscription(
            SUBSCRIPTION,
            status,
            "charge_automatically",
            items,
            json!({ "organization": self.org.uuid.to_string() }),
            stub::customer(&json!({}), Some(&stub::card("pm_card"))),
            Some(stub::card("pm_card")),
        ));
    }

    async fn patch(&self, credential: HeaderMap, body: &Value) -> (StatusCode, Value) {
        patch(&self.server, &self.org, credential, body).await
    }

    /// The alert that the plan and the usage both show, which must be the same.
    async fn alert(&self) -> Option<Value> {
        let (status, plan) = get(&self.server, &self.org, &self.leader, "plan").await;
        assert_eq!(status, StatusCode::OK, "{plan}");
        let (status, usage) = get(&self.server, &self.org, &self.leader, "usage").await;
        assert_eq!(status, StatusCode::OK, "{usage}");
        let alert = plan.get("bare_metal_alert");
        let shown = usage
            .get("plan")
            .and_then(|plan| plan.get("bare_metal_alert"));
        assert_eq!(shown, alert, "{usage}");
        alert.cloned()
    }

    /// Every plan row, by its subscription: the alert, its amount, and when it was made and
    /// last changed.
    fn rows(&self) -> Vec<Row> {
        schema::plan::table
            .order(schema::plan::metered_plan)
            .select((
                schema::plan::metered_plan,
                schema::plan::bare_metal_alert,
                schema::plan::bare_metal_alert_amount,
                schema::plan::created,
                schema::plan::modified,
            ))
            .load(&mut self.server.db_conn())
            .expect("Failed to get the plans")
    }

    /// The requests that change something in Stripe, as their form bodies.
    fn stripe_writes(&self) -> Vec<Vec<(String, String)>> {
        self.stub
            .requests()
            .into_iter()
            .filter(|request| request.method != "GET")
            .map(|request| request.form)
            .collect()
    }
}

type Row = (Option<String>, i32, Option<i64>, DateTime, DateTime);

fn date(timestamp: i64) -> DateTime {
    DateTime::try_from(timestamp).expect("Invalid test time")
}

async fn get(
    server: &TestServer,
    org: &TestOrg,
    user: &TestUser,
    path: &str,
) -> (StatusCode, Value) {
    let org_slug: &str = org.slug.as_ref();
    let request = server
        .client
        .get(server.api_url(&format!("/v0/organizations/{org_slug}/{path}")))
        .headers(bearer(&user.token));
    send(request).await
}

async fn patch(
    server: &TestServer,
    org: &TestOrg,
    credential: HeaderMap,
    body: &Value,
) -> (StatusCode, Value) {
    let org_slug: &str = org.slug.as_ref();
    let request = server
        .client
        .patch(server.api_url(&format!("/v0/organizations/{org_slug}/plan")))
        .headers(credential)
        .json(body);
    send(request).await
}

async fn send(request: reqwest::RequestBuilder) -> (StatusCode, Value) {
    let resp = request.send().await.expect("Request failed");
    let status = resp.status();
    (status, resp.json().await.expect("Invalid JSON"))
}

fn tier() -> Value {
    json!({ "kind": "tier" })
}

fn amount(cents: u32) -> Value {
    json!({ "kind": "amount", "amount": cents })
}

fn never() -> Value {
    json!({ "kind": "never" })
}

fn cancel_at_period_end(value: &str) -> Vec<(String, String)> {
    vec![("cancel_at_period_end".to_owned(), value.to_owned())]
}

// Fails if the plan that an attach answers with, or a later read of it, does not start at the tier
// price, on Pro or on Enterprise.
#[tokio::test]
async fn an_attached_plan_starts_at_the_tier_price() {
    for item in [pro_item(), deal_item()] {
        let stub = StripeStub::new(StubObjects::default()).await;
        let server = TestServer::new_with_stripe(&stub).await;
        let admin = server.signup("Admin", "alertattach@example.com").await;
        let org = server.create_org(&admin, "Alert Attach Org").await;
        stub.set_subscription(stub::cloud_plan(
            SUBSCRIPTION,
            "active",
            item,
            &org.uuid.to_string(),
        ));
        let org_slug: &str = org.slug.as_ref();
        let request = server
            .client
            .post(server.api_url(&format!("/v0/organizations/{org_slug}/plan")))
            .headers(bearer(&admin.token))
            .json(&json!({ "subscription": SUBSCRIPTION }));

        let (status, plan) = send(request).await;
        assert_eq!(status, StatusCode::CREATED, "{plan}");
        assert_eq!(plan["bare_metal_alert"], tier(), "{plan}");
        let (status, plan) = get(&server, &org, &admin, "plan").await;
        assert_eq!(status, StatusCode::OK, "{plan}");
        assert_eq!(plan["bare_metal_alert"], tier(), "{plan}");
    }
}

// Fails if a user API key, a deprecated user API token, or a browser session of a Leader cannot set
// each choice on Pro or on Enterprise, if the response, the plan, or the usage shows another one,
// if an amount outlives the choice it belongs to, or if a change of the alert writes to Stripe.
#[tokio::test]
async fn a_leader_sets_the_alert_with_any_credential() {
    for item in [pro_item(), deal_item()] {
        let plan = Plan::new(vec![item, bare_metal_item()]).await;
        assert_eq!(plan.alert().await, Some(tier()));

        let key = plan.server.create_user_key(&plan.leader, "alert-key").await;
        let token = seed_token(&plan.server, &plan.leader, "Legacy Token");
        for credential in [
            bearer(key.as_ref()),
            bearer(token.token.as_ref()),
            plan.server.fresh_session(&plan.leader),
        ] {
            for alert in [
                amount(30_000),
                never(),
                amount(1),
                tier(),
                amount(u32::MAX),
                never(),
            ] {
                let body = json!({ "bare_metal_alert": alert });
                let (status, json) = plan.patch(credential.clone(), &body).await;
                assert_eq!(status, StatusCode::OK, "{body}: {json}");
                assert_eq!(json["bare_metal_alert"], alert, "{json}");
                assert_eq!(json["cancel_at_period_end"], false, "{json}");
                assert_eq!(plan.alert().await, Some(alert));
            }
        }
        assert_eq!(plan.stripe_writes(), Vec::<Vec<_>>::new());
    }
}

// Fails if a change of one organization's alert reaches another organization's plan, leaves its
// own plan's time of change as it was, or moves the time the plan was made, or if an update with
// nothing in it counts as a change.
#[tokio::test]
async fn a_change_of_the_alert_writes_its_own_plan_alone() {
    let plan = Plan::new(vec![pro_item(), bare_metal_item()]).await;
    let other = plan
        .server
        .create_org(&plan.leader, "Alert Other Org")
        .await;
    insert_metered_plan(&plan.server, &other, "sub_other");
    let made = base_timestamp();
    let row = |subscription: &str, alert, amount, modified| {
        (Some(subscription.to_owned()), alert, amount, made, modified)
    };
    assert_eq!(
        plan.rows(),
        [
            row("sub_other", 0, None, made),
            row(SUBSCRIPTION, 0, None, made)
        ]
    );

    let (status, json) = plan.patch(bearer(&plan.leader.token), &json!({})).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(plan.rows().pop(), Some(row(SUBSCRIPTION, 0, None, made)));

    let (status, json) = plan
        .patch(
            bearer(&plan.leader.token),
            &json!({ "bare_metal_alert": amount(30_000) }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(
        plan.rows(),
        [
            row("sub_other", 0, None, made),
            row(SUBSCRIPTION, 1, Some(30_000), date(NOW))
        ]
    );
}

// Fails if an alert set on a plan that is deleted while Stripe is read answers as if it were saved,
// or with anything but the 404 of an organization with no plan, or if it lands on another
// organization's plan, which the database gave the deleted plan's id.
#[tokio::test]
async fn an_alert_for_a_plan_that_is_gone_is_not_found() {
    type Whole = (
        i32,
        i32,
        Option<String>,
        Option<String>,
        Option<String>,
        i32,
        Option<i64>,
        DateTime,
        DateTime,
    );
    let plan = Plan::new(vec![pro_item(), bare_metal_item()]).await;
    let other = plan.server.create_org(&plan.leader, "Alert Next Org").await;
    let only_plan = || {
        schema::plan::table
            .get_result::<Whole>(&mut plan.server.db_conn())
            .expect("Failed to get the plan")
    };
    let body = json!({ "bare_metal_alert": never() });
    plan.stub.hold();
    let delete = async {
        for _ in 0..500 {
            if !plan.stub.requests().is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(!plan.stub.requests().is_empty(), "no read of the plan");
        let (deleted, ..) = only_plan();
        diesel::delete(schema::plan::table)
            .execute(&mut plan.server.db_conn())
            .expect("Failed to delete the plan");
        insert_metered_plan(&plan.server, &other, "sub_other");
        let next = only_plan();
        assert_eq!(next.0, deleted, "another id");
        plan.stub.release();
        next
    };
    let ((status, gone), next) =
        tokio::join!(plan.patch(bearer(&plan.leader.token), &body), delete);
    assert_eq!(only_plan(), next);
    assert_eq!(status, StatusCode::NOT_FOUND, "{gone}");

    let (status, missing) = plan.patch(bearer(&plan.leader.token), &body).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{missing}");
    assert_eq!(gone["error_code"], missing["error_code"], "{gone}");
    assert_eq!(gone["message"], missing["message"], "{gone}");
}

// Fails if anyone who cannot manage the organization changes its alert.
#[tokio::test]
async fn setting_the_alert_requires_manage() {
    let plan = Plan::new(vec![pro_item(), bare_metal_item()]).await;
    let member = plan
        .server
        .signup("Member", "alertmember@example.com")
        .await;
    grant_organization_role(&plan.server, &member, &plan.org, Role::Member);
    let outsider = plan
        .server
        .signup("Outsider", "alertoutsider@example.com")
        .await;

    for user in [&member, &outsider] {
        for credential in [bearer(&user.token), plan.server.fresh_session(user)] {
            let (status, json) = plan
                .patch(credential, &json!({ "bare_metal_alert": never() }))
                .await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{json}");
            assert_eq!(json["error_code"], "permission_denied", "{json}");
        }
    }
    assert_eq!(plan.alert().await, Some(tier()));
}

// Fails if an amount of zero or less, one that is not whole cents, one that does not fit, one
// without its choice, or a choice that is not one is taken, or changes the alert or the plan's end
// beside it.
#[tokio::test]
async fn an_alert_that_is_not_one_is_refused() {
    let plan = Plan::new(vec![pro_item(), bare_metal_item()]).await;
    for alert in [
        json!({ "kind": "amount", "amount": 0 }),
        json!({ "kind": "amount", "amount": -1 }),
        json!({ "kind": "amount", "amount": 300.5 }),
        json!({ "kind": "amount", "amount": u64::from(u32::MAX) + 1 }),
        json!({ "kind": "amount", "amount": "300" }),
        json!({ "kind": "amount", "amount": null }),
        json!({ "kind": "amount" }),
        json!({ "kind": "tier", "amount": 30_000 }),
        json!({ "kind": "never", "amount": 30_000 }),
        json!({ "kind": "immediate" }),
        json!({ "amount": 30_000 }),
        json!("tier"),
        json!(30_000),
    ] {
        let body = json!({ "cancel_at_period_end": true, "bare_metal_alert": alert });
        let (status, json) = plan
            .patch(plan.server.fresh_session(&plan.leader), &body)
            .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}: {json}");
    }
    assert_eq!(plan.alert().await, Some(tier()));
    assert_eq!(plan.stripe_writes(), Vec::<Vec<_>>::new());
}

// Fails if a user API key or a deprecated user API token cancels or resumes a plan, alone or beside
// the alert, or if the alert beside it changes.
#[tokio::test]
async fn only_a_session_cancels_beside_the_alert() {
    let plan = Plan::new(vec![pro_item(), bare_metal_item()]).await;
    let token = seed_token(&plan.server, &plan.leader, "Legacy Token");
    for credential in [bearer(&plan.leader.token), bearer(token.token.as_ref())] {
        for body in [
            json!({ "cancel_at_period_end": true }),
            json!({ "cancel_at_period_end": false }),
            json!({ "cancel_at_period_end": true, "bare_metal_alert": never() }),
            json!({ "cancel_at_period_end": false, "bare_metal_alert": never() }),
        ] {
            let (status, json) = plan.patch(credential.clone(), &body).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{body}: {json}");
            assert_eq!(json["error_code"], "session_required", "{json}");
        }
    }
    assert_eq!(plan.alert().await, Some(tier()));
    assert_eq!(plan.stripe_writes(), Vec::<Vec<_>>::new());
}

// Fails if a session that sends the end and the alert together changes only one of them, or sends
// Stripe more than the end.
#[tokio::test]
async fn a_session_changes_the_end_and_the_alert_at_once() {
    let plan = Plan::new(vec![pro_item(), bare_metal_item()]).await;
    for (cancel, alert) in [(true, amount(30_000)), (false, never())] {
        let body = json!({ "cancel_at_period_end": cancel, "bare_metal_alert": alert });
        let (status, json) = plan
            .patch(plan.server.fresh_session(&plan.leader), &body)
            .await;
        assert_eq!(status, StatusCode::OK, "{body}: {json}");
        assert_eq!(json["cancel_at_period_end"], cancel, "{json}");
        assert_eq!(json["bare_metal_alert"], alert, "{json}");
        assert_eq!(plan.alert().await, Some(alert));
    }
    assert_eq!(
        plan.stripe_writes(),
        [cancel_at_period_end("true"), cancel_at_period_end("false")]
    );
}

// Fails if the alert changes when the end beside it is refused, by the lock on an Enterprise plan or
// by Stripe.
#[tokio::test]
async fn a_refused_end_leaves_the_alert() {
    let plan = Plan::new(vec![deal_item(), bare_metal_item()]).await;
    let body = json!({ "cancel_at_period_end": true, "bare_metal_alert": never() });
    let (status, json) = plan
        .patch(plan.server.fresh_session(&plan.leader), &body)
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{json}");
    assert_eq!(json["error_code"], "enterprise_plan_locked", "{json}");
    assert_eq!(plan.alert().await, Some(tier()));
    assert_eq!(plan.stripe_writes(), Vec::<Vec<_>>::new());

    // Stripe takes no new end for a subscription that has ended.
    plan.bill("canceled", vec![pro_item(), bare_metal_item()]);
    let (status, json) = plan
        .patch(plan.server.fresh_session(&plan.leader), &body)
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{json}");
    assert_eq!(plan.stripe_writes(), [cancel_at_period_end("true")]);
    assert_eq!(plan.alert().await, Some(tier()));
}

// Fails if a body with neither field is refused, does not answer with the plan, or changes the
// alert or the plan's end.
#[tokio::test]
async fn an_empty_body_changes_nothing() {
    let plan = Plan::new(vec![pro_item(), bare_metal_item()]).await;
    let alert = amount(30_000);
    let (status, json) = plan
        .patch(
            plan.server.fresh_session(&plan.leader),
            &json!({ "cancel_at_period_end": true, "bare_metal_alert": alert }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{json}");

    for body in [
        json!({}),
        json!({ "cancel_at_period_end": null, "bare_metal_alert": null }),
    ] {
        let (status, json) = plan.patch(bearer(&plan.leader.token), &body).await;
        assert_eq!(status, StatusCode::OK, "{body}: {json}");
        assert_eq!(
            json["organization"],
            json!(plan.org.uuid.to_string()),
            "{json}"
        );
        assert_eq!(json["cancel_at_period_end"], true, "{json}");
        assert_eq!(json["bare_metal_alert"], alert, "{json}");
    }
    assert_eq!(plan.alert().await, Some(alert));
    assert_eq!(plan.stripe_writes(), [cancel_at_period_end("true")]);
}

// Fails if the plan or its usage shows an alert while the plan has no price above zero for a runner
// minute, or if the alert that was set is gone once it has one again.
#[tokio::test]
async fn the_alert_needs_a_runner_minute_price() {
    let plan = Plan::new(vec![pro_item(), bare_metal_item()]).await;
    let (status, json) = plan
        .patch(
            bearer(&plan.leader.token),
            &json!({ "bare_metal_alert": amount(30_000) }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{json}");

    let free = stub::item(&stub::price("price_bare_metal", BARE_METAL_PRODUCT, "0"));
    for items in [vec![pro_item()], vec![pro_item(), free]] {
        plan.bill("active", items);
        assert_eq!(plan.alert().await, None);
        let (status, json) = plan
            .patch(
                plan.server.fresh_session(&plan.leader),
                &json!({ "cancel_at_period_end": true }),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{json}");
        assert_eq!(json.get("bare_metal_alert"), None, "{json}");
    }

    plan.bill("active", vec![pro_item(), bare_metal_item()]);
    assert_eq!(plan.alert().await, Some(amount(30_000)));
}

// Fails if an organization with a Self-Hosted license or with no plan sets an alert, shows one, or
// is refused in words that name only the plan's end.
#[tokio::test]
async fn only_a_metered_plan_has_an_alert() {
    let plan = Plan::new(vec![pro_item(), bare_metal_item()]).await;
    let body = json!({ "bare_metal_alert": never() });
    let free = plan.server.create_org(&plan.leader, "Alert Free Org").await;
    let (status, json) = patch(&plan.server, &free, bearer(&plan.leader.token), &body).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{json}");

    let deal = plan.server.create_org(&plan.leader, "Alert Deal Org").await;
    let now = plan.server.now();
    insert_licensed_plan(
        &plan.server,
        &deal,
        "sub_deal",
        &sign_license(deal.uuid, 500, now, after(now, 365 * DAY)),
    );
    plan.stub.set_subscription(stub::self_hosted_deal(
        "sub_deal",
        "active",
        &deal.uuid.to_string(),
    ));
    for body in [body, json!({})] {
        let (status, json) = patch(&plan.server, &deal, bearer(&plan.leader.token), &body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{json}");
        assert_eq!(json["error_code"], "no_metered_plan", "{json}");
        let message = json["message"].as_str().expect("No message");
        assert!(!message.contains("cancel"), "{message}");
    }
    let (status, json) = get(&plan.server, &deal, &plan.leader, "plan").await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json.get("bare_metal_alert"), None, "{json}");
    let (status, json) = get(&plan.server, &deal, &plan.leader, "usage").await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["plan"].get("bare_metal_alert"), None, "{json}");
}
