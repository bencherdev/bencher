#![cfg(feature = "plus")]
#![expect(
    unused_crate_dependencies,
    clippy::tests_outside_test_module,
    reason = "integration test file"
)]
//! Integration tests for the server stats.

use bencher_api_tests::TestServer;
use bencher_schema::model::server::QueryServer;
use http::StatusCode;

// Kills stats that carry an admin's alert digest settings, which a self-hosted server sends
// to Bencher Cloud.
#[tokio::test]
async fn stats_admins_carry_no_digest_settings() {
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
    for field in ["time_zone", "digest", "digest_hour"] {
        assert!(!json_admin.contains_key(field), "{field} is in the stats");
    }
}
