#![expect(
    clippy::expect_used,
    clippy::tests_outside_test_module,
    reason = "integration test file"
)]
//! `GET /v0/bar`: a change drawn as a bar against its limits, from the query alone.

use bencher_api_tests::TestServer;
use bencher_comment::Bar;
use http::StatusCode;

// Kills a bar behind a sign-in, one a cache may not keep for good, one served as other than an
// SVG, and one drawn from other than its query.
#[tokio::test]
async fn bar_draws_its_query_for_anyone() {
    let server = TestServer::new().await;

    let resp = bar(&server, "?v=1&c=1.44&u=5").await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(
        header(&resp, http::header::CONTENT_TYPE),
        Some("image/svg+xml")
    );
    assert_eq!(
        header(&resp, http::header::X_CONTENT_TYPE_OPTIONS),
        Some("nosniff")
    );
    assert_eq!(
        header(&resp, http::header::ACCESS_CONTROL_ALLOW_ORIGIN),
        Some("*")
    );
    assert_eq!(
        header(&resp, http::header::CACHE_CONTROL),
        Some("public, max-age=31536000, immutable")
    );
    let svg = Bar::new(1.44, None, Some(5.0), false)
        .expect("A finite bar")
        .svg();
    assert_eq!(resp.text().await.expect("Failed to read the bar"), svg);
}

// Kills a bar URL from before the drawing had a version that no longer draws, and an alert in
// the query that the drawing ignores.
#[tokio::test]
async fn bar_reads_its_version_and_its_alert() {
    let server = TestServer::new().await;

    assert_eq!(
        svg(&server, "?c=1.44&u=5").await,
        svg(&server, "?v=1&c=1.44&u=5").await
    );
    let alert = Bar::new(4.99, None, Some(5.0), true)
        .expect("A finite bar")
        .svg();
    assert_eq!(svg(&server, "?v=1&c=4.99&u=5&a=1").await, alert);
    assert_ne!(svg(&server, "?v=1&c=4.99&u=5").await, alert);
}

// Kills a direction in the query that the drawing ignores, and one the endpoint reads other than
// as the comment writes it.
#[tokio::test]
async fn bar_reads_its_direction() {
    let server = TestServer::new().await;

    for (key, better) in [
        ("l", bencher_json::MeasureBetter::Lower),
        ("h", bencher_json::MeasureBetter::Higher),
    ] {
        let toward = Bar::new(-2.0, Some(-5.0), Some(5.0), false)
            .expect("A finite bar")
            .toward(Some(better))
            .svg();
        assert_eq!(
            svg(&server, &format!("?v=1&c=-2&l=-5&u=5&d={key}")).await,
            toward
        );
    }
    assert_ne!(
        svg(&server, "?v=1&c=-2&l=-5&u=5&d=l").await,
        svg(&server, "?v=1&c=-2&l=-5&u=5").await
    );
}

// Kills a bar drawn with no change, from a number that is not finite, by a drawing version it
// does not know, or with an alert or a direction it cannot read.
#[tokio::test]
async fn bar_refuses_a_query_it_cannot_draw() {
    let server = TestServer::new().await;

    for query in [
        "",
        "?u=5",
        "?c=x",
        "?c=NaN",
        "?c=inf&u=5",
        "?c=1&l=-inf",
        "?v=0&c=1",
        "?v=2&c=1",
        "?v=x&c=1",
        "?c=6&u=5&a=2",
        "?c=1&d=x",
        "?c=1&d=lower",
        "?c=1&d=",
    ] {
        let resp = bar(&server, query).await;
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "{query}");
    }
}

async fn bar(server: &TestServer, query: &str) -> reqwest::Response {
    server
        .client
        .get(server.api_url(&format!("/v0/bar{query}")))
        .send()
        .await
        .expect("Request failed")
}

fn header(resp: &reqwest::Response, name: http::header::HeaderName) -> Option<&str> {
    resp.headers()
        .get(name)
        .and_then(|value| value.to_str().ok())
}

async fn svg(server: &TestServer, query: &str) -> String {
    let resp = bar(server, query).await;
    assert_eq!(resp.status(), StatusCode::OK, "{query}");
    resp.text().await.expect("Failed to read the bar")
}
