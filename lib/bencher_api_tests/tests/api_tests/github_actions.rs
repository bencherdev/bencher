#![cfg(feature = "plus")]
#![expect(clippy::tests_outside_test_module, reason = "integration test file")]
//! Which GitHub a test server checks tokens and reads repositories on, and that a plain one reads no
//! root certificates.

use std::{
    fs::File,
    process::{Command, Stdio},
    sync::atomic::{AtomicBool, Ordering},
};

use bencher_api_tests::{
    TestServer,
    github::{GitHubServer, Issuer, job_claims, key_set},
};
use bencher_json::{Clock, DateTime, UserUuid};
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
        context.github_actions.issuer(),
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
        .read_repository(
            DateTime::TEST,
            UserUuid::default().into(),
            &"octocat/hello-world".parse().unwrap(),
        )
        .await;

    assert!(
        matches!(read, Err(bencher_github_client::GitHubApiError::Request(_))),
        "{read:?}"
    );
    server.close().await;
}

// Kills a plain test server with any client that reads the machine's root certificates, which takes
// a debug build long and is paid by every test with a server. A client can fail to build and keep
// that to itself, so the certificates are a pipe, which tells its writer that someone reads it. The
// variable is the process's, so the test runs itself again in a process of its own.
#[tokio::test]
async fn a_plain_server_reads_no_root_certificates() {
    const ROOTS: &str = "SSL_CERT_FILE";
    const PIPE: &str = "bencher_no_roots.pem";
    if std::env::var(ROOTS).is_ok_and(|roots| roots.ends_with(PIPE)) {
        TestServer::new().await.close().await;
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let pipe = dir.path().join(PIPE);
    let made = Command::new("mkfifo").arg(&pipe).status().unwrap();
    assert!(made.success());

    let ended = AtomicBool::new(false);
    let (output, read) = std::thread::scope(|scope| {
        let writer = scope.spawn(|| {
            // Waits for a reader.
            let _pipe = File::options().write(true).open(&pipe).unwrap();
            // The next client finds no file, where it would wait for a writer.
            drop(std::fs::remove_file(&pipe));
            !ended.load(Ordering::SeqCst)
        });
        let output = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "github_actions::a_plain_server_reads_no_root_certificates",
            ])
            .env(ROOTS, &pipe)
            .env_remove("SSL_CERT_DIR")
            .stderr(Stdio::inherit())
            .output();
        ended.store(true, Ordering::SeqCst);
        let _reader = File::options().read(true).write(true).open(&pipe);
        (output.unwrap(), writer.join().unwrap())
    });

    let log = String::from_utf8_lossy(&output.stdout);
    assert!(!read, "a client read the root certificates: {log}");
    assert!(output.status.success(), "{log}");
    assert!(log.contains("1 passed"), "{log}");
}
