#![cfg(feature = "plus")]
#![expect(clippy::tests_outside_test_module, reason = "integration test file")]
//! Integration tests for the server stats.

use bencher_api_tests::{
    LogCapture, TestServer, TestServerOptions,
    license::stripe_cloud,
    stripe_stub::{StripeStub, StubObjects},
};
use bencher_json::{ServerUuid, system::config::JsonRateLimiting};
use bencher_schema::{context::RateLimiting, model::server::QueryServer, schema};
use diesel::{ExpressionMethods as _, RunQueryDsl as _};
use http::StatusCode;

/// Where a self-hosted server sends its stats, and where the first ones to send any still do.
const STATS_PATHS: [&str; 2] = ["/v0/server/stats", "/"];
/// The most bytes that the stats of one server hold.
const STATS_MAX_BYTES: usize = 1 << 18;
/// The most reports of stats that one day emails.
const STATS_EMAILS_PER_DAY: usize = 1 << 8;

// Kills stats that carry an admin's alert digest or usage alert settings, which a self-hosted
// server sends to Bencher Cloud.
#[tokio::test]
async fn stats_admins_carry_no_email_settings() {
    let server = TestServer::new().await;
    let admin = server.signup("Stats Admin", "statsadmin@example.com").await;
    // The API makes its server's row as it starts; the test server does not.
    QueryServer::get_or_create(&mut *server.context().database.connection.lock().await)
        .expect("Failed to make the server");

    let resp = server
        .client
        .get(server.api_url("/v0/server/stats"))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&admin.token),
        )
        .send()
        .await
        .expect("Request failed");
    let status = resp.status();
    let body = resp.text().await.expect("Failed to read response");
    assert_eq!(status, StatusCode::OK, "{body}");

    let server_stats: serde_json::Value =
        serde_json::from_str(&body).expect("Failed to parse response");
    let admins = server_stats["admins"]
        .as_array()
        .expect("No admins in the stats");
    assert_eq!(admins.len(), 1);
    let json_admin = admins
        .first()
        .and_then(|json| json.as_object())
        .expect("No admin");
    assert_eq!(json_admin["email"], admin.email.as_ref());
    for field in ["time_zone", "digest", "digest_hour", "usage_alert"] {
        assert!(!json_admin.contains_key(field), "{field} is in the stats");
    }
}

// Fails if stats from one address are taken past the limit on its requests, at either path, or if
// they spend the limit of another address.
#[tokio::test]
async fn stats_past_the_request_limit_are_refused() {
    let one_a_minute: JsonRateLimiting =
        serde_json::from_value(serde_json::json!({ "public": { "requests": { "minute": 1 } } }))
            .expect("Invalid rate limits");
    for path in STATS_PATHS {
        let server = cloud_server(RateLimiting::from(one_a_minute), &LogCapture::default()).await;
        let stats = stats_body(1);
        assert_eq!(
            post_stats(&server, path, 1, stats.clone()).await.0,
            StatusCode::ACCEPTED
        );
        let (code, body) = post_stats(&server, path, 1, stats.clone()).await;
        assert_eq!(code, StatusCode::TOO_MANY_REQUESTS, "{path}: {body}");
        let (code, body) = post_stats(&server, path, 2, stats).await;
        assert_eq!(code, StatusCode::ACCEPTED, "{path}: {body}");
    }
}

// Fails if the stats of every server together, each its own at its own address, email the admins
// more than the day's limit, if a report counts once for each admin, or if one past the limit is
// refused or not logged, also on a server that sets its own rate limits.
#[tokio::test]
async fn stats_past_the_days_emails_are_logged_and_not_sent() {
    let configured: JsonRateLimiting =
        serde_json::from_value(serde_json::json!({})).expect("Invalid rate limits");
    for rate_limiting in [RateLimiting::default(), RateLimiting::from(configured)] {
        let log = LogCapture::default();
        let server = cloud_server(rate_limiting, &log).await;
        server.signup("First Admin", "first@example.com").await;
        server.signup("Second Admin", "second@example.com").await;
        diesel::update(schema::user::table)
            .set(schema::user::admin.eq(true))
            .execute(&mut server.db_conn())
            .expect("Failed to make both users admins");

        for number in 0..=STATS_EMAILS_PER_DAY {
            let path = STATS_PATHS[number % STATS_PATHS.len()];
            let address = u16::try_from(number).expect("Invalid address");
            let (code, body) = post_stats(&server, path, address, stats_body(1)).await;
            assert_eq!(code, StatusCode::ACCEPTED, "{number}: {body}");
        }

        let lines = log.lines();
        let count = |text: &str| lines.iter().filter(|line| line.contains(text)).count();
        assert_eq!(count("Self-Hosted Stats: "), STATS_EMAILS_PER_DAY + 1);
        assert_eq!(
            count("Subject: 🐰 Self-Hosted Server Stats"),
            2 * STATS_EMAILS_PER_DAY
        );
    }
}

// Fails if either path takes stats of more bytes than the limit, or refuses stats of just as many.
#[tokio::test]
async fn stats_past_the_size_limit_are_refused() {
    let server = cloud_server(RateLimiting::default(), &LogCapture::default()).await;
    for path in STATS_PATHS {
        let (code, body) = post_stats(&server, path, 1, stats_body(STATS_MAX_BYTES)).await;
        assert_eq!(code, StatusCode::ACCEPTED, "{path}: {body}");
        let (code, body) = post_stats(&server, path, 1, stats_body(STATS_MAX_BYTES + 1)).await;
        assert_eq!(code, StatusCode::BAD_REQUEST, "{path}: {body}");
        assert!(
            body.contains(&STATS_MAX_BYTES.to_string()),
            "{path}: {body}"
        );
    }
}

/// Bencher Cloud, which takes the stats of the self-hosted servers.
async fn cloud_server(rate_limiting: RateLimiting, log: &LogCapture) -> TestServer {
    let stub = StripeStub::new(StubObjects::default()).await;
    TestServer::new_with_options(TestServerOptions {
        rate_limiting: Some(rate_limiting),
        log: Some(log.logger()),
        cloud_routes: true,
        cloud: Some(stripe_cloud(&stub)),
        ..TestServerOptions::default()
    })
    .await
}

/// The stats of a new server, padded to `bytes` where they are shorter.
fn stats_body(bytes: usize) -> String {
    let mut stats = serde_json::json!({
        "server": { "uuid": ServerUuid::new(), "created": "2026-01-01T00:00:00Z" },
        "timestamp": "2026-01-01T00:00:00Z",
    })
    .to_string();
    stats.extend(std::iter::repeat_n(' ', bytes.saturating_sub(stats.len())));
    stats
}

/// Send stats as a self-hosted server does, with no content type, from an address of its own.
#[expect(clippy::expect_used, reason = "test helper sending a request")]
async fn post_stats(
    server: &TestServer,
    path: &str,
    address: u16,
    stats: String,
) -> (StatusCode, String) {
    let resp = server
        .client
        .post(server.api_url(path))
        .header("Fly-Client-IP", format!("2001:db8:{address:x}::1"))
        .body(stats)
        .send()
        .await
        .expect("Request failed");
    let code = resp.status();
    (code, resp.text().await.expect("Failed to read response"))
}
