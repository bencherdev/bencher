#![cfg(not(feature = "plus"))]
#![expect(clippy::tests_outside_test_module, reason = "integration test file")]
//! The console's changepoints on a server without `plus`, which has none. Run it as
//! `cargo nextest run -p bencher_api_tests --no-default-features`, since every API crate's own
//! tests build the API with `plus`.

use bencher_api_tests::{TestServer, bearer};
use bencher_json::{
    project::console_project::JsonConsoleProject, user::console_user::JsonConsoleUser,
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
