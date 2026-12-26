#![cfg(feature = "plus")]
#![expect(
    clippy::expect_used,
    clippy::tests_outside_test_module,
    reason = "integration test of the `bencher` binary"
)]
//! `bencher threshold create` against the API served in this process.

use std::process::Output;

use bencher_api_tests::{TestProject, TestServer, TestUser};
use serde_json::Value;
use tokio::process::Command;

const BIN: &str = env!("CARGO_BIN_EXE_bencher");
const MODEL: [&str; 4] = ["--test", "percentage", "--upper-boundary", "0.20"];
const CHANGEPOINT: [&str; 8] = [
    "--changepoint-test",
    "changepoint",
    "--changepoint-max-sample-size",
    "64",
    "--changepoint-upper-boundary",
    "0.05",
    "--changepoint-significance",
    "0.001",
];

async fn bencher(server: &TestServer, user: &TestUser, args: &[&str]) -> Output {
    let home = tempfile::tempdir().expect("Failed to make a directory");
    let mut command = Command::new(BIN);
    command
        .current_dir(home.path())
        .env_remove("BENCHER_API_KEY")
        .env_remove("BENCHER_API_TOKEN")
        .env_remove("BENCHER_PROJECT")
        .env("HOME", home.path())
        .envs([crate::ROOT_CERTS])
        .args(args)
        .args([
            "--host",
            server.api_url("").trim_end_matches('/'),
            "--key",
            &user.token,
        ]);
    command.output().await.expect("The CLI failed to run")
}

/// `bencher threshold create` for one metric of the project's latency on `main`.
async fn create(
    server: &TestServer,
    user: &TestUser,
    project: &TestProject,
    metric: &str,
    flags: &[&str],
) -> Output {
    let slug: &str = project.slug.as_ref();
    let dimensions = [
        "threshold",
        "create",
        slug,
        "--branch",
        "main",
        "--testbed",
        "localhost",
        "--measure",
        "latency",
        "--metric",
        metric,
    ];
    bencher(server, user, &[&dimensions, flags].concat()).await
}

// The command creates a threshold with a model in either slot or in both, and neither is refused
// with the flags to set, on a project at either BMF version.
#[tokio::test(flavor = "multi_thread")]
async fn a_threshold_is_created_with_a_model_in_either_slot() {
    let server = TestServer::new().await;
    let user = server
        .signup("Test User", "cli-threshold@example.com")
        .await;
    let org = server.create_org(&user, "CLI Threshold Org").await;
    let projects = [
        server
            .create_v0_project(&user, &org, "CLI Threshold Zero")
            .await,
        server
            .create_project(&user, &org, "CLI Threshold One")
            .await,
    ];
    for project in &projects {
        let slug: &str = project.slug.as_ref();
        for (resource, body) in [
            ("branches", serde_json::json!({ "name": "main" })),
            ("testbeds", serde_json::json!({ "name": "localhost" })),
            (
                "measures",
                serde_json::json!({ "name": "latency", "units": "ns" }),
            ),
        ] {
            let created = server
                .client
                .post(server.api_url(&format!("/v0/projects/{slug}/{resource}")))
                .header(
                    bencher_json::AUTHORIZATION,
                    bencher_json::bearer_header(&user.token),
                )
                .json(&body)
                .send()
                .await
                .expect("Request failed");
            assert!(created.status().is_success(), "{slug} {resource}");
        }

        for (metric, flags, has_model, has_changepoint_model) in [
            ("p50", MODEL.to_vec(), true, false),
            ("p90", CHANGEPOINT.to_vec(), false, true),
            ("p99", [MODEL.as_slice(), &CHANGEPOINT].concat(), true, true),
        ] {
            let output = create(&server, &user, project, metric, &flags).await;
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(output.status.success(), "{slug} {metric}: {stderr}");
            let threshold: Value =
                serde_json::from_slice(&output.stdout).expect("Failed to parse the threshold");
            assert_eq!(threshold["metric"], metric, "{slug}: {threshold}");
            assert_eq!(!threshold["model"].is_null(), has_model, "{threshold}");
            assert_eq!(
                !threshold["changepoint_model"].is_null(),
                has_changepoint_model,
                "{threshold}"
            );
        }

        let refused = create(&server, &user, project, "value", &[]).await;
        let stderr = String::from_utf8_lossy(&refused.stderr);
        assert!(!refused.status.success(), "{slug}");
        assert!(
            stderr.contains("set `--test`, `--changepoint-test`, or both"),
            "{slug}: {stderr}"
        );
        assert!(
            stderr.contains("Error Code: threshold_model_invalid"),
            "{slug}: {stderr}"
        );
    }
}
