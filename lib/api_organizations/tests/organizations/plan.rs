#![expect(
    clippy::tests_outside_test_module,
    clippy::uninlined_format_args,
    reason = "integration test file"
)]
//! Integration tests for organization plan endpoint.
//!
//! NOTE: The organization plan endpoints are registered only on Bencher Cloud
//! (`is_bencher_cloud` in `lib.rs`), so the default test harness returns 404 for
//! them. `TestServer::new_with_cloud_routes` registers them without a biller,
//! which is enough to reach each endpoint's credential gate. DELETE uses the
//! same `AdminUser` extractor tested by `organizations_hard_delete_requires_admin`.

use bencher_api_tests::TestServer;
#[cfg(feature = "plus")]
use bencher_api_tests::{
    TestOrg, TestUser,
    helpers::insert_metered_plan,
    stripe_stub::{StripeStub, StubObjects},
};
use http::StatusCode;

// GET /v0/organizations/{organization}/plan - view plan, a route only Bencher Cloud serves
// Fails if the plan route is served off Bencher Cloud, or if Bencher Cloud answers an organization
// with no plan with anything but a 404.
#[cfg(feature = "plus")]
#[tokio::test]
async fn plan_get() {
    let server = TestServer::new().await;
    let user = server.signup("Test User", "planget@example.com").await;
    let org = server.create_org(&user, "Plan Org").await;
    let (status, _body) = get_plan(&server, &org, Some(&user)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let stub = StripeStub::new(StubObjects::default()).await;
    let server = TestServer::new_with_stripe(&stub).await;
    let user = server.signup("Test User", "planget@example.com").await;
    let org = server.create_org(&user, "Plan Org").await;
    let (status, body) = get_plan(&server, &org, Some(&user)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(body.contains("Plan ("), "{body}");
}

// GET /v0/organizations/{organization}/plan - requires auth
// Fails if Bencher Cloud's plan is read without a credential.
#[cfg(feature = "plus")]
#[tokio::test]
async fn plan_requires_auth() {
    let server = TestServer::new_with_cloud_routes().await;
    let user = server.signup("Test User", "planauth@example.com").await;
    let org = server.create_org(&user, "Plan Auth Org").await;

    let (status, _body) = get_plan(&server, &org, None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[cfg(feature = "plus")]
#[expect(clippy::expect_used, reason = "test helper")]
async fn get_plan(
    server: &TestServer,
    org: &TestOrg,
    user: Option<&TestUser>,
) -> (StatusCode, String) {
    let org_slug: &str = org.slug.as_ref();
    let mut request = server
        .client
        .get(server.api_url(&format!("/v0/organizations/{}/plan", org_slug)));
    if let Some(user) = user {
        request = request.header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        );
    }
    let resp = request.send().await.expect("Request failed");
    let status = resp.status();
    (status, resp.text().await.expect("Failed to read body"))
}

// GET /v0/organizations/{organization}/plan - not found org
#[tokio::test]
async fn plan_org_not_found() {
    let server = TestServer::new().await;
    let user = server.signup("Test User", "plannotfound@example.com").await;

    let resp = server
        .client
        .get(server.api_url("/v0/organizations/nonexistent-org/plan"))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .send()
        .await
        .expect("Request failed");

    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
}

// Fails if plan PATCH accepts a user API key or a deprecated user API token, or refuses a user session.
#[cfg(feature = "plus")]
#[tokio::test]
async fn plan_patch_requires_session() {
    use bencher_api_tests::helpers::seed_token;
    use bencher_json::JsonUserKeyCreated;

    let server = TestServer::new_with_cloud_routes().await;
    let user = server
        .signup("Test User", "planpatchsession@example.com")
        .await;
    let org = server.create_org(&user, "Plan Session Org").await;
    let api_token = seed_token(&server, &user, "Legacy Token");

    let org_slug: &str = org.slug.as_ref();
    let body = serde_json::json!({"cancel_at_period_end": true});
    let resp = server
        .client
        .patch(server.api_url(&format!("/v0/organizations/{}/plan", org_slug)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&api_token.token),
        )
        .json(&body)
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);

    let user_slug: &str = user.slug.as_ref();
    let resp = server
        .client
        .post(server.api_url(&format!("/v0/users/{}/keys", user_slug)))
        .headers(server.fresh_session(&user))
        .json(&serde_json::json!({"name": "plan-key"}))
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::CREATED);
    let created: JsonUserKeyCreated = resp.json().await.expect("Failed to parse user key");
    let resp = server
        .client
        .patch(server.api_url(&format!("/v0/organizations/{}/plan", org_slug)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(created.key.as_ref()),
        )
        .json(&body)
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);

    // A user session passes the gate and reaches the missing biller.
    let resp = server
        .client
        .patch(server.api_url(&format!("/v0/organizations/{}/plan", org_slug)))
        .headers(server.fresh_session(&user))
        .json(&body)
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::LOCKED);
}

// Fails if plan POST accepts a user API key or a deprecated user API token, or refuses a user
// session.
#[cfg(feature = "plus")]
#[tokio::test]
async fn plan_post_requires_session() {
    use bencher_api_tests::{bearer, helpers::seed_token};

    let server = TestServer::new_with_cloud_routes().await;
    let user = server
        .signup("Test User", "planpostsession@example.com")
        .await;
    let org = server.create_org(&user, "Plan Post Session Org").await;
    let api_token = seed_token(&server, &user, "Legacy Token");
    let key = server.create_user_key(&user, "plan-key").await;

    let org_slug: &str = org.slug.as_ref();
    let body = serde_json::json!({"checkout": "cs_test", "level": "pro"});
    let post = |credential| {
        server
            .client
            .post(server.api_url(&format!("/v0/organizations/{}/plan", org_slug)))
            .headers(credential)
            .json(&body)
            .send()
    };
    for credential in [bearer(api_token.token.as_ref()), bearer(key.as_ref())] {
        let resp = post(credential).await.expect("Request failed");
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);
    }

    // A user session passes the gate and reaches the missing biller.
    let resp = post(server.fresh_session(&user))
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::LOCKED);
}

// Fails if a plan delete by the ID of a plan that another request deleted answers a success.
#[cfg(feature = "plus")]
#[tokio::test]
async fn plan_deleted_since_its_read_is_not_found() {
    let stub = StripeStub::new(StubObjects::default()).await;
    let server = TestServer::new_with_stripe(&stub).await;
    // First signup is admin
    let admin = server.signup("Admin User", "plangone@example.com").await;
    let org = server.create_org(&admin, "Plan Gone Org").await;
    insert_metered_plan(&server, &org, "sub_gone");
    let delete = || {
        server
            .client
            .delete(server.api_url(&format!("/v0/organizations/{}/plan?remote=false", org.uuid)))
            .headers(server.fresh_session(&admin))
    };

    let responses = server
        .send_behind_the_writer(vec![vec![delete()], vec![delete()]])
        .await;

    let statuses: Vec<_> = responses.iter().map(|(status, _)| *status).collect();
    assert_eq!(
        statuses,
        [StatusCode::NO_CONTENT, StatusCode::NOT_FOUND],
        "{responses:?}"
    );
}

#[cfg(feature = "plus")]
#[expect(clippy::expect_used, reason = "test helpers")]
mod portal {
    use bencher_api_tests::{
        TestOrg, TestServer, bearer,
        helpers::{base_timestamp, grant_organization_role, seed_token},
    };
    use bencher_rbac::organization::Role;
    use bencher_schema::schema;
    use diesel::{ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _};
    use http::{HeaderMap, StatusCode};

    async fn post_portal(server: &TestServer, org: &TestOrg, credential: HeaderMap) -> StatusCode {
        let org_slug: &str = org.slug.as_ref();
        server
            .client
            .post(server.api_url(&format!("/v0/organizations/{org_slug}/plan/portal")))
            .headers(credential)
            .send()
            .await
            .expect("Request failed")
            .status()
    }

    fn organization_id(server: &TestServer, org: &TestOrg) -> i32 {
        schema::organization::table
            .filter(schema::organization::uuid.eq(org.uuid.to_string()))
            .select(schema::organization::id)
            .first(&mut server.db_conn())
            .expect("Failed to get organization ID")
    }

    /// A metered plan row for `subscription`, with no Stripe subscription behind it.
    pub(super) fn insert_plan(server: &TestServer, org: &TestOrg, subscription: &str) {
        let now = base_timestamp();
        diesel::insert_into(schema::plan::table)
            .values((
                schema::plan::organization_id.eq(organization_id(server, org)),
                schema::plan::metered_plan.eq(subscription),
                schema::plan::bare_metal_alert.eq(0),
                schema::plan::created.eq(&now),
                schema::plan::modified.eq(&now),
            ))
            .execute(&mut server.db_conn())
            .expect("Failed to insert plan");
    }

    // Fails if the portal is served without Bencher Cloud's plan routes.
    #[tokio::test]
    async fn plan_portal_is_cloud_only() {
        let server = TestServer::new().await;
        let user = server.signup("Test User", "portalcloud@example.com").await;
        let org = server.create_org(&user, "Portal Cloud Org").await;
        insert_plan(&server, &org, "sub_portal");

        assert_eq!(
            post_portal(&server, &org, server.fresh_session(&user)).await,
            StatusCode::NOT_FOUND
        );
    }

    // Fails if the portal opens for a user API key or a deprecated user API token.
    #[tokio::test]
    async fn plan_portal_requires_session() {
        let server = TestServer::new_with_cloud_routes().await;
        let user = server
            .signup("Test User", "portalsession@example.com")
            .await;
        let org = server.create_org(&user, "Portal Session Org").await;
        insert_plan(&server, &org, "sub_portal");
        let api_token = seed_token(&server, &user, "Legacy Token");
        assert_eq!(
            post_portal(&server, &org, bearer(api_token.token.as_ref())).await,
            StatusCode::FORBIDDEN
        );

        let user_slug: &str = user.slug.as_ref();
        let resp = server
            .client
            .post(server.api_url(&format!("/v0/users/{user_slug}/keys")))
            .headers(server.fresh_session(&user))
            .json(&serde_json::json!({"name": "portal-key"}))
            .send()
            .await
            .expect("Request failed");
        assert_eq!(resp.status(), StatusCode::CREATED);
        let created: bencher_json::JsonUserKeyCreated =
            resp.json().await.expect("Failed to parse user key");
        assert_eq!(
            post_portal(&server, &org, bearer(created.key.as_ref())).await,
            StatusCode::FORBIDDEN
        );
    }

    // Fails if the portal opens for anyone who cannot manage the organization.
    #[tokio::test]
    async fn plan_portal_requires_manage() {
        let server = TestServer::new_with_cloud_routes().await;
        let leader = server.signup("Test User", "portalleader@example.com").await;
        let org = server.create_org(&leader, "Portal Manage Org").await;
        insert_plan(&server, &org, "sub_portal");
        let outsider = server
            .signup("Outsider", "portaloutsider@example.com")
            .await;
        assert_eq!(
            post_portal(&server, &org, server.fresh_session(&outsider)).await,
            StatusCode::FORBIDDEN
        );

        let member = server.signup("Member", "portalmember@example.com").await;
        grant_organization_role(&server, &member, &org, Role::Member);
        assert_eq!(
            post_portal(&server, &org, server.fresh_session(&member)).await,
            StatusCode::FORBIDDEN
        );
    }

    // Fails if an organization without a plan reaches Stripe, or one with a plan never does.
    #[tokio::test]
    async fn plan_portal_needs_a_plan() {
        let server = TestServer::new_with_cloud_routes().await;
        let user = server.signup("Test User", "portalplan@example.com").await;
        let org = server.create_org(&user, "Portal Plan Org").await;
        assert_eq!(
            post_portal(&server, &org, server.fresh_session(&user)).await,
            StatusCode::NOT_FOUND
        );

        insert_plan(&server, &org, "sub_portal");
        // The test server has no biller, so a request that gets this far is refused there.
        assert_eq!(
            post_portal(&server, &org, server.fresh_session(&user)).await,
            StatusCode::LOCKED
        );
    }
}

// POST /v0/organizations/{organization}/plan takes a self-serve checkout return or a
// subscription that a server admin attaches. The test server has no biller, so a request
// that passes every check before Stripe is refused there with 423.
#[cfg(feature = "plus")]
#[expect(clippy::expect_used, reason = "test helpers")]
mod attach {
    use bencher_api_tests::{
        TestOrg, TestServer, TestUser, bearer, helpers::grant_organization_role, session_cookie,
    };
    use bencher_json::DateTime;
    use bencher_rbac::organization::Role;
    use http::{HeaderMap, HeaderValue, StatusCode, header::COOKIE};

    use super::portal::insert_plan;

    async fn post_plan(
        server: &TestServer,
        org: &TestOrg,
        credential: HeaderMap,
        body: &serde_json::Value,
    ) -> (StatusCode, serde_json::Value) {
        let org_slug: &str = org.slug.as_ref();
        let resp = server
            .client
            .post(server.api_url(&format!("/v0/organizations/{org_slug}/plan")))
            .headers(credential)
            .json(body)
            .send()
            .await
            .expect("Request failed");
        let status = resp.status();
        let text = resp.text().await.expect("Failed to read response");
        (status, serde_json::from_str(&text).unwrap_or_default())
    }

    /// The headers of a request from the console in a session the user signed in to 11 minutes
    /// ago, past the fresh sign-in window.
    fn stale_session(server: &TestServer, user: &TestUser) -> HeaderMap {
        let signed_in = DateTime::try_from(server.context().clock.now().timestamp() - 11 * 60)
            .expect("Invalid time");
        let token = server.session_at(user, signed_in);
        let mut headers = HeaderMap::new();
        headers.insert(
            COOKIE,
            session_cookie(&token)
                .parse()
                .expect("Invalid session cookie"),
        );
        headers.insert("Sec-Fetch-Site", HeaderValue::from_static("same-origin"));
        headers
    }

    // Fails if anyone but a server admin attaches a subscription, even an organization's
    // leader, if a server admin's attach by API key or by a fresh session is refused before
    // Stripe, or if a session that signed in more than 10 minutes ago attaches.
    #[tokio::test]
    async fn plan_attach_subscription_requires_admin() {
        let server = TestServer::new_with_cloud_routes().await;
        // The first user to sign up is the server admin.
        let admin = server.signup("Admin", "planattachadmin@example.com").await;
        let leader = server
            .signup("Leader", "planattachleader@example.com")
            .await;
        let org = server.create_org(&leader, "Plan Attach Org").await;
        let body = serde_json::json!({ "subscription": "sub_test" });

        for credential in [bearer(&leader.token), server.fresh_session(&leader)] {
            assert_eq!(
                post_plan(&server, &org, credential, &body).await.0,
                StatusCode::FORBIDDEN
            );
        }
        for credential in [bearer(&admin.token), server.fresh_session(&admin)] {
            assert_eq!(
                post_plan(&server, &org, credential, &body).await.0,
                StatusCode::LOCKED
            );
        }
        let (status, json) = post_plan(&server, &org, stale_session(&server, &admin), &body).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{json}");
        assert_eq!(json["error_code"], "fresh_sign_in");
    }

    // Fails if an attach reaches Stripe for a subscription that a plan row already holds,
    // since the attach would first name that subscription for another organization.
    #[tokio::test]
    async fn plan_attach_refuses_an_attached_subscription() {
        let server = TestServer::new_with_cloud_routes().await;
        let admin = server
            .signup("Admin", "planattachedadmin@example.com")
            .await;
        let holder = server.create_org(&admin, "Plan Holder Org").await;
        let org = server.create_org(&admin, "Plan Attach Again Org").await;
        insert_plan(&server, &holder, "sub_taken");

        assert_eq!(
            post_plan(
                &server,
                &org,
                bearer(&admin.token),
                &serde_json::json!({ "subscription": "sub_taken" })
            )
            .await
            .0,
            StatusCode::CONFLICT
        );
        assert_eq!(
            post_plan(
                &server,
                &org,
                bearer(&admin.token),
                &serde_json::json!({ "subscription": "sub_free" })
            )
            .await
            .0,
            StatusCode::LOCKED
        );
    }

    // Fails if a checkout return is taken from anyone who cannot manage the organization,
    // or refused from its leader before Stripe.
    #[tokio::test]
    async fn plan_checkout_requires_manage() {
        let server = TestServer::new_with_cloud_routes().await;
        let _admin = server
            .signup("Admin", "plancheckoutadmin@example.com")
            .await;
        let leader = server
            .signup("Leader", "plancheckoutleader@example.com")
            .await;
        let org = server.create_org(&leader, "Plan Checkout Org").await;
        let member = server
            .signup("Member", "plancheckoutmember@example.com")
            .await;
        grant_organization_role(&server, &member, &org, Role::Member);
        let outsider = server
            .signup("Outsider", "plancheckoutoutsider@example.com")
            .await;
        let body = serde_json::json!({ "checkout": "cs_test" });

        assert_eq!(
            post_plan(&server, &org, server.fresh_session(&outsider), &body)
                .await
                .0,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            post_plan(&server, &org, server.fresh_session(&member), &body)
                .await
                .0,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            post_plan(&server, &org, server.fresh_session(&leader), &body)
                .await
                .0,
            StatusCode::LOCKED
        );
    }

    // Fails if a body that gives both a checkout and a subscription, or neither, or a checkout
    // that names a Self-Hosted organization, reaches Stripe, or a return from an earlier console
    // that still names its level, or an attach for a Self-Hosted organization, is refused.
    #[tokio::test]
    async fn plan_body_takes_one_of_checkout_or_subscription() {
        let server = TestServer::new_with_cloud_routes().await;
        let admin = server.signup("Admin", "planbodyadmin@example.com").await;
        let org = server.create_org(&admin, "Plan Body Org").await;
        let self_hosted = bencher_json::OrganizationUuid::new();

        for body in [
            serde_json::json!({ "checkout": "cs_test", "subscription": "sub_test" }),
            serde_json::json!({}),
            serde_json::json!({ "checkout": "" }),
            serde_json::json!({ "checkout": "cs_test", "self_hosted": self_hosted }),
            serde_json::json!({ "subscription": "sub_test", "self_hosted": "not-a-uuid" }),
        ] {
            assert_eq!(
                post_plan(&server, &org, server.fresh_session(&admin), &body)
                    .await
                    .0,
                StatusCode::BAD_REQUEST,
                "{body}"
            );
        }
        for body in [
            serde_json::json!({ "checkout": "cs_test", "level": "pro" }),
            serde_json::json!({ "subscription": "sub_test", "self_hosted": self_hosted }),
        ] {
            assert_eq!(
                post_plan(&server, &org, server.fresh_session(&admin), &body)
                    .await
                    .0,
                StatusCode::LOCKED,
                "{body}"
            );
        }
    }
}

// A Self-Hosted deal: a subscription on the Enterprise product with `series` metadata, which a
// server admin attaches to the Cloud organization that buys it, naming the Self-Hosted
// organization. Every Stripe request goes to the biller's stand-in.
#[cfg(feature = "plus")]
#[expect(clippy::expect_used, clippy::indexing_slicing, reason = "test helpers")]
mod self_hosted {
    use std::{collections::HashMap, sync::Arc};

    use bencher_api_tests::{
        LogCapture, TestOrg, TestServer, TestServerOptions, TestUser,
        license::{
            DAY, cloud_licensor, foreign_licensor, sign_earlier_license, sign_foreign_license,
            sign_license, stripe_cloud_with_licensor,
        },
        stripe_stub::{
            self as stub, ENTERPRISE_PRODUCT, NOW, PRO_PRODUCT, StripeStub, StubObjects,
        },
    };
    use bencher_json::{
        Clock, DateTime, JsonNewProject, JsonPlan, Jwt, OrganizationUuid, Priority,
        organization::usage::JsonUsage, project::Visibility,
    };
    use bencher_license::{GRACE_PERIOD, LicenseClaims, Licensor};
    use bencher_schema::{model::organization::QueryOrganization, schema};
    use diesel::{
        ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _, connection::SimpleConnection as _,
    };
    use http::StatusCode;
    use serde_json::{Value, json};

    use super::portal::insert_plan;

    /// A Self-Hosted deal for a flat fee a year, in a current period from `start` to `end`.
    fn deal(id: &str, status: &str, period: (i64, i64), metadata: Value) -> Value {
        deal_billed_every(id, status, period, metadata, ("year", 1))
    }

    /// A Self-Hosted deal for a flat fee that Stripe bills every `interval_count` of `interval`,
    /// in a current period from `start` to `end`.
    fn deal_billed_every(
        id: &str,
        status: &str,
        (start, end): (i64, i64),
        metadata: Value,
        (interval, interval_count): (&str, u64),
    ) -> Value {
        stub::subscription(
            id,
            status,
            "send_invoice",
            vec![stub::item_in(
                &stub::billed_every(
                    stub::price("price_self_hosted", ENTERPRISE_PRODUCT, "1200000"),
                    interval,
                    interval_count,
                ),
                start,
                end,
            )],
            metadata,
            stub::customer(&json!({}), None),
            None,
        )
    }

    /// A deal whose plan item staff moved to a Pro price, in a current period from `start` to
    /// `end`.
    fn pro_deal(id: &str, status: &str, (start, end): (i64, i64), metadata: Value) -> Value {
        stub::subscription(
            id,
            status,
            "send_invoice",
            vec![stub::item_in(
                &stub::tiered_price(
                    "price_pro",
                    PRO_PRODUCT,
                    "volume",
                    &json!([{ "up_to": null, "flat_amount": 10_000 }]),
                ),
                start,
                end,
            )],
            metadata,
            stub::customer(&json!({}), None),
            None,
        )
    }

    /// The current period of every deal unless a test moves it: a day either side of `NOW`.
    const PERIOD: (i64, i64) = (NOW - DAY, NOW + DAY);

    async fn stripe(subscriptions: Vec<Value>) -> StripeStub {
        StripeStub::new(StubObjects {
            subscriptions: subscriptions
                .into_iter()
                .map(|subscription| {
                    let id = subscription["id"].as_str().expect("No id").to_owned();
                    (id, subscription)
                })
                .collect(),
            sessions: HashMap::new(),
        })
        .await
    }

    fn date(timestamp: i64) -> DateTime {
        DateTime::try_from(timestamp).expect("Invalid test time")
    }

    async fn send(user: &TestUser, request: reqwest::RequestBuilder) -> (StatusCode, String) {
        let resp = request
            .header(
                bencher_json::AUTHORIZATION,
                bencher_json::bearer_header(&user.token),
            )
            .send()
            .await
            .expect("Request failed");
        let status = resp.status();
        (status, resp.text().await.expect("Failed to read body"))
    }

    async fn attach(
        server: &TestServer,
        org: &TestOrg,
        user: &TestUser,
        body: &Value,
    ) -> (StatusCode, String) {
        let org_slug: &str = org.slug.as_ref();
        let request = server
            .client
            .post(server.api_url(&format!("/v0/organizations/{org_slug}/plan")))
            .json(body);
        send(user, request).await
    }

    /// Read `path` under the organization, `""` for the organization itself.
    async fn get(
        server: &TestServer,
        org: &TestOrg,
        user: &TestUser,
        path: &str,
    ) -> (StatusCode, String) {
        let org_slug: &str = org.slug.as_ref();
        let request = server
            .client
            .get(server.api_url(&format!("/v0/organizations/{org_slug}{path}")));
        send(user, request).await
    }

    /// The license key in the organization's plan, read through the API, which must show it.
    async fn plan_license(server: &TestServer, org: &TestOrg, user: &TestUser) -> Jwt {
        let (status, body) = get(server, org, user, "/plan").await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let plan: JsonPlan = serde_json::from_str(&body).expect("Invalid plan");
        plan.license.expect("No license").key
    }

    fn organization_id(server: &TestServer, org: &TestOrg) -> i32 {
        schema::organization::table
            .filter(schema::organization::uuid.eq(org.uuid.to_string()))
            .select(schema::organization::id)
            .first(&mut server.db_conn())
            .expect("Failed to get organization ID")
    }

    /// The organization's plan row: its metered plan, its licensed plan, and its license.
    fn plan_row(
        server: &TestServer,
        org: &TestOrg,
    ) -> (Option<String>, Option<String>, Option<String>) {
        schema::plan::table
            .filter(schema::plan::organization_id.eq(organization_id(server, org)))
            .select((
                schema::plan::metered_plan,
                schema::plan::licensed_plan,
                schema::plan::license,
            ))
            .first(&mut server.db_conn())
            .expect("Failed to get plan")
    }

    /// A licensed plan row for `subscription` that holds `license`, as an earlier attach left it.
    fn insert_licensed_plan(server: &TestServer, org: &TestOrg, subscription: &str, license: &Jwt) {
        let now = server.now();
        diesel::insert_into(schema::plan::table)
            .values((
                schema::plan::organization_id.eq(organization_id(server, org)),
                schema::plan::licensed_plan.eq(subscription),
                schema::plan::license.eq(license),
                schema::plan::bare_metal_alert.eq(0),
                schema::plan::created.eq(&now),
                schema::plan::modified.eq(&now),
            ))
            .execute(&mut server.db_conn())
            .expect("Failed to insert licensed plan");
    }

    /// A license that Bencher Cloud signed for `series` Benchmark Series on the Self-Hosted
    /// `organization`, for a term from `start` to `end`.
    fn license(organization: OrganizationUuid, series: u32, (start, end): (i64, i64)) -> Jwt {
        sign_license(organization, series, date(start), date(end))
    }

    fn claims(license: &Jwt) -> LicenseClaims {
        cloud_licensor().read(license).expect("Invalid license")
    }

    fn writes(stub: &StripeStub) -> usize {
        stub.requests()
            .into_iter()
            .filter(|request| request.method == "POST")
            .count()
    }

    /// The paths of every Stripe request so far.
    fn paths(stub: &StripeStub) -> Vec<String> {
        stub.requests()
            .into_iter()
            .map(|request| request.path)
            .collect()
    }

    // Fails if the attach of a Self-Hosted deal does not sign its first license for the
    // Self-Hosted organization, for the deal's `series`, issued at the start of the current
    // period with a term that ends with it and 30 days of grace after, or does not keep the
    // subscription and the license in the plan row, or gives the Cloud organization that buys it
    // a license or Enterprise.
    #[tokio::test]
    async fn self_hosted_attach_signs_the_first_license() {
        let stub = stripe(vec![deal(
            "sub_self_hosted",
            "active",
            PERIOD,
            json!({ "series": "500" }),
        )])
        .await;
        let server = TestServer::new_with_stripe(&stub).await;
        let admin = server.signup("Admin", "selfhostedsign@example.com").await;
        let org = server.create_org(&admin, "Self-Hosted Buyer Org").await;
        let self_hosted = OrganizationUuid::new();

        let (status, body) = attach(
            &server,
            &org,
            &admin,
            &json!({ "subscription": "sub_self_hosted", "self_hosted": self_hosted }),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        let plan: JsonPlan = serde_json::from_str(&body).expect("Invalid plan");
        let license = plan.license.expect("No license");
        assert_eq!(license.organization, self_hosted);
        assert_eq!(u32::from(license.series), 500);
        assert_eq!(license.issued_at, date(PERIOD.0));
        assert_eq!(license.term_end, date(PERIOD.1));
        assert_eq!(license.expiration, date(PERIOD.1) + GRACE_PERIOD);
        let claims = claims(&license.key);
        assert_eq!(claims.sub, self_hosted);
        assert_eq!(u32::from(claims.ser), 500);
        assert_eq!(claims.iat, PERIOD.0);
        assert_eq!(claims.trm, PERIOD.1);
        assert_eq!(claims.exp, PERIOD.1 + GRACE_PERIOD.num_seconds());
        cloud_licensor()
            .validate_organization(&license.key, self_hosted, date(NOW))
            .expect("The license is not valid for the Self-Hosted organization");

        assert_eq!(
            plan_row(&server, &org),
            (
                None,
                Some("sub_self_hosted".to_owned()),
                Some(license.key.as_ref().to_owned())
            )
        );
        assert_eq!(
            stub.subscription("sub_self_hosted")["metadata"]["organization"],
            json!(org.uuid.to_string())
        );

        // The Cloud organization holds no license, and it is not Enterprise: a private project
        // is refused, as on Free, while a public one is made.
        let (status, body) = get(&server, &org, &admin, "").await;
        let org_json: Value = serde_json::from_str(&body).expect("Invalid organization");
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(org_json.get("license").is_none_or(Value::is_null), "{body}");
        let org_slug: &str = org.slug.as_ref();
        for (visibility, expected) in [
            (Visibility::Private, StatusCode::PAYMENT_REQUIRED),
            (Visibility::Public, StatusCode::CREATED),
        ] {
            let project = JsonNewProject {
                name: format!("Self-Hosted Buyer {visibility:?}")
                    .parse()
                    .expect("Invalid project name"),
                slug: None,
                url: None,
                visibility: Some(visibility),
            };
            let request = server
                .client
                .post(server.api_url(&format!("/v0/organizations/{org_slug}/projects")))
                .json(&project);
            let (status, body) = send(&admin, request).await;
            assert_eq!(status, expected, "{visibility:?}: {body}");
        }
    }

    // Fails if anyone but a server admin attaches a Self-Hosted deal, even the leader of the
    // organization that buys it, or a refusal reaches Stripe.
    #[tokio::test]
    async fn self_hosted_attach_requires_a_server_admin() {
        let stub = stripe(vec![deal(
            "sub_self_hosted",
            "active",
            PERIOD,
            json!({ "series": "500" }),
        )])
        .await;
        let server = TestServer::new_with_stripe(&stub).await;
        let admin = server.signup("Admin", "selfhostedadmin@example.com").await;
        let leader = server
            .signup("Leader", "selfhostedleader@example.com")
            .await;
        let org = server.create_org(&leader, "Self-Hosted Leader Org").await;
        let body =
            json!({ "subscription": "sub_self_hosted", "self_hosted": OrganizationUuid::new() });

        let (status, response) = attach(&server, &org, &leader, &body).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{response}");
        assert!(stub.requests().is_empty());

        let (status, response) = attach(&server, &org, &admin, &body).await;
        assert_eq!(status, StatusCode::CREATED, "{response}");
    }

    // Fails if an attach, for a Self-Hosted deal or for Bencher Cloud, reaches Stripe for a
    // subscription that a plan row already holds, as a Self-Hosted deal or as a Bencher Cloud plan,
    // or if a Self-Hosted deal attaches to an organization whose plan is still live, or reads or
    // writes the new subscription before it is refused.
    #[tokio::test]
    async fn self_hosted_attach_refuses_an_attached_subscription() {
        let series = json!({ "series": "500" });
        let stub = stripe(vec![
            deal("sub_free", "active", PERIOD, series.clone()),
            deal("sub_next", "active", PERIOD, series.clone()),
            deal("sub_licensed", "active", PERIOD, series.clone()),
            deal("sub_metered", "active", PERIOD, series),
        ])
        .await;
        let server = TestServer::new_with_stripe(&stub).await;
        let admin = server.signup("Admin", "selfhostedtaken@example.com").await;
        let licensed = server.create_org(&admin, "Self-Hosted Licensed Org").await;
        let metered = server.create_org(&admin, "Self-Hosted Metered Org").await;
        let org = server.create_org(&admin, "Self-Hosted Again Org").await;
        let self_hosted = OrganizationUuid::new();
        insert_licensed_plan(
            &server,
            &licensed,
            "sub_licensed",
            &license(self_hosted, 500, PERIOD),
        );
        insert_plan(&server, &metered, "sub_metered");

        for subscription in ["sub_licensed", "sub_metered"] {
            for body in [
                json!({ "subscription": subscription, "self_hosted": self_hosted }),
                json!({ "subscription": subscription }),
            ] {
                let (status, response) = attach(&server, &org, &admin, &body).await;
                assert_eq!(status, StatusCode::CONFLICT, "{body}: {response}");
            }
        }
        assert!(stub.requests().is_empty());

        // An organization whose plan is still live refuses another, having read only the status
        // of its own subscription.
        for (holder, held) in [(&licensed, "sub_licensed"), (&metered, "sub_metered")] {
            let (status, response) = attach(
                &server,
                holder,
                &admin,
                &json!({ "subscription": "sub_next", "self_hosted": OrganizationUuid::new() }),
            )
            .await;
            assert_eq!(status, StatusCode::CONFLICT, "{held}: {response}");
        }
        assert_eq!(
            paths(&stub),
            [
                "/v1/subscriptions/sub_licensed",
                "/v1/subscriptions/sub_metered"
            ]
        );

        let (status, response) = attach(
            &server,
            &org,
            &admin,
            &json!({ "subscription": "sub_free", "self_hosted": OrganizationUuid::new() }),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{response}");
    }

    // Fails if a Pro subscription, a deal without a count in its `series` metadata, a canceled
    // deal, an incomplete deal, or a deal whose current period has already ended attaches as a
    // Self-Hosted deal, is refused with anything but a 400 that says why, or leaves a plan row or
    // a write to Stripe behind.
    #[tokio::test]
    async fn self_hosted_attach_refusals_say_why() {
        let pro = stub::subscription(
            "sub_pro",
            "active",
            "charge_automatically",
            vec![
                stub::item(&stub::tiered_price(
                    "price_pro",
                    PRO_PRODUCT,
                    "volume",
                    &json!([{ "up_to": null, "flat_amount": 10_000 }]),
                )),
                stub::item(&stub::price(
                    "price_bare_metal",
                    stub::BARE_METAL_PRODUCT,
                    "1.6666666667",
                )),
            ],
            json!({ "series": "500" }),
            stub::customer(&json!({}), None),
            None,
        );
        let stub = stripe(vec![
            pro,
            deal("sub_no_series", "active", PERIOD, json!({})),
            deal("sub_bad_series", "active", PERIOD, json!({ "series": "0" })),
            deal(
                "sub_canceled",
                "canceled",
                PERIOD,
                json!({ "series": "500" }),
            ),
            deal(
                "sub_ended",
                "active",
                (NOW, NOW),
                json!({ "series": "500" }),
            ),
            deal(
                "sub_incomplete",
                "incomplete",
                PERIOD,
                json!({ "series": "500" }),
            ),
        ])
        .await;
        let server = TestServer::new_with_stripe(&stub).await;
        let admin = server
            .signup("Admin", "selfhostedrefused@example.com")
            .await;
        let org = server.create_org(&admin, "Self-Hosted Refused Org").await;

        for (subscription, says) in [
            ("sub_pro", "Enterprise product"),
            ("sub_no_series", "`series` metadata"),
            ("sub_bad_series", "`series` metadata is not a whole number"),
            ("sub_canceled", "is Canceled"),
            ("sub_ended", "already ended"),
            ("sub_incomplete", "is Incomplete"),
        ] {
            let (status, body) = attach(
                &server,
                &org,
                &admin,
                &json!({ "subscription": subscription, "self_hosted": OrganizationUuid::new() }),
            )
            .await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{subscription}: {body}");
            assert!(body.contains(says), "{subscription}: {body}");
        }
        assert_eq!(writes(&stub), 0);
        let (status, _) = get(&server, &org, &admin, "/plan").await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    // Fails if a Self-Hosted deal whose price bills every month or every two years attaches, is
    // refused with anything but a 400 that says a Self-Hosted license is sold yearly, or leaves a
    // plan row or a write to Stripe behind, if the same deal billed once a year does not attach
    // with its license, or if a Bencher Cloud Enterprise plan stops attaching billed every month
    // or once a year.
    #[tokio::test]
    async fn self_hosted_attach_needs_a_yearly_price() {
        let series = json!({ "series": "500" });
        let cloud = |id: &str, interval: &str| {
            stub::subscription(
                id,
                "active",
                "send_invoice",
                vec![
                    stub::item(&stub::billed_every(
                        stub::price("price_deal", ENTERPRISE_PRODUCT, "250000"),
                        interval,
                        1,
                    )),
                    stub::item(&stub::price(
                        "price_bare_metal",
                        stub::BARE_METAL_PRODUCT,
                        "3.3333333333",
                    )),
                ],
                json!({}),
                stub::customer(&json!({}), None),
                None,
            )
        };
        let stub = stripe(vec![
            deal_billed_every(
                "sub_monthly",
                "active",
                PERIOD,
                series.clone(),
                ("month", 1),
            ),
            deal_billed_every(
                "sub_biennial",
                "active",
                PERIOD,
                series.clone(),
                ("year", 2),
            ),
            deal("sub_yearly", "active", PERIOD, series),
            cloud("sub_cloud_monthly", "month"),
            cloud("sub_cloud_yearly", "year"),
        ])
        .await;
        let server = TestServer::new_with_stripe(&stub).await;
        let admin = server.signup("Admin", "selfhostedyearly@example.com").await;
        let org = server.create_org(&admin, "Self-Hosted Yearly Org").await;

        for subscription in ["sub_monthly", "sub_biennial"] {
            let (status, body) = attach(
                &server,
                &org,
                &admin,
                &json!({ "subscription": subscription, "self_hosted": OrganizationUuid::new() }),
            )
            .await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{subscription}: {body}");
            assert!(
                body.contains("a Self-Hosted license is sold yearly"),
                "{subscription}: {body}"
            );
        }
        assert_eq!(writes(&stub), 0);
        let (status, _) = get(&server, &org, &admin, "/plan").await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        let self_hosted = OrganizationUuid::new();
        let (status, body) = attach(
            &server,
            &org,
            &admin,
            &json!({ "subscription": "sub_yearly", "self_hosted": self_hosted }),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        let plan: JsonPlan = serde_json::from_str(&body).expect("Invalid plan");
        assert_eq!(
            plan.license.map(|license| license.organization),
            Some(self_hosted)
        );

        for (subscription, label) in [
            ("sub_cloud_monthly", "Monthly"),
            ("sub_cloud_yearly", "Yearly"),
        ] {
            let cloud_org = server
                .create_org(&admin, &format!("Cloud {label} Enterprise Org"))
                .await;
            let (status, body) = attach(
                &server,
                &cloud_org,
                &admin,
                &json!({ "subscription": subscription }),
            )
            .await;
            assert_eq!(status, StatusCode::CREATED, "{subscription}: {body}");
        }
    }

    /// A server whose clock is frozen at `NOW`, the time in the stand-in's fixtures, with a
    /// Cloud organization that holds a licensed plan for `subscription` and `held`.
    async fn licensed_server(
        stub: &StripeStub,
        label: &str,
        subscription: &str,
        held: &Jwt,
    ) -> (TestServer, TestUser, TestOrg) {
        let (server, admin, org, _log) =
            logged_licensed_server(stub, label, subscription, held).await;
        (server, admin, org)
    }

    /// [`licensed_server`], with every line the server logs.
    async fn logged_licensed_server(
        stub: &StripeStub,
        label: &str,
        subscription: &str,
        held: &Jwt,
    ) -> (TestServer, TestUser, TestOrg, LogCapture) {
        logged_licensed_server_with_licensor(stub, cloud_licensor(), label, subscription, held)
            .await
    }

    /// [`logged_licensed_server`], whose Bencher Cloud signs licenses with `licensor`.
    async fn logged_licensed_server_with_licensor(
        stub: &StripeStub,
        licensor: Licensor,
        label: &str,
        subscription: &str,
        held: &Jwt,
    ) -> (TestServer, TestUser, TestOrg, LogCapture) {
        let now = date(NOW);
        let log = LogCapture::default();
        let server = TestServer::new_with_options(TestServerOptions {
            cloud_routes: true,
            clock: Some(Clock::Custom(Arc::new(move || now))),
            log: Some(log.logger()),
            cloud: Some(stripe_cloud_with_licensor(stub, licensor)),
            ..TestServerOptions::default()
        })
        .await;
        let admin = server
            .signup("Admin", &format!("selfhosted{label}@example.com"))
            .await;
        let org = server
            .create_org(&admin, &format!("Self-Hosted {label} Org"))
            .await;
        insert_licensed_plan(&server, &org, subscription, held);
        // Every write of a plan's license, counted, since a license signed again for the same
        // claims has the same key.
        server
            .db_conn()
            .batch_execute(
                "CREATE TABLE license_write (id INTEGER PRIMARY KEY);
                CREATE TRIGGER license_written AFTER UPDATE OF license ON plan
                BEGIN INSERT INTO license_write (id) VALUES (NULL); END;",
            )
            .expect("Failed to count license writes");
        (server, admin, org, log)
    }

    /// How many times a plan's license has been written since [`licensed_server`] made it.
    fn license_writes(server: &TestServer) -> i64 {
        diesel::dsl::sql::<diesel::sql_types::BigInt>("SELECT COUNT(*) FROM license_write")
            .get_result(&mut server.db_conn())
            .expect("Failed to count license writes")
    }

    // Fails if a read of a licensed plan whose subscription renewed does not sign and store a
    // license for the new term, for the same Self-Hosted organization and count, issued at the
    // start of the new period, signs again on the next read when nothing has changed since, or
    // writes the license of another plan.
    #[tokio::test]
    async fn licensed_plan_read_signs_a_renewal() {
        let self_hosted = OrganizationUuid::new();
        let held = license(self_hosted, 500, PERIOD);
        let renewed = (NOW + DAY, NOW + 366 * DAY);
        let stub = stripe(vec![deal("sub_renewed", "active", renewed, json!({}))]).await;
        let (server, admin, org) = licensed_server(&stub, "renewed", "sub_renewed", &held).await;
        let mut subscription = stub.subscription("sub_renewed");
        subscription["metadata"] = json!({ "series": "500", "organization": org.uuid.to_string() });
        stub.set_subscription(subscription);
        // Another organization's licensed plan, which the renewal leaves alone.
        let other = server
            .create_org(&admin, "Self-Hosted renewed Other Org")
            .await;
        let other_license = license(OrganizationUuid::new(), 250, PERIOD);
        insert_licensed_plan(&server, &other, "sub_other", &other_license);

        let key = plan_license(&server, &org, &admin).await;
        assert_ne!(key, held);
        let claims = claims(&key);
        assert_eq!(claims.sub, self_hosted);
        assert_eq!(u32::from(claims.ser), 500);
        assert_eq!(claims.iat, renewed.0);
        assert_eq!(claims.trm, renewed.1);
        assert_eq!(plan_row(&server, &org).2, Some(key.as_ref().to_owned()));
        assert_eq!(license_writes(&server), 1);

        assert_eq!(plan_license(&server, &org, &admin).await, key);
        assert_eq!(plan_row(&server, &org).2, Some(key.as_ref().to_owned()));
        assert_eq!(license_writes(&server), 1);
        assert_eq!(writes(&stub), 0);
        assert_eq!(
            plan_row(&server, &other).2,
            Some(other_license.as_ref().to_owned())
        );
    }

    // Fails if a read that signs a renewal for a plan that another request deleted answers a
    // conflict.
    #[tokio::test]
    async fn licensed_plan_deleted_since_its_read_is_not_found() {
        let held = license(OrganizationUuid::new(), 500, PERIOD);
        let renewed = (NOW + DAY, NOW + 366 * DAY);
        let stub = stripe(vec![deal("sub_gone", "active", renewed, json!({}))]).await;
        let (server, admin, org) = licensed_server(&stub, "gone", "sub_gone", &held).await;
        let mut subscription = stub.subscription("sub_gone");
        subscription["metadata"] = json!({ "series": "500", "organization": org.uuid.to_string() });
        stub.set_subscription(subscription);
        let url = server.api_url(&format!("/v0/organizations/{}/plan", org.uuid));
        let delete = server
            .client
            .delete(format!("{url}?remote=false"))
            .headers(server.fresh_session(&admin));
        let read = server.client.get(url).headers(server.fresh_session(&admin));

        let responses = server
            .send_behind_the_writer(vec![vec![delete], vec![read]])
            .await;

        let statuses: Vec<_> = responses.iter().map(|(status, _)| *status).collect();
        assert_eq!(
            statuses,
            [StatusCode::NO_CONTENT, StatusCode::NOT_FOUND],
            "{responses:?}"
        );
    }

    // Fails if a read of a licensed plan whose `series` metadata changed in the term does not
    // sign and store a license for the new count with the same term.
    #[tokio::test]
    async fn licensed_plan_read_signs_an_upsell() {
        let self_hosted = OrganizationUuid::new();
        let held = license(self_hosted, 500, PERIOD);
        let stub = stripe(vec![deal("sub_upsold", "active", PERIOD, json!({}))]).await;
        let (server, admin, org) = licensed_server(&stub, "upsold", "sub_upsold", &held).await;
        let mut subscription = stub.subscription("sub_upsold");
        subscription["metadata"] = json!({ "series": "750", "organization": org.uuid.to_string() });
        stub.set_subscription(subscription);

        let key = plan_license(&server, &org, &admin).await;
        let claims = claims(&key);
        assert_eq!(claims.sub, self_hosted);
        assert_eq!(u32::from(claims.ser), 750);
        assert_eq!(claims.iat, PERIOD.0);
        assert_eq!(claims.trm, PERIOD.1);
        assert_eq!(plan_row(&server, &org).2, Some(key.as_ref().to_owned()));
        assert_eq!(license_writes(&server), 1);
    }

    // Fails if a read of a licensed plan signs a new license when nothing changed, when the
    // subscription is canceled or in another status that is not active though its period moved
    // on, or when its period ends before the term of the license held, whatever its count.
    #[tokio::test]
    async fn licensed_plan_read_keeps_the_license() {
        let self_hosted = OrganizationUuid::new();
        let held = license(self_hosted, 500, PERIOD);
        let renewed = (NOW + DAY, NOW + 366 * DAY);
        let earlier = (NOW - 2 * DAY, NOW);
        for (label, status, period, series) in [
            ("same", "active", PERIOD, "500"),
            ("canceled", "canceled", renewed, "500"),
            ("pastdue", "past_due", renewed, "500"),
            ("unpaid", "unpaid", renewed, "750"),
            ("paused", "paused", renewed, "500"),
            ("earlier", "active", earlier, "750"),
        ] {
            let stub = stripe(vec![deal("sub_kept", status, period, json!({}))]).await;
            let (server, admin, org) = licensed_server(&stub, label, "sub_kept", &held).await;
            let mut subscription = stub.subscription("sub_kept");
            subscription["metadata"] =
                json!({ "series": series, "organization": org.uuid.to_string() });
            stub.set_subscription(subscription);

            assert_eq!(plan_license(&server, &org, &admin).await, held, "{label}");
            assert_eq!(
                plan_row(&server, &org).2,
                Some(held.as_ref().to_owned()),
                "{label}"
            );
            assert_eq!(license_writes(&server), 0, "{label}");
        }
    }

    // Fails if two reads at once of a licensed plan whose subscription renewed store anything but
    // one valid license for the new term, or show anything but that license, or both write it
    // when they overlap.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn licensed_plan_reads_at_once_store_one_license() {
        let self_hosted = OrganizationUuid::new();
        let held = license(self_hosted, 500, PERIOD);
        let renewed = (NOW + DAY, NOW + 366 * DAY);
        let stub = stripe(vec![deal("sub_twice", "active", renewed, json!({}))]).await;
        let (server, admin, org) = licensed_server(&stub, "twice", "sub_twice", &held).await;
        let mut subscription = stub.subscription("sub_twice");
        subscription["metadata"] = json!({ "series": "500", "organization": org.uuid.to_string() });
        stub.set_subscription(subscription);

        let (first, second) = tokio::join!(
            plan_license(&server, &org, &admin),
            plan_license(&server, &org, &admin)
        );
        assert_eq!(first, second);
        let stored = plan_row(&server, &org).2.expect("No license");
        assert_eq!(stored, first.as_ref().to_owned());
        let claims = claims(&first);
        assert_eq!(claims.trm, renewed.1);
        cloud_licensor()
            .validate_organization(&first, self_hosted, date(NOW + 2 * DAY))
            .expect("The stored license is not valid");
        assert_eq!(license_writes(&server), 1);
    }

    // Fails if a license that Bencher Cloud keeps fails the plan or the usage read once it has
    // expired, as one does after its subscription is canceled, or if the usage does not end at
    // the server's time, by which the console tells an expired license from one in its grace.
    #[tokio::test]
    async fn an_expired_license_on_cloud_still_renders() {
        let self_hosted = OrganizationUuid::new();
        let ended = (NOW - 400 * DAY, NOW - 365 * DAY);
        let held = license(self_hosted, 500, ended);
        let stub = stripe(vec![deal("sub_expired", "canceled", ended, json!({}))]).await;
        let (server, admin, org) = licensed_server(&stub, "expired", "sub_expired", &held).await;
        let mut subscription = stub.subscription("sub_expired");
        subscription["metadata"] = json!({ "series": "500", "organization": org.uuid.to_string() });
        stub.set_subscription(subscription);

        let (status, body) = get(&server, &org, &admin, "/plan").await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let plan: JsonPlan = serde_json::from_str(&body).expect("Invalid plan");
        let license = plan.license.expect("No license");
        assert_eq!(license.key, held);
        assert_eq!(license.term_end, date(ended.1));
        assert_eq!(license.expiration, date(ended.1) + GRACE_PERIOD);

        let (status, body) = get(&server, &org, &admin, "/usage").await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let usage: JsonUsage = serde_json::from_str(&body).expect("Invalid usage");
        assert_eq!(
            serde_json::to_value(usage.kind).expect("Invalid kind"),
            json!("cloud_self_hosted_licensed")
        );
        assert_eq!(usage.license.map(|license| license.key), Some(held));
        assert_eq!(usage.start_time, date(ended.0));
        assert_eq!(usage.end_time, date(NOW));
        assert_eq!(license_writes(&server), 0);
    }

    // Fails if a read of a licensed plan whose active subscription cannot be licensed now, for a
    // period that has already ended, without a count in its `series` metadata, off the Enterprise
    // product, or on a price that staff moved to bill every month, at a renewal or for a new
    // count, fails the plan or the usage read, changes the license held, or does not name the
    // subscription and say why in the log, or if a canceled one says anything.
    #[tokio::test]
    async fn licensed_plan_read_keeps_the_license_it_cannot_renew() {
        let self_hosted = OrganizationUuid::new();
        let held = license(self_hosted, 500, (NOW - 40 * DAY, NOW - 10 * DAY));
        let renewed = (NOW, NOW + 30 * DAY);
        for (label, subscription, series, says) in [
            (
                "ended",
                deal("sub_kept", "active", (NOW, NOW - DAY), json!({})),
                Some("500"),
                Some("already ended"),
            ),
            (
                "unseries",
                deal("sub_kept", "active", renewed, json!({})),
                None,
                Some("no `series` metadata"),
            ),
            (
                "badseries",
                deal("sub_kept", "active", renewed, json!({})),
                Some("1,500"),
                Some("BadSeries(\"1,500\")"),
            ),
            (
                "pro",
                pro_deal("sub_kept", "active", renewed, json!({})),
                Some("500"),
                Some("Enterprise product"),
            ),
            (
                "monthly",
                deal_billed_every("sub_kept", "active", renewed, json!({}), ("month", 1)),
                Some("500"),
                Some("a Self-Hosted license is sold yearly"),
            ),
            (
                "monthlyupsell",
                deal_billed_every(
                    "sub_kept",
                    "active",
                    (NOW - 40 * DAY, NOW - 10 * DAY),
                    json!({}),
                    ("month", 1),
                ),
                Some("750"),
                Some("a Self-Hosted license is sold yearly"),
            ),
            (
                "lapsed",
                deal("sub_kept", "canceled", (NOW, NOW - DAY), json!({})),
                Some("500"),
                None,
            ),
        ] {
            let stub = stripe(vec![subscription]).await;
            let (server, admin, org, log) =
                logged_licensed_server(&stub, label, "sub_kept", &held).await;
            let mut subscription = stub.subscription("sub_kept");
            subscription["metadata"] = json!({ "organization": org.uuid.to_string() });
            if let Some(series) = series {
                subscription["metadata"]["series"] = json!(series);
            }
            stub.set_subscription(subscription);

            assert_eq!(plan_license(&server, &org, &admin).await, held, "{label}");
            let (status, body) = get(&server, &org, &admin, "/usage").await;
            assert_eq!(status, StatusCode::OK, "{label}: {body}");
            let usage: JsonUsage = serde_json::from_str(&body).expect("Invalid usage");
            assert_eq!(
                usage.license.map(|license| license.key),
                Some(held.clone()),
                "{label}"
            );
            assert_eq!(
                plan_row(&server, &org).2,
                Some(held.as_ref().to_owned()),
                "{label}"
            );
            assert_eq!(license_writes(&server), 0, "{label}");
            let kept = log
                .lines()
                .into_iter()
                .filter(|line| line.contains("signed no new license"))
                .collect::<Vec<_>>();
            if let Some(says) = says {
                assert!(
                    !kept.is_empty()
                        && kept
                            .iter()
                            .all(|line| line.contains("sub_kept") && line.contains(says)),
                    "{label}: {kept:?}"
                );
            } else {
                assert!(kept.is_empty(), "{label}: {kept:?}");
            }
        }
    }

    // Fails if a license that Bencher Cloud keeps, whose key no longer verifies, as after the
    // signing key changes, is not signed again for its own Self-Hosted organization while its
    // subscription is active, with the count and the term that the subscription pays for, not
    // the ones in the license, or fails the plan or the usage read.
    #[tokio::test]
    async fn a_license_that_no_longer_verifies_is_signed_again() {
        let self_hosted = OrganizationUuid::new();
        let held = sign_foreign_license(self_hosted, 250, date(NOW - 40 * DAY), date(PERIOD.1));
        cloud_licensor().read(&held).unwrap_err();
        let stub = stripe(vec![deal("sub_rotated", "active", PERIOD, json!({}))]).await;
        let (server, admin, org) = licensed_server(&stub, "rotated", "sub_rotated", &held).await;
        let mut subscription = stub.subscription("sub_rotated");
        subscription["metadata"] = json!({ "series": "500", "organization": org.uuid.to_string() });
        stub.set_subscription(subscription);

        let key = plan_license(&server, &org, &admin).await;
        let claims = claims(&key);
        assert_eq!(claims.sub, self_hosted);
        assert_eq!(u32::from(claims.ser), 500);
        assert_eq!(claims.iat, PERIOD.0);
        assert_eq!(claims.trm, PERIOD.1);
        assert_eq!(plan_row(&server, &org).2, Some(key.as_ref().to_owned()));
        assert_eq!(license_writes(&server), 1);

        let (status, body) = get(&server, &org, &admin, "/usage").await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let usage: JsonUsage = serde_json::from_str(&body).expect("Invalid usage");
        assert_eq!(usage.license.map(|license| license.key), Some(key));
        assert_eq!(license_writes(&server), 1);
    }

    // Fails if a read that signs a new license with a private key that does not match the public
    // key stores it, fails the plan or the usage read, shows anything but the license held when
    // that one verifies and no license when it does not, or does not say why in the log.
    #[tokio::test]
    async fn a_new_license_that_does_not_verify_is_not_stored() {
        let self_hosted = OrganizationUuid::new();
        let renewed = (NOW + DAY, NOW + 366 * DAY);
        for (label, held, shown) in [
            ("mismatchrenewed", license(self_hosted, 500, PERIOD), true),
            (
                "mismatchrotated",
                sign_foreign_license(self_hosted, 500, date(PERIOD.0), date(PERIOD.1)),
                false,
            ),
        ] {
            let stub = stripe(vec![deal("sub_mismatch", "active", renewed, json!({}))]).await;
            let (server, admin, org, log) = logged_licensed_server_with_licensor(
                &stub,
                foreign_licensor(),
                label,
                "sub_mismatch",
                &held,
            )
            .await;
            let mut subscription = stub.subscription("sub_mismatch");
            subscription["metadata"] =
                json!({ "series": "500", "organization": org.uuid.to_string() });
            stub.set_subscription(subscription);
            let shown = shown.then_some(held.clone());

            let (status, body) = get(&server, &org, &admin, "/plan").await;
            assert_eq!(status, StatusCode::OK, "{label}: {body}");
            let plan: JsonPlan = serde_json::from_str(&body).expect("Invalid plan");
            assert_eq!(plan.license.map(|license| license.key), shown, "{label}");

            let (status, body) = get(&server, &org, &admin, "/usage").await;
            assert_eq!(status, StatusCode::OK, "{label}: {body}");
            let usage: JsonUsage = serde_json::from_str(&body).expect("Invalid usage");
            assert_eq!(usage.license.map(|license| license.key), shown, "{label}");

            assert_eq!(
                plan_row(&server, &org).2,
                Some(held.as_ref().to_owned()),
                "{label}"
            );
            assert_eq!(license_writes(&server), 0, "{label}");
            assert!(
                log.lines()
                    .iter()
                    .any(|line| line.contains("The new license does not verify")),
                "{label}"
            );
        }
    }

    // Fails if a license whose key no longer verifies, and that a read cannot sign again since
    // its subscription is canceled, pays for an earlier term, or has no count in its `series`
    // metadata, or since the license names no organization or term to sign for, fails the plan
    // or the usage read rather than leaving the license out, is written over, is not named in
    // the log, or is said in the log to stay.
    #[tokio::test]
    async fn a_license_that_no_longer_verifies_and_is_not_signed_again_is_left_out() {
        let self_hosted = OrganizationUuid::new();
        let foreign = |(start, end)| sign_foreign_license(self_hosted, 500, date(start), date(end));
        for (label, status, held, series) in [
            ("rotatedcanceled", "canceled", foreign(PERIOD), Some("500")),
            (
                "rotatedearlier",
                "active",
                foreign((NOW, NOW + 400 * DAY)),
                Some("500"),
            ),
            ("rotatedunseries", "active", foreign(PERIOD), None),
            // A key with no organization or term to sign again for.
            (
                "earlierformat",
                "active",
                sign_earlier_license(self_hosted, date(PERIOD.0), date(PERIOD.1)),
                Some("500"),
            ),
        ] {
            let stub = stripe(vec![deal("sub_left", status, PERIOD, json!({}))]).await;
            let (server, admin, org, log) =
                logged_licensed_server(&stub, label, "sub_left", &held).await;
            let mut subscription = stub.subscription("sub_left");
            subscription["metadata"] = json!({ "organization": org.uuid.to_string() });
            if let Some(series) = series {
                subscription["metadata"]["series"] = json!(series);
            }
            stub.set_subscription(subscription);

            let (status, body) = get(&server, &org, &admin, "/plan").await;
            assert_eq!(status, StatusCode::OK, "{label}: {body}");
            let plan: JsonPlan = serde_json::from_str(&body).expect("Invalid plan");
            assert!(plan.license.is_none(), "{label}: {body}");

            let (status, body) = get(&server, &org, &admin, "/usage").await;
            assert_eq!(status, StatusCode::OK, "{label}: {body}");
            let usage: JsonUsage = serde_json::from_str(&body).expect("Invalid usage");
            assert_eq!(
                serde_json::to_value(usage.kind).expect("Invalid kind"),
                json!("cloud_self_hosted_licensed")
            );
            assert!(usage.license.is_none(), "{label}: {body}");
            assert_eq!(usage.end_time, date(NOW), "{label}");

            assert_eq!(
                plan_row(&server, &org).2,
                Some(held.as_ref().to_owned()),
                "{label}"
            );
            assert_eq!(license_writes(&server), 0, "{label}");
            let lines = log.lines();
            assert!(
                lines.iter().any(|line| line.contains("does not verify")),
                "{label}"
            );
            let unsigned = lines
                .iter()
                .filter(|line| line.contains("signed no new license"))
                .collect::<Vec<_>>();
            if series.is_some() {
                assert!(unsigned.is_empty(), "{label}: {unsigned:?}");
            } else {
                assert!(
                    !unsigned.is_empty()
                        && unsigned.iter().all(|line| {
                            line.contains("signed no new license, and the plan shows none")
                                && line.contains("no `series` metadata")
                        }),
                    "{label}: {unsigned:?}"
                );
            }
        }
    }

    // Fails if a licensed plan whose subscription has ended blocks the next attach, which staff
    // make when they sell the next contract as a new subscription, or the next attach keeps the
    // old plan row.
    #[tokio::test]
    async fn a_licensed_plan_whose_subscription_ended_gives_way() {
        let series = json!({ "series": "500" });
        let stub = stripe(vec![
            deal("sub_old", "canceled", PERIOD, series.clone()),
            deal("sub_new", "active", PERIOD, series),
        ])
        .await;
        let server = TestServer::new_with_stripe(&stub).await;
        let admin = server.signup("Admin", "selfhostednext@example.com").await;
        let org = server.create_org(&admin, "Self-Hosted Next Org").await;
        let self_hosted = OrganizationUuid::new();
        insert_licensed_plan(&server, &org, "sub_old", &license(self_hosted, 250, PERIOD));

        let (status, body) = attach(
            &server,
            &org,
            &admin,
            &json!({ "subscription": "sub_new", "self_hosted": self_hosted }),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        let plan: JsonPlan = serde_json::from_str(&body).expect("Invalid plan");
        let key = plan.license.expect("No license").key;
        assert_eq!(
            plan_row(&server, &org),
            (
                None,
                Some("sub_new".to_owned()),
                Some(key.as_ref().to_owned())
            )
        );
    }

    /// The registry priority of `org`, as a registry transfer reads it.
    fn priority(server: &TestServer, org: &TestOrg) -> Priority {
        let mut conn = server.db_conn();
        QueryOrganization::from_uuid(&mut conn, org.uuid)
            .expect("Failed to get organization")
            .oci_bandwidth_priority(&mut conn, &server.context().licensor, server.now())
            .expect("Failed to read priority")
    }

    // Fails if the Bencher Cloud organization that buys a Self-Hosted license gets a paid
    // organization's registry priority from its licensed plan row, or one with a Bencher Cloud
    // plan row does not.
    #[tokio::test]
    async fn a_licensed_plan_row_gives_no_registry_priority() {
        let server = TestServer::new_with_cloud_routes().await;
        let admin = server
            .signup("Admin", "selfhostedpriority@example.com")
            .await;
        let free = server
            .create_org(&admin, "Self-Hosted Free Priority Org")
            .await;
        let licensed = server
            .create_org(&admin, "Self-Hosted Licensed Priority Org")
            .await;
        let metered = server
            .create_org(&admin, "Self-Hosted Metered Priority Org")
            .await;
        insert_licensed_plan(
            &server,
            &licensed,
            "sub_licensed",
            &license(OrganizationUuid::new(), 500, PERIOD),
        );
        insert_plan(&server, &metered, "sub_metered");

        assert_eq!(priority(&server, &free), Priority::Free);
        assert_eq!(priority(&server, &licensed), Priority::Free);
        assert_eq!(priority(&server, &metered), Priority::Plus);
    }

    // Fails if the organization the first license is signed for reads back as another, or the
    // time it is issued moves, between the attach and the next read.
    #[tokio::test]
    async fn self_hosted_attach_then_read_shows_the_same_license() {
        let stub = stripe(vec![deal(
            "sub_then",
            "active",
            PERIOD,
            json!({ "series": "500" }),
        )])
        .await;
        let server = TestServer::new_with_stripe(&stub).await;
        let admin = server.signup("Admin", "selfhostedthen@example.com").await;
        let org = server.create_org(&admin, "Self-Hosted Then Org").await;
        let self_hosted = OrganizationUuid::new();
        let (status, body) = attach(
            &server,
            &org,
            &admin,
            &json!({ "subscription": "sub_then", "self_hosted": self_hosted }),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        let plan: JsonPlan = serde_json::from_str(&body).expect("Invalid plan");
        let attached = plan.license.expect("No license").key;

        assert_eq!(plan_license(&server, &org, &admin).await, attached);
    }
}

// An Enterprise plan on Bencher Cloud, which staff reach by a price swap in Stripe and end in
// Stripe.
#[cfg(feature = "plus")]
#[expect(clippy::expect_used, reason = "test helpers")]
mod enterprise {
    use std::{collections::HashMap, sync::Arc, time::Duration};

    use bencher_api_tests::{
        TestOrg, TestServer, TestServerOptions, TestUser,
        helpers::{insert_licensed_plan, insert_metered_plan, post_series, set_visibility},
        license::{DAY, after, sign_license, stripe_cloud},
        stripe_stub::{self as stub, NOW, StripeStub, StubObjects, deal_item, pro_item},
    };
    use bencher_json::{
        Clock, DateTime, JsonPlan, PlanLevel, organization::plan::ACTIVE_SERIES_METER_NAME,
        project::Visibility,
    };
    use bencher_schema::schema;
    use diesel::{ExpressionMethods as _, RunQueryDsl as _};
    use http::{Method, StatusCode};
    use serde_json::{Value, json};

    async fn send(user: &TestUser, request: reqwest::RequestBuilder) -> (StatusCode, String) {
        let resp = request
            .header(
                bencher_json::AUTHORIZATION,
                bencher_json::bearer_header(&user.token),
            )
            .send()
            .await
            .expect("Request failed");
        let status = resp.status();
        (status, resp.text().await.expect("Failed to read body"))
    }

    /// [`send`] from the console, in a session the user signed in to now, as a plan change or a
    /// checkout return needs.
    async fn send_in_session(
        server: &TestServer,
        user: &TestUser,
        request: reqwest::RequestBuilder,
    ) -> (StatusCode, String) {
        let resp = request
            .headers(server.fresh_session(user))
            .send()
            .await
            .expect("Request failed");
        let status = resp.status();
        (status, resp.text().await.expect("Failed to read body"))
    }

    fn plan_url(server: &TestServer, org: &TestOrg) -> String {
        let org_slug: &str = org.slug.as_ref();
        server.api_url(&format!("/v0/organizations/{org_slug}/plan"))
    }

    /// Schedule (`true`) or clear (`false`) the end of the organization's plan, as its console
    /// does.
    async fn cancel(
        server: &TestServer,
        org: &TestOrg,
        user: &TestUser,
        cancel_at_period_end: bool,
    ) -> (StatusCode, String) {
        let request = server
            .client
            .patch(plan_url(server, org))
            .json(&json!({ "cancel_at_period_end": cancel_at_period_end }));
        send_in_session(server, user, request).await
    }

    fn plan(body: &str) -> JsonPlan {
        serde_json::from_str(body).expect("Invalid plan")
    }

    fn writes(stub: &StripeStub) -> usize {
        stub.requests()
            .into_iter()
            .filter(|request| request.method == "POST")
            .count()
    }

    fn bill(stub: &StripeStub, org: &TestOrg, status: &str, plan_item: Value) {
        stub.set_subscription(stub::cloud_plan(
            "sub_plan",
            status,
            plan_item,
            &org.uuid.to_string(),
        ));
    }

    // Fails if an organization can cancel or resume its Enterprise plan, active or not, if the
    // refusal is not 403 with the Calendly link, or writes to Stripe, or if a Pro
    // plan can no longer be canceled.
    #[tokio::test]
    async fn an_enterprise_plan_has_no_self_serve_cancel() {
        let stub = StripeStub::new(StubObjects::default()).await;
        let server = TestServer::new_with_stripe(&stub).await;
        let user = server
            .signup("Test User", "enterprisecancel@example.com")
            .await;
        let org = server.create_org(&user, "Enterprise Cancel Org").await;
        insert_metered_plan(&server, &org, "sub_plan");

        for status in ["active", "past_due"] {
            bill(&stub, &org, status, deal_item());
            for cancel_at_period_end in [true, false] {
                let (code, body) = cancel(&server, &org, &user, cancel_at_period_end).await;
                assert_eq!(
                    code,
                    StatusCode::FORBIDDEN,
                    "{status}, {cancel_at_period_end}: {body}"
                );
                assert!(body.contains("https://calendly.com/bencher/demo"), "{body}");
            }
        }
        assert_eq!(writes(&stub), 0);

        bill(&stub, &org, "active", pro_item());
        let (code, body) = cancel(&server, &org, &user, true).await;
        assert_eq!(code, StatusCode::OK, "a Pro plan: {body}");
        assert!(plan(&body).cancel_at_period_end);
        let (code, body) = cancel(&server, &org, &user, false).await;
        assert_eq!(code, StatusCode::OK, "a Pro plan: {body}");
        assert!(!plan(&body).cancel_at_period_end);
        assert_eq!(writes(&stub), 2);
    }

    // Fails if a Pro plan that a checkout attached does not read as Enterprise once staff swap
    // its Pro price for a deal's Enterprise price on the same subscription, loses its bare metal
    // item, stops posting its organization's active series, or can still be canceled by the
    // organization.
    #[tokio::test]
    async fn pro_becomes_enterprise_by_a_price_swap() {
        let stub = StripeStub::new(StubObjects {
            subscriptions: HashMap::new(),
            sessions: HashMap::from([(
                "cs_upgrade".to_owned(),
                stub::session("cs_upgrade", "sub_plan"),
            )]),
        })
        .await;
        // Inside the current period of every subscription in the stub.
        let now = DateTime::try_from(NOW).expect("Invalid test time");
        let server = TestServer::new_with_options(TestServerOptions {
            cloud_routes: true,
            cloud: Some(stripe_cloud(&stub)),
            clock: Some(Clock::Custom(Arc::new(move || now))),
            ..TestServerOptions::default()
        })
        .await;
        let user = server.signup("Test User", "upgrade@example.com").await;
        let org = server.create_org(&user, "Upgrade Org").await;
        bill(&stub, &org, "trialing", pro_item());
        let request = server
            .client
            .post(plan_url(&server, &org))
            .json(&json!({ "checkout": "cs_upgrade" }));
        let (status, body) = send_in_session(&server, &user, request).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        assert_eq!(plan(&body).level, PlanLevel::Pro);

        let mut swapped = stub.subscription("sub_plan");
        let items = swapped["items"]["data"]
            .as_array_mut()
            .expect("No subscription items");
        let pro = items
            .iter()
            .position(|item| item["price"]["id"] == "price_pro")
            .expect("No Pro item");
        *items.get_mut(pro).expect("No Pro item") = deal_item();
        stub.set_subscription(swapped);

        let (status, body) = send(&user, server.client.get(plan_url(&server, &org))).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let swapped = plan(&body);
        assert_eq!(swapped.level, PlanLevel::Enterprise);
        assert!(swapped.runner_minute.is_some(), "the bare metal item stays");

        let project = server
            .create_v0_project(&user, &org, "Upgrade Project")
            .await;
        set_visibility(&server, &project, Visibility::Private);
        let (status, body) = post_series(&server, &user, &project, 3).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        let mut posted = None;
        for _ in 0..100 {
            posted = stub
                .requests()
                .into_iter()
                .find(|request| request.path == "/v1/billing/meter_events");
            if posted.is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let form = posted.expect("No active series posted").form;
        let field = |name: &str| {
            form.iter()
                .find(|(key, _)| key == name)
                .map(|(_, value)| value.as_str())
        };
        assert_eq!(field("event_name"), Some(ACTIVE_SERIES_METER_NAME));
        assert_eq!(field("payload[stripe_customer_id]"), Some("cus_stub"));
        assert_eq!(field("payload[value]"), Some("3"));

        let (status, body) = cancel(&server, &org, &user, true).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    }

    fn org_url(server: &TestServer, org: &TestOrg) -> String {
        let org_slug: &str = org.slug.as_ref();
        server.api_url(&format!("/v0/organizations/{org_slug}"))
    }

    /// Every request that changes something in Stripe, as its method and path.
    fn stripe_changes(stub: &StripeStub) -> Vec<(String, String)> {
        stub.requests()
            .into_iter()
            .filter(|request| request.method != "GET")
            .map(|request| (request.method, request.path))
            .collect()
    }

    // Fails if an organization's leader, whom the plan PATCH refuses, can still end a live
    // Enterprise plan or a live Self-Hosted deal by deleting the organization, which cancels the
    // subscription in Stripe; if the refusal is not 403 with the Calendly link; if an
    // organization whose Enterprise plan has ended cannot be deleted; or if a Pro organization's
    // delete no longer cancels its plan.
    #[tokio::test]
    async fn deleting_an_organization_never_ends_an_enterprise_contract() {
        let stub = StripeStub::new(StubObjects::default()).await;
        let server = TestServer::new_with_stripe(&stub).await;
        let user = server
            .signup("Test User", "enterprisedelete@example.com")
            .await;
        let org = server.create_org(&user, "Enterprise Delete Org").await;
        insert_metered_plan(&server, &org, "sub_plan");

        bill(&stub, &org, "active", deal_item());
        let (status, body) = cancel(&server, &org, &user, true).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "the plan PATCH: {body}");
        for live in ["active", "past_due"] {
            bill(&stub, &org, live, deal_item());
            let (status, body) = send(&user, server.client.delete(org_url(&server, &org))).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{live}: {body}");
            assert!(body.contains("https://calendly.com/bencher/demo"), "{body}");
        }
        let deal = server.create_org(&user, "Self-Hosted Deal Org").await;
        let now = server.now();
        insert_licensed_plan(
            &server,
            &deal,
            "sub_deal",
            &sign_license(deal.uuid, 500, now, after(now, 365 * DAY)),
        );
        stub.set_subscription(stub::self_hosted_deal(
            "sub_deal",
            "active",
            &deal.uuid.to_string(),
        ));
        let (status, body) = send(&user, server.client.delete(org_url(&server, &deal))).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "a Self-Hosted deal: {body}");
        assert_eq!(stripe_changes(&stub), Vec::<(String, String)>::new());
        let (status, body) = send(&user, server.client.get(org_url(&server, &org))).await;
        assert_eq!(status, StatusCode::OK, "{body}");

        bill(&stub, &org, "canceled", deal_item());
        let (status, body) = send(&user, server.client.delete(org_url(&server, &org))).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "an ended plan: {body}");
        assert_eq!(stripe_changes(&stub), Vec::<(String, String)>::new());

        let pro = server.create_org(&user, "Pro Delete Org").await;
        insert_metered_plan(&server, &pro, "sub_pro");
        stub.set_subscription(stub::cloud_plan(
            "sub_pro",
            "active",
            pro_item(),
            &pro.uuid.to_string(),
        ));
        let (status, body) = send(&user, server.client.delete(org_url(&server, &pro))).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "a Pro plan: {body}");
        assert_eq!(
            stripe_changes(&stub),
            [("DELETE".to_owned(), "/v1/subscriptions/sub_pro".to_owned())]
        );
    }

    // Fails if an organization whose plan cannot be read is deleted, or its subscription canceled,
    // as when the subscription holds both the Pro and the Enterprise plan items in the middle of an
    // upgrade: in doubt, the delete is refused, so it never ends an Enterprise contract.
    #[tokio::test]
    async fn a_delete_whose_plan_cannot_be_read_is_refused() {
        let stub = StripeStub::new(StubObjects::default()).await;
        let server = TestServer::new_with_stripe(&stub).await;
        let user = server
            .signup("Test User", "unreadabledelete@example.com")
            .await;
        let org = server.create_org(&user, "Unreadable Delete Org").await;
        insert_metered_plan(&server, &org, "sub_plan");
        stub.set_subscription(stub::subscription(
            "sub_plan",
            "active",
            "charge_automatically",
            vec![deal_item(), pro_item(), stub::bare_metal_item()],
            json!({ "organization": org.uuid.to_string() }),
            stub::customer(
                &json!({ "uuid": "00000000-0000-4000-8000-000000000001" }),
                Some(&stub::card("pm_card")),
            ),
            Some(stub::card("pm_card")),
        ));

        let (status, body) = send(&user, server.client.delete(org_url(&server, &org))).await;

        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
        assert_eq!(stripe_changes(&stub), Vec::<(String, String)>::new());
        let (status, body) = send(&user, server.client.get(org_url(&server, &org))).await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }

    // Fails if the answer to a request that Stripe fails holds the plan's subscription or the amount
    // it alerts on, if its status or its code changes, or if Stripe's error is not in exactly 1 of
    // its events for Sentry.
    #[test]
    fn a_failed_stripe_request_keeps_the_plan_to_itself() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("Failed to build the runtime");
        let (stub, server, admin) = runtime.block_on(async {
            let stub = StripeStub::new(StubObjects::default()).await;
            let server = TestServer::new_with_stripe(&stub).await;
            let admin = server.signup("Admin", "failedstripe@example.com").await;
            (stub, server, admin)
        });
        for (index, (method, path, is_licensed, status, code, events)) in [
            (Method::GET, "", true, 404, "plan_not_found", 1),
            (Method::PATCH, "", false, 409, "plan_conflict", 1),
            (Method::POST, "/portal", false, 500, "internal_error", 2),
            (Method::DELETE, "", false, 404, "plan_not_found", 2),
            (Method::DELETE, "", true, 404, "plan_not_found", 2),
        ]
        .into_iter()
        .enumerate()
        {
            let case = format!("{method} {path} licensed: {is_licensed}");
            let subscription = format!("sub_private_{index}");
            let org = runtime.block_on(server.create_org(&admin, &format!("Stripe Org {index}")));
            let plan = FailingPlan {
                stub: &stub,
                server: &server,
                org: &org,
                subscription: &subscription,
                is_licensed,
            };
            plan.insert();
            let mut answer = None;
            let captured = sentry::test::with_captured_events(|| {
                answer = Some(runtime.block_on(plan.request(&admin, method, path)));
            });

            let (answered, body) = answer.expect("No answer");
            assert_eq!(answered.as_u16(), status, "{case}: {body}");
            assert!(body.contains(&format!("\"{code}\"")), "{case}: {body}");
            for private in [subscription.as_str(), "4823917"] {
                assert!(!body.contains(private), "{case}: {body}");
            }
            let missing = format!("No such subscription: '{subscription}'");
            let with_cause = captured
                .iter()
                .filter(|event| {
                    let mut values = event.exception.iter().filter_map(|e| e.value.as_deref());
                    values.any(|value| value.contains(&missing))
                })
                .count();
            assert_eq!(
                (captured.len(), with_cause),
                (events, 1),
                "{case}: {captured:?}"
            );
        }
    }

    /// An organization's plan, whose requests to Stripe fail.
    struct FailingPlan<'a> {
        stub: &'a StripeStub,
        server: &'a TestServer,
        org: &'a TestOrg,
        subscription: &'a str,
        is_licensed: bool,
    }

    impl FailingPlan<'_> {
        /// Insert the plan's row, with an amount that it alerts on.
        fn insert(&self) {
            let Self { server, org, .. } = self;
            if self.is_licensed {
                let now = server.now();
                let license = sign_license(org.uuid, 500, now, after(now, 365 * DAY));
                insert_licensed_plan(server, org, self.subscription, &license);
            } else {
                insert_metered_plan(server, org, self.subscription);
            }
            diesel::update(schema::plan::table)
                .set((
                    schema::plan::bare_metal_alert.eq(1),
                    schema::plan::bare_metal_alert_amount.eq(4_823_917),
                ))
                .execute(&mut server.db_conn())
                .expect("Failed to set the alert");
        }

        /// Send the request from the console. Stripe has the subscription only for a PATCH, where it
        /// is canceled, and for a DELETE, where it is canceled between the read of its status and
        /// the cancel.
        async fn request(
            &self,
            user: &TestUser,
            method: Method,
            path: &str,
        ) -> (StatusCode, String) {
            let is_delete = method == Method::DELETE;
            let is_patch = method == Method::PATCH;
            let url = format!("{}{path}", plan_url(self.server, self.org));
            let mut request = self.server.client.request(method, url);
            if is_patch {
                self.bill("canceled");
                request = request.json(&json!({ "cancel_at_period_end": true }));
            }
            let answer = send_in_session(self.server, user, request);
            if !is_delete {
                return answer.await;
            }
            self.bill("active");
            self.stub.hold();
            let cancel = async {
                while !self.is_read() {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                self.bill("canceled");
                self.stub.release();
            };
            tokio::join!(answer, cancel).0
        }

        fn bill(&self, status: &str) {
            let organization = self.org.uuid.to_string();
            self.stub.set_subscription(if self.is_licensed {
                stub::self_hosted_deal(self.subscription, status, &organization)
            } else {
                stub::cloud_plan(self.subscription, status, pro_item(), &organization)
            });
        }

        fn is_read(&self) -> bool {
            let requests = self.stub.requests();
            requests
                .iter()
                .any(|request| request.path.ends_with(self.subscription))
        }
    }
}
