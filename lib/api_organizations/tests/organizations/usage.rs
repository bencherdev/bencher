#![expect(
    clippy::tests_outside_test_module,
    clippy::uninlined_format_args,
    reason = "integration test file"
)]
//! Integration tests for organization usage endpoint.

use bencher_api_tests::TestServer;
#[cfg(feature = "plus")]
use bencher_json::organization::usage::{JsonUsage, UsageKind};
use http::StatusCode;

// GET /v0/organizations/{organization}/usage - view usage
#[cfg(feature = "plus")]
#[tokio::test]
async fn usage_get() {
    let server = TestServer::new().await;
    let user = server.signup("Test User", "usageget@example.com").await;
    let org = server.create_org(&user, "Usage Org").await;

    let org_slug: &str = org.slug.as_ref();
    let resp = server
        .client
        .get(server.api_url(&format!("/v0/organizations/{}/usage", org_slug)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .send()
        .await
        .expect("Request failed");

    // A Self-Hosted server with no license reads the free plan.
    assert_eq!(resp.status(), StatusCode::OK);
    let usage: JsonUsage = resp.json().await.expect("Failed to parse usage");
    assert_eq!(usage.organization, org.uuid);
    assert_eq!(usage.kind, UsageKind::SelfHostedFree);
}

// GET /v0/organizations/{organization}/usage - requires auth
#[cfg(feature = "plus")]
#[tokio::test]
async fn usage_requires_auth() {
    let server = TestServer::new().await;
    let user = server.signup("Test User", "usageauth@example.com").await;
    let org = server.create_org(&user, "Usage Auth Org").await;

    let org_slug: &str = org.slug.as_ref();
    let resp = server
        .client
        .get(server.api_url(&format!("/v0/organizations/{}/usage", org_slug)))
        .send()
        .await
        .expect("Request failed");

    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
}

// GET /v0/organizations/{organization}/usage - not found org
#[tokio::test]
async fn usage_org_not_found() {
    let server = TestServer::new().await;
    let user = server
        .signup("Test User", "usagenotfound@example.com")
        .await;

    let resp = server
        .client
        .get(server.api_url("/v0/organizations/nonexistent-org/usage"))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .send()
        .await
        .expect("Request failed");

    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
}

// GET /v0/organizations/{organization}/usage - a Self-Hosted license reports its Benchmark Series
// over the last 30 days against the license's, its peak, its term end, and its expiration, and no
// metric figures.
#[cfg(feature = "plus")]
#[tokio::test]
async fn usage_self_hosted_license_counts_benchmark_series() {
    use bencher_api_tests::{
        TestClock, TestServerOptions,
        helpers::post_series,
        license::{DAY, after, sign_license},
    };
    use bencher_json::{
        DateTime, Entitlements,
        organization::usage::{JsonLicensePeak, UsageKind},
    };

    let now = DateTime::try_from(DateTime::now().timestamp()).expect("Invalid time");
    let clock = TestClock::new(now);
    let server = TestServer::new_with_options(TestServerOptions {
        clock: Some(clock.clock()),
        ..TestServerOptions::default()
    })
    .await;
    let user = server.signup("Test User", "usagelicense@example.com").await;
    let org = server.create_org(&user, "Usage License Org").await;
    let term_end = after(now, 90 * DAY);
    let license = sign_license(org.uuid, 5, now, term_end);
    server.license_org_with(&user, &org, &license).await;
    let project = server
        .create_v0_project(&user, &org, "Usage License Project")
        .await;
    let (status, body) = post_series(&server, &user, &project, 3).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    clock.advance(DAY);

    let usage = server.usage(&user, &org).await;
    assert_eq!(usage.kind, UsageKind::SelfHostedLicensed);
    let json_license = usage.license.expect("No license");
    assert_eq!(json_license.key, license);
    assert_eq!(json_license.organization, org.uuid);
    assert_eq!(
        json_license.series,
        Entitlements::try_from(5).expect("Invalid series")
    );
    assert_eq!(json_license.issued_at, now);
    assert_eq!(json_license.term_end, term_end);
    assert_eq!(json_license.expiration, after(term_end, 30 * DAY));
    assert_eq!(usage.active_series, Some(3));
    assert_eq!(
        usage.peak,
        Some(JsonLicensePeak {
            term_end,
            active_series: 3,
            seen: now,
        })
    );
    assert_eq!(usage.previous_peak, None);
    assert_eq!(usage.start_time, after(clock.now(), -30 * DAY));
    assert_eq!(usage.end_time, clock.now());
    assert_eq!(usage.metrics, None);
    assert!(usage.plan.is_none());
}

// GET /v0/organizations/{organization}/usage - with no license, or one that is not valid, a
// Self-Hosted organization is Free.
#[cfg(feature = "plus")]
#[tokio::test]
async fn usage_self_hosted_without_a_valid_license_is_free() {
    use bencher_api_tests::license::{DAY, TEST_LICENSE_SERIES, after, sign_license};
    use bencher_json::organization::usage::UsageKind;

    let server = TestServer::new().await;
    let user = server.signup("Test User", "usagefree@example.com").await;
    let org = server.create_org(&user, "Usage Free Org").await;

    let usage = server.usage(&user, &org).await;
    assert_eq!(usage.kind, UsageKind::SelfHostedFree);
    assert!(usage.license.is_none());
    assert_eq!(usage.peak, None);

    let now = server.now();
    server.store_license(
        &org,
        &sign_license(
            org.uuid,
            TEST_LICENSE_SERIES,
            after(now, -400 * DAY),
            after(now, -31 * DAY),
        ),
    );
    let usage = server.usage(&user, &org).await;
    assert_eq!(usage.kind, UsageKind::SelfHostedFree, "an expired license");
    assert!(usage.license.is_none());

    server.license_org(&user, &org).await;
    assert_eq!(
        server.usage(&user, &org).await.kind,
        UsageKind::SelfHostedLicensed
    );
}

// GET /v0/organizations/{organization}/usage - on every plan, the runner minutes are those billed to
// the organization from the start of the usage to before its end.
//
// Kills: a minute at the start that is left out, one at the end that is counted, and another
// organization's.
#[cfg(feature = "plus")]
#[tokio::test]
async fn usage_counts_the_runner_minutes_from_its_start_to_before_its_end() {
    use bencher_api_tests::{
        TestClock, TestServerOptions,
        helpers::{insert_metered_plan, seed_runner_minutes},
        license::{after, stripe_cloud},
        stripe_stub::{self as stub, NOW, StripeStub, StubObjects},
    };
    use bencher_json::DateTime;

    for kind in [
        UsageKind::SelfHostedFree,
        UsageKind::SelfHostedLicensed,
        UsageKind::CloudFree,
        UsageKind::CloudMetered,
    ] {
        let stub = StripeStub::new(StubObjects::default()).await;
        let cloud = matches!(kind, UsageKind::CloudFree | UsageKind::CloudMetered);
        // Inside the current period of every subscription in the stub.
        let clock = TestClock::new(DateTime::try_from(NOW).expect("Invalid test time"));
        let server = TestServer::new_with_options(TestServerOptions {
            clock: Some(clock.clock()),
            cloud_routes: cloud,
            cloud: cloud.then(|| stripe_cloud(&stub)),
            ..TestServerOptions::default()
        })
        .await;
        let user = server.signup("Test User", "usageminutes@example.com").await;
        let org = server.create_org(&user, "Usage Minutes Org").await;
        let other = server.create_org(&user, "Usage Minutes Other").await;
        if kind == UsageKind::SelfHostedLicensed {
            server.license_org(&user, &org).await;
        }
        if kind == UsageKind::CloudMetered {
            insert_metered_plan(&server, &org, "sub_plan");
            stub.set_subscription(stub::cloud_plan(
                "sub_plan",
                "active",
                stub::pro_item(),
                &org.uuid.to_string(),
            ));
        }

        let empty = server.usage(&user, &org).await;
        assert_eq!(empty.kind, kind);
        assert_eq!(empty.runner_minutes, Some(0), "{kind:?}");

        // Each row has its own bit, so the sum names the rows it counts.
        seed_runner_minutes(&server, &org, after(empty.start_time, -1), 1);
        seed_runner_minutes(&server, &org, empty.start_time, 2);
        seed_runner_minutes(&server, &org, after(empty.end_time, -1), 4);
        seed_runner_minutes(&server, &org, empty.end_time, 8);
        seed_runner_minutes(&server, &other, empty.start_time, 16);

        let usage = server.usage(&user, &org).await;
        assert_eq!(
            (usage.start_time, usage.end_time),
            (empty.start_time, empty.end_time)
        );
        assert_eq!(usage.runner_minutes, Some(2 + 4), "{kind:?}");
    }
}
