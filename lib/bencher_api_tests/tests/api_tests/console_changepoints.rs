#![cfg(not(feature = "plus"))]
#![expect(clippy::tests_outside_test_module, reason = "integration test file")]
//! The console's changepoints on a server without `plus`, which has none. Run it as
//! `cargo nextest run -p bencher_api_tests --no-default-features`, since every API crate's own
//! tests build the API with `plus`.

use bencher_api_tests::{TestServer, bearer};
use bencher_json::{
    JsonReport, project::console_project::JsonConsoleProject, user::console_user::JsonConsoleUser,
};
use reqwest::{Method, StatusCode};

// A server without `plus` serves no console changepoint endpoint, and its project counts no
// active changepoint, in its shell or in its reader's list of projects. Kills a list, a Dismiss all, or a page served from a build that cannot
// hold a changepoint, and a count of the alerts read as one of changepoints.
#[tokio::test]
async fn a_server_without_plus_serves_no_changepoints() {
    let server = TestServer::new().await;
    let user = server
        .signup("Test User", "nopluschangepoints@example.com")
        .await;
    let org = server.create_org(&user, "No Plus Changepoints Org").await;
    let project = server
        .create_project(&user, &org, "No Plus Changepoints Project")
        .await;
    let slug: &str = project.slug.as_ref();
    let changepoints = format!("/v0/console/projects/{slug}/changepoints");
    let changepoint = format!("{changepoints}/00000000-0000-4000-8000-000000000000");

    for (method, path) in [
        (Method::GET, changepoints.as_str()),
        (Method::PATCH, changepoints.as_str()),
        (Method::GET, changepoint.as_str()),
    ] {
        let status = server
            .client
            .request(method.clone(), server.api_url(path))
            .headers(bearer(&user.token))
            .send()
            .await
            .expect("Request failed")
            .status();
        assert_eq!(status, StatusCode::NOT_FOUND, "{method} {path}");
    }

    let bootstrap: JsonConsoleProject = server
        .client
        .get(server.api_url(&format!("/v0/console/projects/{slug}")))
        .headers(bearer(&user.token))
        .send()
        .await
        .expect("Request failed")
        .json()
        .await
        .expect("Failed to parse the project");
    assert_eq!(bootstrap.active_changepoints, 0);
    let reader: JsonConsoleUser = server
        .client
        .get(server.api_url(&format!("/v0/console/users/{}", user.uuid)))
        .headers(bearer(&user.token))
        .send()
        .await
        .expect("Request failed")
        .json()
        .await
        .expect("Failed to parse the user");
    let counts = reader
        .projects
        .iter()
        .map(|project| project.active_changepoints)
        .collect::<Vec<_>>();
    assert_eq!(counts, [0]);
}

// Kills a report that says a server without `plus` runs changepoint models, on which the console
// would offer a threshold that never checks anything.
#[tokio::test]
async fn a_server_without_plus_does_not_say_it_runs_changepoint_models() {
    let server = TestServer::new().await;
    let user = server
        .signup("Test User", "nopluschangepointmodels@example.com")
        .await;
    let org = server.create_org(&user, "No Plus Models Org").await;
    let project = server
        .create_project(&user, &org, "No Plus Models Project")
        .await;
    let slug: &str = project.slug.as_ref();
    let resp = server
        .client
        .post(server.api_url(&format!("/v0/projects/{slug}/reports")))
        .headers(bearer(&user.token))
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .body(
            r#"{
                "branch": "main",
                "testbed": "localhost",
                "start_time": "2024-02-01T00:00:00Z",
                "end_time": "2024-02-01T00:01:00Z",
                "results": ["{\"alpha\": [{\"measures\": {\"latency\": {\"value\": 1.0}}}]}"],
                "settings": { "adapter": "json" }
            }"#,
        )
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::CREATED);
    let report: JsonReport = resp.json().await.expect("Failed to parse the report");

    let resp = server
        .client
        .get(server.api_url(&format!(
            "/v0/console/projects/{slug}/reports/{}",
            report.uuid
        )))
        .headers(bearer(&user.token))
        .send()
        .await
        .expect("Request failed");

    assert_eq!(resp.status(), StatusCode::OK);
    let text = resp.text().await.expect("Failed to read the report");
    assert!(!text.contains("changepoint_models"), "{text}");
}
