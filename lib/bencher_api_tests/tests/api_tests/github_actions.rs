#![cfg(feature = "plus")]
#![expect(clippy::tests_outside_test_module, reason = "integration test file")]
//! Which GitHub a test server checks tokens and reads repositories on.

use bencher_api_tests::{
    TestServer,
    github::{GitHubServer, Issuer, job_claims, key_set},
};
use bencher_json::{Clock, DateTime};
use url::Url;

fn clock() -> Clock {
    Clock::Custom(std::sync::Arc::new(|| DateTime::TEST))
}

fn log() -> slog::Logger {
    slog::Logger::root(slog::Discard, slog::o!())
}

/// Whether the server takes a token that `issuer` signs for its own GitHub and console.
async fn takes(server: &TestServer, issuer: &Issuer) -> bool {
    let context = server.context();
    let console_url: &Url = &context.console_url;
    let token = issuer.token(&job_claims(
        &context.github_actions.host().actions_issuer(),
        &console_url.origin().ascii_serialization(),
        DateTime::TEST,
    ));
    context
        .github_actions
        .verify(context.clock.now(), console_url, &token)
        .await
        .is_ok()
}

// Kills a test server with the GitHub App whose tokens are checked against any other GitHub.
#[tokio::test]
async fn a_server_with_github_takes_the_tokens_of_that_github() {
    let issuer = Issuer::new("key");
    let github = GitHubServer::start(vec![key_set(&[issuer.jwk()])]).await;
    let enterprise = GitHubServer::start(vec![key_set(&[issuer.jwk()])]).await;

    let server = TestServer::new_with_github(github.base(), clock(), log()).await;
    assert!(takes(&server, &issuer).await, "github.com");
    server.close().await;
    let server = TestServer::new_with_github_enterprise(enterprise.base(), clock(), log()).await;
    assert!(takes(&server, &issuer).await, "GitHub Enterprise Server");
    server.close().await;

    github.received().await;
    enterprise.received().await;
}

// Kills a plain test server that sends its requests to GitHub itself: GitHub shows this repository
// to anyone.
#[tokio::test]
async fn a_plain_server_reaches_no_github() {
    let server = TestServer::new_at(DateTime::TEST).await;

    let read = server
        .context()
        .github_actions
        .read_repository(DateTime::TEST, &"octocat/hello-world".parse().unwrap())
        .await;

    assert!(
        matches!(read, Err(bencher_github_client::GitHubApiError::Request(_))),
        "{read:?}"
    );
    server.close().await;
}
