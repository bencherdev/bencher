#![expect(clippy::tests_outside_test_module, reason = "integration test file")]
//! Integration tests for runner agent job endpoints.
//!
//! Note: These tests require a job to exist in the database.
//! Since jobs are tied to reports, which require projects and other setup,
//! some tests may be marked as ignored until full integration is available.

mod artifacts;
mod callbacks;
#[path = "../common/mod.rs"]
mod common;
mod dispatch;
mod iterations;
mod mail;
mod status;
mod websocket;

use std::sync::{
    Arc,
    atomic::{AtomicI64, Ordering},
};

use api_runners::{RunnerMessage, ServerMessage};
use bencher_api_tests::{LogCapture, TestServer};
use bencher_json::{
    BmfVersion, DateTime, JobStatus, JsonJob, JsonReport, PollTimeout, Priority, ReportUuid,
    project::report::{
        Adapter, JsonReportWarning, ParseOutcome, ReportWarningAction, ReportWarningResource,
    },
    runner::JsonReady,
};
use bencher_schema::{
    context::HeartbeatTasks,
    model::runner::{
        ExecutionStatus, JobTimeout, in_flight_executions, mark_orphaned_sent_executions_unknown,
        reprocess_completed_jobs,
    },
    schema,
};
use common::{
    assert_ws_closed, associate_runner_spec, base_timestamp, claim_via_channel, connect_channel_ws,
    create_runner, create_sibling_report, create_test_report, get_job_priority, get_project_id,
    get_runner_id, insert_test_job, insert_test_job_full, insert_test_job_with_bmf_version,
    insert_test_job_with_invalid_config, insert_test_job_with_project,
    insert_test_job_with_timeout, insert_test_spec, insert_test_spec_full,
    insert_whole_job_execution, job_of, recv_server_msg as recv_msg, send_runner_msg as send_msg,
    server_with_no_heartbeat_timeout, set_job_runner_id, set_job_status, try_connect_channel_ws,
    ws_url,
};
use diesel::{ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _};
use futures::{SinkExt as _, StreamExt as _};
use futures_concurrency::future::Join as _;
use tokio::sync::Mutex;
use tokio_tungstenite::tungstenite::{Message, client::IntoClientRequest as _};

// =============================================================================
// Auth Tests — WS channel connection should be closed for invalid auth
// =============================================================================

// WS /v0/runners/{runner}/channel - missing Authorization header (empty token)
#[tokio::test]
async fn claim_job_missing_auth() {
    let server = TestServer::new().await;
    let admin = server.signup("Admin", "jobsadmin5@example.com").await;

    let runner = create_runner(&server, &admin.token, "No Auth Runner").await;

    // Connect without a valid bearer token (empty string)
    let url = ws_url(&server, &format!("/v0/runners/{}/channel", runner.uuid));
    let request = url.into_client_request().expect("Failed to build request");
    // No Authorization header set
    let result = tokio_tungstenite::connect_async(request).await;
    match result {
        Err(_) => {},
        Ok((mut ws, _)) => assert_ws_closed(&mut ws).await,
    }
}

// WS /v0/runners/{runner}/channel - token without prefix rejected
#[tokio::test]
async fn claim_job_no_prefix_token() {
    let server = TestServer::new().await;
    let admin = server.signup("Admin", "jobsadmin8@example.com").await;

    let runner = create_runner(&server, &admin.token, "No Prefix Runner").await;

    // Use a token without the bencher_runner_ prefix
    let result =
        try_connect_channel_ws(&server, runner.uuid, "some_random_token_without_prefix").await;
    match result {
        Err(_) => {},
        Ok(mut ws) => assert_ws_closed(&mut ws).await,
    }
}

// WS /v0/runners/{runner}/channel - correct prefix but wrong length rejected
#[tokio::test]
async fn claim_job_wrong_length_token() {
    let server = TestServer::new().await;
    let admin = server.signup("Admin", "jobsadmin-wl@example.com").await;

    let runner = create_runner(&server, &admin.token, "Wrong Length Runner").await;

    // Token has the correct prefix but wrong length (47 chars)
    let result = try_connect_channel_ws(
        &server,
        runner.uuid,
        "bencher_runner_00112233445566778899aabbccddeeff",
    )
    .await;
    match result {
        Err(_) => {},
        Ok(mut ws) => assert_ws_closed(&mut ws).await,
    }

    // Token has the correct prefix but wrong length (81 chars)
    let result = try_connect_channel_ws(
        &server,
        runner.uuid,
        "bencher_runner_00112233445566778899aabbccddeeff00112233445566778899aabbccddeeffab",
    )
    .await;
    match result {
        Err(_) => {},
        Ok(mut ws) => assert_ws_closed(&mut ws).await,
    }
}

// =============================================================================
// Claim Tests — via WS channel
// =============================================================================

// WS /v0/runners/{runner}/channel - claim job with valid token (no jobs available)
#[tokio::test]
async fn claim_job_no_jobs() {
    let server = TestServer::new().await;
    let admin = server.signup("Admin", "jobsadmin@example.com").await;

    let (_, spec_id) = insert_test_spec(&server);
    let runner = create_runner(&server, &admin.token, "Claim Test Runner").await;
    let runner_key: &str = runner.key.as_ref();
    let runner_id = get_runner_id(&server, runner.uuid);
    associate_runner_spec(&server, runner_id, spec_id);

    let (_ws, claimed) = claim_via_channel(&server, runner.uuid, runner_key, 1).await;
    assert!(claimed.is_none());
}

// WS /v0/runners/{runner}/channel - canceled pending job is not claimable
#[tokio::test]
async fn claim_job_canceled_pending() {
    let server = TestServer::new().await;
    let admin = server
        .signup("Admin", "jobsadmin-canceled@example.com")
        .await;
    let org = server.create_org(&admin, "Canceled Pending Org").await;
    let project = server
        .create_project(&admin, &org, "Canceled Pending Project")
        .await;

    let (_, spec_id) = insert_test_spec(&server);
    let runner = create_runner(&server, &admin.token, "Canceled Pending Runner").await;
    let runner_key: &str = runner.key.as_ref();
    let runner_id = get_runner_id(&server, runner.uuid);
    associate_runner_spec(&server, runner_id, spec_id);

    // Create test infrastructure and a pending job
    let project_id = get_project_id(&server, project.slug.as_ref());
    let report_id = create_test_report(&server, project_id);
    let job_uuid = insert_test_job(&server, report_id, spec_id);

    // Cancel the pending job before claiming
    set_job_status(&server, job_uuid, JobStatus::Canceled);

    // Try to claim - should get NoJob since only Pending jobs are claimable
    let (_ws, claimed) = claim_via_channel(&server, runner.uuid, runner_key, 1).await;
    assert!(
        claimed.is_none(),
        "Canceled pending job should not be claimable"
    );
}

// =============================================================================
// Job State Transition Tests
// =============================================================================
//
// These tests verify the complete job lifecycle: pending -> claimed -> running -> completed/failed

mod job_lifecycle {
    use super::*;
    use bencher_json::JobStatus;

    // Test the full job lifecycle: claim -> running -> completed
    #[tokio::test]
    async fn job_lifecycle_completed() {
        let server = TestServer::new().await;
        let admin = server.signup("Admin", "lifecycle1@example.com").await;
        let org = server.create_org(&admin, "Lifecycle Org").await;
        let project = server
            .create_project(&admin, &org, "Lifecycle Project")
            .await;

        // Create a runner
        let (_, spec_id) = insert_test_spec(&server);
        let runner = create_runner(&server, &admin.token, "Lifecycle Runner").await;
        let runner_key: &str = runner.key.as_ref();
        let runner_id = get_runner_id(&server, runner.uuid);
        associate_runner_spec(&server, runner_id, spec_id);

        // Create test infrastructure and a pending job
        let project_id = get_project_id(&server, project.slug.as_ref());
        let report_id = create_test_report(&server, project_id);
        let job_uuid = insert_test_job(&server, report_id, spec_id);

        // Step 1: Claim the job via channel WS
        let (_ws, claimed) = claim_via_channel(&server, runner.uuid, runner_key, 5).await;
        let claimed_job = claimed.expect("Expected to claim a job");
        assert_eq!(job_of(&server, &claimed_job), job_uuid);

        // Step 2: Transition to running via DB
        set_job_status(&server, job_uuid, JobStatus::Running);

        // Step 3: Transition to completed via DB
        set_job_status(&server, job_uuid, JobStatus::Completed);

        // Verify final state via project jobs endpoint
        let project_slug: &str = project.slug.as_ref();
        let resp = server
            .client
            .get(server.api_url(&format!("/v0/projects/{project_slug}/jobs/{job_uuid}")))
            .header(
                bencher_json::AUTHORIZATION,
                bencher_json::bearer_header(&admin.token),
            )
            .send()
            .await
            .expect("Request failed");

        assert_eq!(resp.status(), http::StatusCode::OK);
        let final_job: JsonJob = resp.json().await.expect("Failed to parse response");
        assert_eq!(final_job.status, JobStatus::Completed);
        assert_eq!(final_job.runner, Some(runner.uuid));
        assert!(final_job.claimed.is_some());
    }

    // Test the job lifecycle with failure: claim -> running -> failed
    #[tokio::test]
    async fn job_lifecycle_failed() {
        let server = TestServer::new().await;
        let admin = server.signup("Admin", "lifecycle2@example.com").await;
        let org = server.create_org(&admin, "Lifecycle Fail Org").await;
        let project = server
            .create_project(&admin, &org, "Lifecycle Fail Project")
            .await;

        // Create a runner
        let (_, spec_id) = insert_test_spec(&server);
        let runner = create_runner(&server, &admin.token, "Lifecycle Fail Runner").await;
        let runner_key: &str = runner.key.as_ref();
        let runner_id = get_runner_id(&server, runner.uuid);
        associate_runner_spec(&server, runner_id, spec_id);

        // Create test infrastructure and a pending job
        let project_id = get_project_id(&server, project.slug.as_ref());
        let report_id = create_test_report(&server, project_id);
        let job_uuid = insert_test_job(&server, report_id, spec_id);

        // Step 1: Claim the job via channel WS
        let (_ws, claimed) = claim_via_channel(&server, runner.uuid, runner_key, 5).await;
        assert!(claimed.is_some());

        // Step 2: Transition to running via DB
        set_job_status(&server, job_uuid, JobStatus::Running);

        // Step 3: Transition to failed via DB
        set_job_status(&server, job_uuid, JobStatus::Failed);

        // Verify final state
        let project_slug: &str = project.slug.as_ref();
        let resp = server
            .client
            .get(server.api_url(&format!("/v0/projects/{project_slug}/jobs/{job_uuid}")))
            .header(
                bencher_json::AUTHORIZATION,
                bencher_json::bearer_header(&admin.token),
            )
            .send()
            .await
            .expect("Request failed");

        assert_eq!(resp.status(), http::StatusCode::OK);
        let final_job: JsonJob = resp.json().await.expect("Failed to parse response");
        assert_eq!(final_job.status, JobStatus::Failed);
        assert_eq!(final_job.runner, Some(runner.uuid));
        assert!(final_job.claimed.is_some());
    }

    // Test concurrent job claiming: two runners race for the same job, exactly one wins
    #[tokio::test]
    async fn concurrent_job_claim() {
        let server = TestServer::new().await;
        let admin = server.signup("Admin", "concurrent1@example.com").await;
        let org = server.create_org(&admin, "Concurrent Org").await;
        let project = server
            .create_project(&admin, &org, "Concurrent Project")
            .await;

        // Create two runners
        let (_, spec_id) = insert_test_spec(&server);
        let runner1 = create_runner(&server, &admin.token, "Concurrent Runner 1").await;
        let runner1_key: String = runner1.key.as_ref().to_owned();
        let runner1_id = get_runner_id(&server, runner1.uuid);
        associate_runner_spec(&server, runner1_id, spec_id);
        let runner2 = create_runner(&server, &admin.token, "Concurrent Runner 2").await;
        let runner2_key: String = runner2.key.as_ref().to_owned();
        let runner2_id = get_runner_id(&server, runner2.uuid);
        associate_runner_spec(&server, runner2_id, spec_id);

        // Create a single pending job
        let project_id = get_project_id(&server, project.slug.as_ref());
        let report_id = create_test_report(&server, project_id);
        let job_uuid = insert_test_job(&server, report_id, spec_id);

        // Both runners try to claim concurrently via channel WS
        let (result1, result2) = (
            claim_via_channel(&server, runner1.uuid, &runner1_key, 1),
            claim_via_channel(&server, runner2.uuid, &runner2_key, 1),
        )
            .join()
            .await;

        let (_ws1, job1) = result1;
        let (_ws2, job2) = result2;

        // Exactly one runner should have claimed the job
        let claimed_count = [&job1, &job2]
            .iter()
            .filter(|j| j.as_ref().is_some_and(|j| job_of(&server, j) == job_uuid))
            .count();
        assert_eq!(
            claimed_count, 1,
            "Expected exactly one runner to claim the job, but {claimed_count} claimed it"
        );

        // The other should get None (no jobs available)
        let none_count = [&job1, &job2].iter().filter(|j| j.is_none()).count();
        assert_eq!(none_count, 1, "Expected exactly one runner to get no job");
    }
}

// =============================================================================
// Job Spec Tests
// =============================================================================
//
// These tests verify that the job spec is correctly returned to runners

mod job_spec {
    use super::*;
    use bencher_json::{JobStatus, JsonJobConfig};
    use common::{
        insert_test_job_with_invalid_config, insert_test_job_with_optional_fields,
        insert_test_job_with_project,
    };

    // Test that the spec is included when claiming a job
    #[tokio::test]
    async fn claim_job_includes_spec() {
        let server = TestServer::new().await;
        let admin = server.signup("Admin", "spec1@example.com").await;
        let org = server.create_org(&admin, "Spec Org").await;
        let project = server.create_project(&admin, &org, "Spec Project").await;

        let (_, spec_id) = insert_test_spec(&server);
        let runner = create_runner(&server, &admin.token, "Spec Runner").await;
        let runner_key: &str = runner.key.as_ref();
        let runner_id = get_runner_id(&server, runner.uuid);
        associate_runner_spec(&server, runner_id, spec_id);

        let project_id = get_project_id(&server, project.slug.as_ref());
        let report_id = create_test_report(&server, project_id);
        let _job_uuid = insert_test_job_with_project(&server, report_id, project.uuid, spec_id);

        // Claim the job via channel WS
        let (_ws, claimed) = claim_via_channel(&server, runner.uuid, runner_key, 5).await;
        let claimed_job = claimed.expect("Expected to claim a job");

        // Verify spec is present and has correct values
        assert_eq!(u32::from(claimed_job.spec.cpu), 2);
        assert_eq!(u64::from(claimed_job.spec.memory), 0x0001_0000_0000); // 4 GB
        assert_eq!(u64::from(claimed_job.spec.disk), 10_737_418_240); // 10 GB
        assert!(!claimed_job.spec.network);

        // Verify config has correct values
        let config: &JsonJobConfig = &claimed_job.config;
        assert_eq!(config.project, project.uuid);
        assert_eq!(
            config.digest.as_ref(),
            "sha256:0000000000000000000000000000000000000000000000000000000000000000"
        );
        assert_eq!(u32::from(config.timeout), 3600);
        assert!(config.file_paths.is_none());
    }

    // Test that optional spec fields (entrypoint, cmd, env) are correctly returned
    #[tokio::test]
    async fn claim_job_includes_optional_spec_fields() {
        let server = TestServer::new().await;
        let admin = server.signup("Admin", "spec3@example.com").await;
        let org = server.create_org(&admin, "Spec Optional Org").await;
        let project = server
            .create_project(&admin, &org, "Spec Optional Project")
            .await;

        let (_, spec_id) = insert_test_spec(&server);
        let runner = create_runner(&server, &admin.token, "Spec Optional Runner").await;
        let runner_key: &str = runner.key.as_ref();
        let runner_id = get_runner_id(&server, runner.uuid);
        associate_runner_spec(&server, runner_id, spec_id);

        let project_id = get_project_id(&server, project.slug.as_ref());
        let report_id = create_test_report(&server, project_id);

        // Insert job with optional fields populated
        let job_uuid =
            insert_test_job_with_optional_fields(&server, report_id, project.uuid, spec_id);

        // Claim the job via channel WS
        let (_ws, claimed) = claim_via_channel(&server, runner.uuid, runner_key, 5).await;
        let claimed_job = claimed.expect("Expected to claim a job");
        assert_eq!(job_of(&server, &claimed_job), job_uuid);

        let config = &claimed_job.config;

        // Verify optional fields
        let entrypoint = config.entrypoint.as_ref().expect("Expected entrypoint");
        assert_eq!(entrypoint, &vec!["/bin/sh".to_owned(), "-c".to_owned()]);

        let cmd = config.cmd.as_ref().expect("Expected cmd");
        assert_eq!(cmd, &vec!["cargo".to_owned(), "bench".to_owned()]);

        let env = config.env.as_ref().expect("Expected env");
        assert_eq!(env.get("RUST_LOG"), Some(&"info".to_owned()));
        assert_eq!(env.get("CI"), Some(&"true".to_owned()));

        let file_paths: Vec<&str> = config
            .file_paths
            .as_ref()
            .expect("Expected file_paths")
            .iter()
            .map(|p| p.as_str())
            .collect();
        assert_eq!(file_paths, vec!["/output/results.json", "/tmp/bench.txt"]);
    }

    // Test that invalid spec JSON causes error when claiming
    #[tokio::test]
    async fn claim_job_invalid_spec_returns_error() {
        let server = TestServer::new().await;
        let admin = server.signup("Admin", "spec4@example.com").await;
        let org = server.create_org(&admin, "Spec Invalid Org").await;
        let project = server
            .create_project(&admin, &org, "Spec Invalid Project")
            .await;

        let (_, spec_id) = insert_test_spec(&server);
        let runner = create_runner(&server, &admin.token, "Spec Invalid Runner").await;
        let runner_key: &str = runner.key.as_ref();
        let runner_id = get_runner_id(&server, runner.uuid);
        associate_runner_spec(&server, runner_id, spec_id);

        let project_id = get_project_id(&server, project.slug.as_ref());
        let report_id = create_test_report(&server, project_id);

        // Insert job with invalid config (missing required fields)
        let _job_uuid = insert_test_job_with_invalid_config(&server, report_id, spec_id);

        // Try to claim the job via channel WS - should get an error or close
        let mut ws = connect_channel_ws(&server, runner.uuid, runner_key).await;
        let ready = RunnerMessage::Ready(JsonReady::new(
            Some(PollTimeout::try_from(5).unwrap()),
            Some(common::runner_metadata()),
        ));
        send_msg(&mut ws, &ready).await;

        // The server should close the connection or send an error
        // because the config cannot be parsed
        let result = tokio::time::timeout(std::time::Duration::from_secs(5), ws.next()).await;
        match result {
            Ok(Some(Ok(Message::Text(text)))) => {
                // If the server sent a message, it should NOT be a valid Job
                let msg: ServerMessage = serde_json::from_str(&text).expect("Failed to parse");
                assert!(
                    !matches!(msg, ServerMessage::Job(_)),
                    "Invalid config should not produce a valid Job response"
                );
            },
            // Timed out, stream ended, error, close frame, or non-text message
            Err(_)
            | Ok(
                None
                | Some(
                    Err(_)
                    | Ok(
                        Message::Close(_)
                        | Message::Binary(_)
                        | Message::Ping(_)
                        | Message::Pong(_)
                        | Message::Frame(_),
                    ),
                ),
            ) => {},
        }
    }

    // Test that the config is NOT included in public job listing
    #[tokio::test]
    async fn public_job_list_excludes_spec() {
        let server = TestServer::new().await;
        let admin = server.signup("Admin", "spec2@example.com").await;
        let org = server.create_org(&admin, "Spec Public Org").await;
        let project = server
            .create_project(&admin, &org, "Spec Public Project")
            .await;

        let (_, spec_id) = insert_test_spec(&server);
        let runner = create_runner(&server, &admin.token, "Spec Public Runner").await;
        let runner_key: &str = runner.key.as_ref();
        let runner_id = get_runner_id(&server, runner.uuid);
        associate_runner_spec(&server, runner_id, spec_id);

        let project_id = get_project_id(&server, project.slug.as_ref());
        let report_id = create_test_report(&server, project_id);
        let job_uuid = insert_test_job(&server, report_id, spec_id);

        // Claim the job via channel WS (so it has a runner assigned)
        let (_ws, _claimed) = claim_via_channel(&server, runner.uuid, runner_key, 5).await;

        // Fetch the job via the public project endpoint
        let project_slug: &str = project.slug.as_ref();
        let resp = server
            .client
            .get(server.api_url(&format!("/v0/projects/{project_slug}/jobs/{job_uuid}")))
            .header(
                bencher_json::AUTHORIZATION,
                bencher_json::bearer_header(&admin.token),
            )
            .send()
            .await
            .expect("Request failed");

        assert_eq!(resp.status(), http::StatusCode::OK);
        let job: JsonJob = resp.json().await.expect("Failed to parse response");

        // Config should NOT be included in public API response
        assert!(
            job.config.is_none(),
            "Expected config to be None in public API response"
        );
        assert_eq!(job.status, JobStatus::Claimed);
    }
}

// =============================================================================
// Priority Scheduling Tests
// =============================================================================
//
// These tests verify the tier-based priority scheduling system:
// - Plus: Unlimited concurrent jobs
// - Free: 1 concurrent job per organization
// - Unclaimed: 1 concurrent job per source IP

mod priority_scheduling {
    use super::*;
    use bencher_json::{DateTime, JobStatus, Priority};
    use common::{
        base_timestamp, get_organization_id, insert_test_job_full, insert_test_job_with_timestamp,
    };

    // Test that higher priority jobs are claimed before lower priority ones
    #[tokio::test]
    async fn priority_ordering() {
        let server = TestServer::new().await;
        let admin = server.signup("Admin", "priority1@example.com").await;
        let org = server.create_org(&admin, "Priority Org").await;
        let project = server
            .create_project(&admin, &org, "Priority Project")
            .await;

        let (_, spec_id) = insert_test_spec(&server);
        let runner = create_runner(&server, &admin.token, "Priority Runner").await;
        let runner_key: &str = runner.key.as_ref();
        let runner_id = get_runner_id(&server, runner.uuid);
        associate_runner_spec(&server, runner_id, spec_id);

        let project_id = get_project_id(&server, project.slug.as_ref());
        let org_id = get_organization_id(&server, project_id);
        let report_id = create_test_report(&server, project_id);

        // Insert jobs with different priorities (lower priority first to test ordering)
        let low_job = insert_test_job_full(
            &server,
            report_id,
            project.uuid,
            org_id,
            "10.0.0.1",
            Priority::Unclaimed,
            spec_id,
        );
        let high_job = insert_test_job_full(
            &server,
            report_id,
            project.uuid,
            org_id,
            "10.0.0.2",
            Priority::Plus,
            spec_id,
        );
        let medium_job = insert_test_job_full(
            &server,
            report_id,
            project.uuid,
            org_id,
            "10.0.0.3",
            Priority::Free,
            spec_id,
        );

        // Claim first job - should be the high priority one
        let (_ws, claimed) = claim_via_channel(&server, runner.uuid, runner_key, 1).await;
        let claimed = claimed.expect("Expected to claim a job");
        assert_eq!(
            job_of(&server, &claimed),
            high_job,
            "Expected high priority job to be claimed first"
        );

        // Mark as completed so we can claim the next one
        set_job_status(&server, high_job, JobStatus::Running);
        set_job_status(&server, high_job, JobStatus::Completed);

        // Claim second job - should be the medium priority one
        let (_ws, claimed) = claim_via_channel(&server, runner.uuid, runner_key, 1).await;
        let claimed = claimed.expect("Expected to claim a job");
        assert_eq!(
            job_of(&server, &claimed),
            medium_job,
            "Expected medium priority job to be claimed second"
        );

        // Complete the medium job
        set_job_status(&server, medium_job, JobStatus::Running);
        set_job_status(&server, medium_job, JobStatus::Completed);

        // Claim third job - should be the low priority one
        let (_ws, claimed) = claim_via_channel(&server, runner.uuid, runner_key, 1).await;
        let claimed = claimed.expect("Expected to claim a job");
        assert_eq!(
            job_of(&server, &claimed),
            low_job,
            "Expected low priority job to be claimed last"
        );
    }

    // Test Free tier concurrency limit (1 per organization)
    #[tokio::test]
    async fn free_tier_org_limit() {
        let server = server_with_no_heartbeat_timeout().await;
        let admin = server.signup("Admin", "freetier1@example.com").await;
        let org = server.create_org(&admin, "Free Tier Org").await;
        let project = server
            .create_project(&admin, &org, "Free Tier Project")
            .await;

        let (_, spec_id) = insert_test_spec(&server);
        let runner = create_runner(&server, &admin.token, "Free Tier Runner").await;
        let runner_key: &str = runner.key.as_ref();
        let runner_id = get_runner_id(&server, runner.uuid);
        associate_runner_spec(&server, runner_id, spec_id);

        let project_id = get_project_id(&server, project.slug.as_ref());
        let org_id = get_organization_id(&server, project_id);
        let report_id = create_test_report(&server, project_id);

        // Insert two Free tier jobs for the same org
        let job1 = insert_test_job_full(
            &server,
            report_id,
            project.uuid,
            org_id,
            "10.0.0.1",
            Priority::Free,
            spec_id,
        );
        let _job2 = insert_test_job_full(
            &server,
            report_id,
            project.uuid,
            org_id,
            "10.0.0.2",
            Priority::Free,
            spec_id,
        );

        // Claim first job
        let (_ws, claimed) = claim_via_channel(&server, runner.uuid, runner_key, 1).await;
        assert!(claimed.is_some(), "Expected to claim first job");

        // Mark job as running (not completed)
        set_job_status(&server, job1, JobStatus::Running);

        // Try to claim second job - should fail because org already has a running job
        let (_ws, claimed) = claim_via_channel(&server, runner.uuid, runner_key, 1).await;
        assert!(
            claimed.is_none(),
            "Expected no job to be claimed due to org concurrency limit"
        );
    }

    // Test Unclaimed tier concurrency limit (1 per source IP)
    #[tokio::test]
    async fn unclaimed_tier_ip_limit() {
        let server = server_with_no_heartbeat_timeout().await;
        let admin = server.signup("Admin", "unclaimed1@example.com").await;
        let org = server.create_org(&admin, "Unclaimed Tier Org").await;
        let project = server
            .create_project(&admin, &org, "Unclaimed Tier Project")
            .await;

        let (_, spec_id) = insert_test_spec(&server);
        let runner = create_runner(&server, &admin.token, "Unclaimed Tier Runner").await;
        let runner_key: &str = runner.key.as_ref();
        let runner_id = get_runner_id(&server, runner.uuid);
        associate_runner_spec(&server, runner_id, spec_id);

        let project_id = get_project_id(&server, project.slug.as_ref());
        let org_id = get_organization_id(&server, project_id);
        let report_id = create_test_report(&server, project_id);

        // Insert two Unclaimed tier jobs with same source IP
        let same_ip = "192.168.1.100";
        let job1 = insert_test_job_full(
            &server,
            report_id,
            project.uuid,
            org_id,
            same_ip,
            Priority::Unclaimed,
            spec_id,
        );
        let _job2 = insert_test_job_full(
            &server,
            report_id,
            project.uuid,
            org_id,
            same_ip,
            Priority::Unclaimed,
            spec_id,
        );

        // Claim first job
        let (_ws, claimed) = claim_via_channel(&server, runner.uuid, runner_key, 1).await;
        assert!(claimed.is_some(), "Expected to claim first job");

        // Mark job as running
        set_job_status(&server, job1, JobStatus::Running);

        // Try to claim second job - should fail because same IP already has a running job
        let (_ws, claimed) = claim_via_channel(&server, runner.uuid, runner_key, 1).await;
        assert!(
            claimed.is_none(),
            "Expected no job to be claimed due to IP concurrency limit"
        );
    }

    // Test that different source IPs can run Unclaimed jobs concurrently
    #[tokio::test]
    async fn unclaimed_tier_different_ips() {
        let server = TestServer::new().await;
        let admin = server.signup("Admin", "unclaimed2@example.com").await;
        let org = server.create_org(&admin, "Unclaimed IPs Org").await;
        let project = server
            .create_project(&admin, &org, "Unclaimed IPs Project")
            .await;

        let (_, spec_id) = insert_test_spec(&server);
        let runner = create_runner(&server, &admin.token, "Unclaimed IPs Runner").await;
        let runner_key: &str = runner.key.as_ref();
        let runner_id = get_runner_id(&server, runner.uuid);
        associate_runner_spec(&server, runner_id, spec_id);

        let project_id = get_project_id(&server, project.slug.as_ref());
        let org_id = get_organization_id(&server, project_id);
        let report_id = create_test_report(&server, project_id);

        // Insert two Unclaimed tier jobs with DIFFERENT source IPs
        let job1 = insert_test_job_full(
            &server,
            report_id,
            project.uuid,
            org_id,
            "10.0.0.1",
            Priority::Unclaimed,
            spec_id,
        );
        let job2 = insert_test_job_full(
            &server,
            report_id,
            project.uuid,
            org_id,
            "10.0.0.2",
            Priority::Unclaimed,
            spec_id,
        );

        // Claim first job
        let (_ws, claimed) = claim_via_channel(&server, runner.uuid, runner_key, 1).await;
        let first_claimed = claimed.expect("Expected to claim first job");

        // Mark job as running
        set_job_status(&server, job_of(&server, &first_claimed), JobStatus::Running);

        // Claim second job - should succeed because different IP
        let (_ws, claimed) = claim_via_channel(&server, runner.uuid, runner_key, 1).await;
        let second_claimed = claimed.expect("Expected to claim second job with different IP");

        // Verify both jobs were claimed
        assert!(
            (job_of(&server, &first_claimed) == job1 && job_of(&server, &second_claimed) == job2)
                || (job_of(&server, &first_claimed) == job2
                    && job_of(&server, &second_claimed) == job1),
            "Expected both jobs to be claimed"
        );
    }

    // Test Plus tier unlimited concurrency
    #[tokio::test]
    async fn enterprise_tier_unlimited() {
        let server = TestServer::new().await;
        let admin = server.signup("Admin", "enterprise1@example.com").await;
        let org = server.create_org(&admin, "Enterprise Tier Org").await;
        let project = server
            .create_project(&admin, &org, "Enterprise Tier Project")
            .await;

        let (_, spec_id) = insert_test_spec(&server);
        let runner = create_runner(&server, &admin.token, "Enterprise Tier Runner").await;
        let runner_key: &str = runner.key.as_ref();
        let runner_id = get_runner_id(&server, runner.uuid);
        associate_runner_spec(&server, runner_id, spec_id);

        let project_id = get_project_id(&server, project.slug.as_ref());
        let org_id = get_organization_id(&server, project_id);
        let report_id = create_test_report(&server, project_id);

        // Insert multiple Enterprise tier jobs for the same org
        let job1 = insert_test_job_full(
            &server,
            report_id,
            project.uuid,
            org_id,
            "10.0.0.1",
            Priority::Plus,
            spec_id,
        );
        let job2 = insert_test_job_full(
            &server,
            report_id,
            project.uuid,
            org_id,
            "10.0.0.1",
            Priority::Plus,
            spec_id,
        );

        // Claim first job
        let (_ws, claimed) = claim_via_channel(&server, runner.uuid, runner_key, 1).await;
        let first_claimed = claimed.expect("Expected to claim first job");

        // Mark job as running (not completed)
        set_job_status(&server, job_of(&server, &first_claimed), JobStatus::Running);

        // Claim second job - should succeed because Enterprise tier has no limit
        let (_ws, claimed) = claim_via_channel(&server, runner.uuid, runner_key, 1).await;
        let second_claimed = claimed.expect("Enterprise tier should allow concurrent jobs");

        // Verify both distinct jobs were claimed
        assert!(
            (job_of(&server, &first_claimed) == job1 && job_of(&server, &second_claimed) == job2)
                || (job_of(&server, &first_claimed) == job2
                    && job_of(&server, &second_claimed) == job1),
            "Expected both Enterprise tier jobs to be claimed concurrently"
        );
    }

    // Test that high priority job skips blocked lower priority jobs
    #[tokio::test]
    async fn high_priority_skips_blocked() {
        let server = server_with_no_heartbeat_timeout().await;
        let admin = server.signup("Admin", "skipblocked@example.com").await;
        let org = server.create_org(&admin, "Skip Blocked Org").await;
        let project = server
            .create_project(&admin, &org, "Skip Blocked Project")
            .await;

        let (_, spec_id) = insert_test_spec(&server);
        let runner = create_runner(&server, &admin.token, "Skip Blocked Runner").await;
        let runner_key: &str = runner.key.as_ref();
        let runner_id = get_runner_id(&server, runner.uuid);
        associate_runner_spec(&server, runner_id, spec_id);

        let project_id = get_project_id(&server, project.slug.as_ref());
        let org_id = get_organization_id(&server, project_id);
        let report_id = create_test_report(&server, project_id);

        // Insert a Free tier job and mark it as running to block the org
        let blocking_job = insert_test_job_full(
            &server,
            report_id,
            project.uuid,
            org_id,
            "10.0.0.1",
            Priority::Free,
            spec_id,
        );

        // Claim and start the blocking job
        let (_ws, _claimed) = claim_via_channel(&server, runner.uuid, runner_key, 1).await;
        set_job_status(&server, blocking_job, JobStatus::Running);

        // Insert a blocked Free tier job and an unblocked Enterprise tier job
        let _blocked_job = insert_test_job_full(
            &server,
            report_id,
            project.uuid,
            org_id,
            "10.0.0.2",
            Priority::Free,
            spec_id,
        );
        let enterprise_job = insert_test_job_full(
            &server,
            report_id,
            project.uuid,
            org_id,
            "10.0.0.3",
            Priority::Plus,
            spec_id,
        );

        // Try to claim - should get the Enterprise job (skipping the blocked Free tier job)
        let (_ws, claimed) = claim_via_channel(&server, runner.uuid, runner_key, 1).await;
        let claimed = claimed.expect("Expected to claim Enterprise job");
        assert_eq!(
            job_of(&server, &claimed),
            enterprise_job,
            "Expected Enterprise job to be claimed, skipping blocked Free tier job"
        );
    }

    // Test FIFO ordering within same priority level
    #[tokio::test]
    async fn fifo_within_same_priority() {
        let server = TestServer::new().await;
        let admin = server.signup("Admin", "fifo1@example.com").await;
        let org = server.create_org(&admin, "FIFO Org").await;
        let project = server.create_project(&admin, &org, "FIFO Project").await;

        let (_, spec_id) = insert_test_spec(&server);
        let runner = create_runner(&server, &admin.token, "FIFO Runner").await;
        let runner_key: &str = runner.key.as_ref();
        let runner_id = get_runner_id(&server, runner.uuid);
        associate_runner_spec(&server, runner_id, spec_id);

        let project_id = get_project_id(&server, project.slug.as_ref());
        let org_id = get_organization_id(&server, project_id);
        let report_id = create_test_report(&server, project_id);

        // Insert jobs with same priority - should be claimed in creation order (FIFO)
        // Use Enterprise tier so there's no concurrency blocking
        // Use explicit timestamps to guarantee deterministic ordering
        let base_ts = base_timestamp();
        let ts1 = base_ts;
        let ts2 = DateTime::try_from(base_ts.timestamp() + 1).unwrap();
        let ts3 = DateTime::try_from(base_ts.timestamp() + 2).unwrap();
        let first_job = insert_test_job_with_timestamp(
            &server,
            report_id,
            project.uuid,
            org_id,
            "10.0.0.1",
            Priority::Plus,
            ts1,
            spec_id,
        );
        let second_job = insert_test_job_with_timestamp(
            &server,
            report_id,
            project.uuid,
            org_id,
            "10.0.0.2",
            Priority::Plus,
            ts2,
            spec_id,
        );
        let third_job = insert_test_job_with_timestamp(
            &server,
            report_id,
            project.uuid,
            org_id,
            "10.0.0.3",
            Priority::Plus,
            ts3,
            spec_id,
        );

        // Claim first - should be first_job (created first)
        let (_ws, claimed) = claim_via_channel(&server, runner.uuid, runner_key, 1).await;
        let claimed = claimed.expect("Expected to claim a job");
        assert_eq!(
            job_of(&server, &claimed),
            first_job,
            "Expected first created job to be claimed first"
        );

        // Complete the job
        set_job_status(&server, first_job, JobStatus::Running);
        set_job_status(&server, first_job, JobStatus::Completed);

        // Claim second - should be second_job
        let (_ws, claimed) = claim_via_channel(&server, runner.uuid, runner_key, 1).await;
        let claimed = claimed.expect("Expected to claim a job");
        assert_eq!(
            job_of(&server, &claimed),
            second_job,
            "Expected second created job to be claimed second"
        );

        // Complete second job
        set_job_status(&server, second_job, JobStatus::Running);
        set_job_status(&server, second_job, JobStatus::Completed);

        // Claim third - should be third_job
        let (_ws, claimed) = claim_via_channel(&server, runner.uuid, runner_key, 1).await;
        let claimed = claimed.expect("Expected to claim a job");
        assert_eq!(
            job_of(&server, &claimed),
            third_job,
            "Expected third created job to be claimed third"
        );
    }

    // Test Free tier with different organizations can run concurrently
    #[tokio::test]
    async fn free_tier_different_orgs() {
        let server = TestServer::new().await;
        let admin = server.signup("Admin", "freedifforg@example.com").await;

        // Create two different organizations
        let org1 = server.create_org(&admin, "Free Tier Org 1").await;
        let org2 = server.create_org(&admin, "Free Tier Org 2").await;
        let project1 = server
            .create_project(&admin, &org1, "Free Tier Project 1")
            .await;
        let project2 = server
            .create_project(&admin, &org2, "Free Tier Project 2")
            .await;

        let (_, spec_id) = insert_test_spec(&server);
        let runner = create_runner(&server, &admin.token, "Free Diff Org Runner").await;
        let runner_key: &str = runner.key.as_ref();
        let runner_id = get_runner_id(&server, runner.uuid);
        associate_runner_spec(&server, runner_id, spec_id);

        let project1_id = get_project_id(&server, project1.slug.as_ref());
        let org1_id = get_organization_id(&server, project1_id);
        let report1_id = create_test_report(&server, project1_id);

        let project2_id = get_project_id(&server, project2.slug.as_ref());
        let org2_id = get_organization_id(&server, project2_id);
        let report2_id = create_test_report(&server, project2_id);

        // Insert Free tier jobs for different orgs
        let job1 = insert_test_job_full(
            &server,
            report1_id,
            project1.uuid,
            org1_id,
            "10.0.0.1",
            Priority::Free,
            spec_id,
        );
        let job2 = insert_test_job_full(
            &server,
            report2_id,
            project2.uuid,
            org2_id,
            "10.0.0.2",
            Priority::Free,
            spec_id,
        );

        // Claim first job
        let (_ws, claimed) = claim_via_channel(&server, runner.uuid, runner_key, 1).await;
        let first_claimed = claimed.expect("Expected to claim first job");

        // Mark job as running
        set_job_status(&server, job_of(&server, &first_claimed), JobStatus::Running);

        // Claim second job - should succeed because different org
        let (_ws, claimed) = claim_via_channel(&server, runner.uuid, runner_key, 1).await;
        let second_claimed =
            claimed.expect("Different orgs should allow concurrent Free tier jobs");

        assert!(
            (job_of(&server, &first_claimed) == job1 && job_of(&server, &second_claimed) == job2)
                || (job_of(&server, &first_claimed) == job2
                    && job_of(&server, &second_claimed) == job1),
            "Expected both Free tier jobs from different orgs to be claimed"
        );
    }

    // Test that completing a job unblocks the next job
    #[tokio::test]
    async fn job_completion_unblocks() {
        let server = server_with_no_heartbeat_timeout().await;
        let admin = server.signup("Admin", "unblock1@example.com").await;
        let org = server.create_org(&admin, "Unblock Org").await;
        let project = server.create_project(&admin, &org, "Unblock Project").await;

        let (_, spec_id) = insert_test_spec(&server);
        let runner = create_runner(&server, &admin.token, "Unblock Runner").await;
        let runner_key: &str = runner.key.as_ref();
        let runner_id = get_runner_id(&server, runner.uuid);
        associate_runner_spec(&server, runner_id, spec_id);

        let project_id = get_project_id(&server, project.slug.as_ref());
        let org_id = get_organization_id(&server, project_id);
        let report_id = create_test_report(&server, project_id);

        // Insert two Free tier jobs for the same org
        let job1 = insert_test_job_full(
            &server,
            report_id,
            project.uuid,
            org_id,
            "10.0.0.1",
            Priority::Free,
            spec_id,
        );
        let job2 = insert_test_job_full(
            &server,
            report_id,
            project.uuid,
            org_id,
            "10.0.0.2",
            Priority::Free,
            spec_id,
        );

        // Claim and start first job
        let (_ws, claimed) = claim_via_channel(&server, runner.uuid, runner_key, 1).await;
        let first_claimed = claimed.expect("Expected to claim first job");

        set_job_status(&server, job_of(&server, &first_claimed), JobStatus::Running);

        // Try to claim second job - should fail (org blocked)
        let (_ws, claimed) = claim_via_channel(&server, runner.uuid, runner_key, 1).await;
        assert!(
            claimed.is_none(),
            "Second job should be blocked while first is running"
        );

        // Complete the first job
        set_job_status(
            &server,
            job_of(&server, &first_claimed),
            JobStatus::Completed,
        );

        // Now try to claim second job - should succeed (org no longer blocked)
        let (_ws, claimed) = claim_via_channel(&server, runner.uuid, runner_key, 1).await;
        let second_claimed = claimed.expect("Second job should be claimable after first completes");

        // Verify we got the second job (not the completed first one)
        let expected_second = if job_of(&server, &first_claimed) == job1 {
            job2
        } else {
            job1
        };
        assert_eq!(
            job_of(&server, &second_claimed),
            expected_second,
            "Expected second job to be claimed after first completes"
        );
    }

    // Test that Free tier is blocked while Plus tier is not for the same org
    #[tokio::test]
    async fn free_blocked_plus_unblocked() {
        let server = server_with_no_heartbeat_timeout().await;
        let admin = server.signup("Admin", "boundary1@example.com").await;
        let org = server.create_org(&admin, "Boundary Org").await;
        let project = server
            .create_project(&admin, &org, "Boundary Project")
            .await;

        let (_, spec_id) = insert_test_spec(&server);
        let runner = create_runner(&server, &admin.token, "Boundary Runner").await;
        let runner_key: &str = runner.key.as_ref();
        let runner_id = get_runner_id(&server, runner.uuid);
        associate_runner_spec(&server, runner_id, spec_id);

        let project_id = get_project_id(&server, project.slug.as_ref());
        let org_id = get_organization_id(&server, project_id);
        let report_id = create_test_report(&server, project_id);

        // Insert a Free tier job and mark it as running to block the org for Free tier
        let blocking_job = insert_test_job_full(
            &server,
            report_id,
            project.uuid,
            org_id,
            "10.0.0.1",
            Priority::Free,
            spec_id,
        );

        // Claim and start the blocking job
        let (_ws, _claimed) = claim_via_channel(&server, runner.uuid, runner_key, 1).await;
        set_job_status(&server, blocking_job, JobStatus::Running);

        // Insert another Free tier job (should be blocked by org concurrency)
        let _free_blocked = insert_test_job_full(
            &server,
            report_id,
            project.uuid,
            org_id,
            "10.0.0.2",
            Priority::Free,
            spec_id,
        );

        // Insert a Plus tier job (should NOT be blocked)
        let plus_job = insert_test_job_full(
            &server,
            report_id,
            project.uuid,
            org_id,
            "10.0.0.3",
            Priority::Plus,
            spec_id,
        );

        // Try to claim - should get the Plus tier job, not the blocked Free tier job
        let (_ws, claimed) = claim_via_channel(&server, runner.uuid, runner_key, 1).await;
        let claimed = claimed.expect("Expected to claim Plus tier job");
        assert_eq!(
            job_of(&server, &claimed),
            plus_job,
            "Plus tier should be unlimited, not blocked like Free tier"
        );
    }

    // Test Unclaimed tier blocked by IP while Free tier from different org succeeds
    #[tokio::test]
    async fn unclaimed_blocked_free_different_org_unblocked() {
        let server = server_with_no_heartbeat_timeout().await;
        let admin = server.signup("Admin", "boundary2@example.com").await;
        let org = server.create_org(&admin, "Boundary UF Org").await;
        let project = server
            .create_project(&admin, &org, "Boundary UF Project")
            .await;

        let (_, spec_id) = insert_test_spec(&server);
        let runner = create_runner(&server, &admin.token, "Boundary UF Runner").await;
        let runner_key: &str = runner.key.as_ref();
        let runner_id = get_runner_id(&server, runner.uuid);
        associate_runner_spec(&server, runner_id, spec_id);

        let project_id = get_project_id(&server, project.slug.as_ref());
        let org_id = get_organization_id(&server, project_id);
        let report_id = create_test_report(&server, project_id);

        // Start an Unclaimed job with same source IP to block that IP
        let same_ip = "192.168.1.50";
        let blocking_job = insert_test_job_full(
            &server,
            report_id,
            project.uuid,
            org_id,
            same_ip,
            Priority::Unclaimed,
            spec_id,
        );

        // Claim and start the blocking job
        let (_ws, _claimed) = claim_via_channel(&server, runner.uuid, runner_key, 1).await;
        set_job_status(&server, blocking_job, JobStatus::Running);

        // Insert Unclaimed job with same IP (should be blocked by IP)
        let _unclaimed_blocked = insert_test_job_full(
            &server,
            report_id,
            project.uuid,
            org_id,
            same_ip,
            Priority::Unclaimed,
            spec_id,
        );

        // Insert Free tier job with same IP and same org
        // Blocked by org concurrency (running Unclaimed job counts against org)
        let _free_same_org = insert_test_job_full(
            &server,
            report_id,
            project.uuid,
            org_id,
            same_ip,
            Priority::Free,
            spec_id,
        );

        // Insert a Free tier job with DIFFERENT IP and DIFFERENT org to prove Free tier works
        let org2 = server.create_org(&admin, "Boundary UF Org 2").await;
        let project2 = server
            .create_project(&admin, &org2, "Boundary UF Project 2")
            .await;
        let second_project_id = get_project_id(&server, project2.slug.as_ref());
        let second_org_id = get_organization_id(&server, second_project_id);
        let second_report_id = create_test_report(&server, second_project_id);

        let free_unblocked = insert_test_job_full(
            &server,
            second_report_id,
            project2.uuid,
            second_org_id,
            "10.0.0.99",
            Priority::Free,
            spec_id,
        );

        // Try to claim - should get the Free tier job from different org
        let (_ws, claimed) = claim_via_channel(&server, runner.uuid, runner_key, 1).await;
        let claimed = claimed.expect("Expected to claim unblocked Free tier job");
        assert_eq!(
            job_of(&server, &claimed),
            free_unblocked,
            "Free tier from different org should be claimable"
        );
    }

    // Test that jobs with identical timestamps are ordered deterministically by id
    #[tokio::test]
    async fn fifo_same_timestamp_tiebreaker() {
        use common::insert_test_job_with_timestamp;

        let server = TestServer::new().await;
        let admin = server.signup("Admin", "fifo-tie@example.com").await;
        let org = server.create_org(&admin, "FIFO Tie Org").await;
        let project = server
            .create_project(&admin, &org, "FIFO Tie Project")
            .await;

        let (_, spec_id) = insert_test_spec(&server);
        let runner = create_runner(&server, &admin.token, "FIFO Tie Runner").await;
        let runner_key: &str = runner.key.as_ref();
        let runner_id = get_runner_id(&server, runner.uuid);
        associate_runner_spec(&server, runner_id, spec_id);

        let project_id = get_project_id(&server, project.slug.as_ref());
        let org_id = get_organization_id(&server, project_id);
        let report_id = create_test_report(&server, project_id);

        // Use a single fixed timestamp for all jobs so the `created` column is identical.
        let fixed_ts = base_timestamp();

        // Insert 3 Enterprise-tier jobs with the exact same timestamp.
        // They will get sequential database IDs.
        let first_job = insert_test_job_with_timestamp(
            &server,
            report_id,
            project.uuid,
            org_id,
            "10.0.0.1",
            Priority::Plus,
            fixed_ts,
            spec_id,
        );
        let second_job = insert_test_job_with_timestamp(
            &server,
            report_id,
            project.uuid,
            org_id,
            "10.0.0.2",
            Priority::Plus,
            fixed_ts,
            spec_id,
        );
        let third_job = insert_test_job_with_timestamp(
            &server,
            report_id,
            project.uuid,
            org_id,
            "10.0.0.3",
            Priority::Plus,
            fixed_ts,
            spec_id,
        );

        // Claim first - should be first_job (lowest id)
        let (_ws, claimed) = claim_via_channel(&server, runner.uuid, runner_key, 1).await;
        let claimed = claimed.expect("Expected to claim a job");
        assert_eq!(
            job_of(&server, &claimed),
            first_job,
            "Expected first inserted job (lowest id) to be claimed first"
        );

        // Complete the job
        set_job_status(&server, first_job, JobStatus::Running);
        set_job_status(&server, first_job, JobStatus::Completed);

        // Claim second - should be second_job
        let (_ws, claimed) = claim_via_channel(&server, runner.uuid, runner_key, 1).await;
        let claimed = claimed.expect("Expected to claim a job");
        assert_eq!(
            job_of(&server, &claimed),
            second_job,
            "Expected second inserted job to be claimed second"
        );

        // Complete the second job
        set_job_status(&server, second_job, JobStatus::Running);
        set_job_status(&server, second_job, JobStatus::Completed);

        // Claim third - should be third_job
        let (_ws, claimed) = claim_via_channel(&server, runner.uuid, runner_key, 1).await;
        let claimed = claimed.expect("Expected to claim a job");
        assert_eq!(
            job_of(&server, &claimed),
            third_job,
            "Expected third inserted job to be claimed last"
        );
    }
}

// =============================================================================
// Poll Timeout Boundary Tests
// =============================================================================

mod poll_timeout_boundaries {
    use super::*;

    // poll_timeout: 0 is below PollTimeout::MIN (1), so PollTimeout::try_from fails.
    // Sending an invalid Ready message should cause the server to close the connection
    // or ignore it.
    #[tokio::test]
    async fn poll_timeout_zero_rejected() {
        let server = TestServer::new().await;
        let admin = server.signup("Admin", "poll-zero@example.com").await;

        let (_, spec_id) = insert_test_spec(&server);
        let runner = create_runner(&server, &admin.token, "Poll Zero Runner").await;
        let runner_key: &str = runner.key.as_ref();
        let runner_id = get_runner_id(&server, runner.uuid);
        associate_runner_spec(&server, runner_id, spec_id);

        let mut ws = connect_channel_ws(&server, runner.uuid, runner_key).await;

        // Send a raw Ready message with poll_timeout: 0 (which is invalid)
        let raw_msg = r#"{"event":"ready","poll_timeout":0}"#;
        ws.send(Message::Text(raw_msg.into()))
            .await
            .expect("Failed to send message");

        // The server should close the connection or send an error
        let result = tokio::time::timeout(std::time::Duration::from_secs(2), ws.next()).await;
        match result {
            Ok(Some(Ok(Message::Text(text)))) => {
                // If we get a response, it should not be a Job
                let msg: Result<ServerMessage, _> = serde_json::from_str(&text);
                if let Ok(msg) = msg {
                    assert!(
                        !matches!(msg, ServerMessage::Job(_)),
                        "poll_timeout: 0 should not produce a Job"
                    );
                }
            },
            // Timed out, stream ended, close frame, error, or non-text message
            Err(_)
            | Ok(
                None
                | Some(
                    Err(_)
                    | Ok(
                        Message::Close(_)
                        | Message::Binary(_)
                        | Message::Ping(_)
                        | Message::Pong(_)
                        | Message::Frame(_),
                    ),
                ),
            ) => {},
        }
    }

    // poll_timeout: 901 is above PollTimeout::MAX (900), so serde deserialization
    // fails on the server. The server closes the connection due to invalid message.
    #[tokio::test]
    async fn poll_timeout_exceeds_max() {
        let server = TestServer::new().await;
        let admin = server.signup("Admin", "poll-max@example.com").await;

        let (_, spec_id) = insert_test_spec(&server);
        let runner = create_runner(&server, &admin.token, "Poll Max Runner").await;
        let runner_key: &str = runner.key.as_ref();
        let runner_id = get_runner_id(&server, runner.uuid);
        associate_runner_spec(&server, runner_id, spec_id);

        // Send a raw Ready with poll_timeout: 901 (above max 900, server closes connection)
        let mut ws = connect_channel_ws(&server, runner.uuid, runner_key).await;
        let raw_msg = r#"{"event":"ready","poll_timeout":901}"#;
        ws.send(Message::Text(raw_msg.into()))
            .await
            .expect("Failed to send message");

        // Server should close the connection due to invalid message
        assert_ws_closed(&mut ws).await;
    }
}

// =============================================================================
// Concurrency Safety Tests
// =============================================================================
//
// These tests validate that the TOCTOU fix prevents concurrent runners from
// bypassing tier-based concurrency limits.

mod concurrency_safety {
    use super::*;
    use bencher_json::Priority;
    use common::{get_organization_id, insert_test_job_full};

    // Two runners race to claim Free-tier jobs for the same org.
    // Only one should claim because of the 1-per-org concurrency limit.
    // This validates the TOCTOU fix: read+check+update under a single write lock.
    #[tokio::test]
    async fn concurrent_free_tier_claim_respects_org_limit() {
        let server = server_with_no_heartbeat_timeout().await;
        let admin = server.signup("Admin", "concurrent-free@example.com").await;
        let org = server.create_org(&admin, "Concurrent Free Org").await;
        let project = server
            .create_project(&admin, &org, "Concurrent Free Project")
            .await;

        let (_, spec_id) = insert_test_spec(&server);
        let runner1 = create_runner(&server, &admin.token, "Conc Free Runner 1").await;
        let runner1_key: String = runner1.key.as_ref().to_owned();
        let runner1_id = get_runner_id(&server, runner1.uuid);
        associate_runner_spec(&server, runner1_id, spec_id);
        let runner2 = create_runner(&server, &admin.token, "Conc Free Runner 2").await;
        let runner2_key: String = runner2.key.as_ref().to_owned();
        let runner2_id = get_runner_id(&server, runner2.uuid);
        associate_runner_spec(&server, runner2_id, spec_id);

        let project_id = get_project_id(&server, project.slug.as_ref());
        let org_id = get_organization_id(&server, project_id);
        let report_id = create_test_report(&server, project_id);

        // Insert two Free tier jobs for the same org
        let _job1 = insert_test_job_full(
            &server,
            report_id,
            project.uuid,
            org_id,
            "10.0.0.1",
            Priority::Free,
            spec_id,
        );
        let _job2 = insert_test_job_full(
            &server,
            report_id,
            project.uuid,
            org_id,
            "10.0.0.2",
            Priority::Free,
            spec_id,
        );

        // Race both runners to claim simultaneously via channel WS
        let (result1, result2) = (
            claim_via_channel(&server, runner1.uuid, &runner1_key, 1),
            claim_via_channel(&server, runner2.uuid, &runner2_key, 1),
        )
            .join()
            .await;

        let (_ws1, job1) = result1;
        let (_ws2, job2) = result2;

        let claimed_count = [&job1, &job2].iter().filter(|j| j.is_some()).count();

        // Free tier: at most 1 concurrent job per org.
        // After the first claim, the second runner should see the org as blocked.
        assert_eq!(
            claimed_count, 1,
            "Free tier allows at most 1 concurrent job per org"
        );
    }

    // Two runners race to claim Unclaimed-tier jobs for the same source IP.
    // The concurrency limit should prevent both from claiming simultaneously.
    #[tokio::test]
    async fn concurrent_unclaimed_tier_claim_respects_ip_limit() {
        let server = server_with_no_heartbeat_timeout().await;
        let admin = server
            .signup("Admin", "concurrent-unclaimed@example.com")
            .await;
        let org = server.create_org(&admin, "Concurrent Unclaimed Org").await;
        let project = server
            .create_project(&admin, &org, "Concurrent Unclaimed Project")
            .await;

        let (_, spec_id) = insert_test_spec(&server);
        let runner1 = create_runner(&server, &admin.token, "Conc Uncl Runner 1").await;
        let runner1_key: String = runner1.key.as_ref().to_owned();
        let runner1_id = get_runner_id(&server, runner1.uuid);
        associate_runner_spec(&server, runner1_id, spec_id);
        let runner2 = create_runner(&server, &admin.token, "Conc Uncl Runner 2").await;
        let runner2_key: String = runner2.key.as_ref().to_owned();
        let runner2_id = get_runner_id(&server, runner2.uuid);
        associate_runner_spec(&server, runner2_id, spec_id);

        let project_id = get_project_id(&server, project.slug.as_ref());
        let org_id = get_organization_id(&server, project_id);
        let report_id = create_test_report(&server, project_id);

        // Insert two Unclaimed tier jobs with the same source IP
        let same_ip = "192.168.1.200";
        let _job1 = insert_test_job_full(
            &server,
            report_id,
            project.uuid,
            org_id,
            same_ip,
            Priority::Unclaimed,
            spec_id,
        );
        let _job2 = insert_test_job_full(
            &server,
            report_id,
            project.uuid,
            org_id,
            same_ip,
            Priority::Unclaimed,
            spec_id,
        );

        // Race both runners to claim simultaneously via channel WS
        let (result1, result2) = (
            claim_via_channel(&server, runner1.uuid, &runner1_key, 1),
            claim_via_channel(&server, runner2.uuid, &runner2_key, 1),
        )
            .join()
            .await;

        let (_ws1, job1) = result1;
        let (_ws2, job2) = result2;

        let claimed_count = [&job1, &job2].iter().filter(|j| j.is_some()).count();

        // Unclaimed tier: at most 1 concurrent job per source IP.
        // After the first claim, the second runner should see the IP as blocked.
        assert_eq!(
            claimed_count, 1,
            "Unclaimed tier allows at most 1 concurrent job per source IP"
        );
    }
}

// =============================================================================
// Auth Cross-validation Tests
// =============================================================================

// A valid user API key, not a runner key, should be rejected on the runner channel endpoint
#[tokio::test]
async fn user_key_rejected_on_runner_endpoint() {
    let server = TestServer::new().await;
    let admin = server.signup("Admin", "userkey@example.com").await;

    let runner = create_runner(&server, &admin.token, "User Key Test Runner").await;

    let result = try_connect_channel_ws(&server, runner.uuid, &admin.token).await;
    match result {
        Err(_) => {},
        Ok(mut ws) => assert_ws_closed(&mut ws).await,
    }
}

// =============================================================================
// Multi-Spec Claiming Tests
// =============================================================================

/// A runner associated with multiple specs can claim jobs requiring any of them.
/// Uses Plus priority to avoid per-IP concurrency limits on the unclaimed tier.
#[tokio::test]
async fn runner_multiple_specs_claims_matching_jobs() {
    use bencher_json::Priority;
    use common::insert_test_job_full;

    let server = TestServer::new().await;
    let admin = server.signup("Admin", "multispec@example.com").await;
    let org = server.create_org(&admin, "Multi Spec Org").await;
    let project = server
        .create_project(&admin, &org, "Multi Spec Project")
        .await;

    // Create two different specs
    let (_, spec_x86_id) = insert_test_spec_full(
        &server,
        "linux",
        "x86_64",
        2,
        0x0001_0000_0000,
        10_737_418_240,
        false,
    );
    let (_, spec_arm_id) = insert_test_spec_full(
        &server,
        "linux",
        "aarch64",
        4,
        0x0002_0000_0000,
        21_474_836_480,
        true,
    );

    // Create a runner and associate it with both specs
    let runner = create_runner(&server, &admin.token, "Multi Spec Runner").await;
    let runner_key: &str = runner.key.as_ref();
    let runner_id = get_runner_id(&server, runner.uuid);
    associate_runner_spec(&server, runner_id, spec_x86_id);
    associate_runner_spec(&server, runner_id, spec_arm_id);

    // Insert jobs with Plus priority (unlimited concurrency) to avoid IP limits
    let project_id = get_project_id(&server, project.slug.as_ref());
    let report_id = create_test_report(&server, project_id);
    let org_id = common::get_organization_id(&server, project_id);
    let job_a = insert_test_job_full(
        &server,
        report_id,
        project.uuid,
        org_id,
        common::TEST_SOURCE_IP,
        Priority::Plus,
        spec_x86_id,
    );
    let job_b = insert_test_job_full(
        &server,
        report_id,
        project.uuid,
        org_id,
        common::TEST_SOURCE_IP,
        Priority::Plus,
        spec_arm_id,
    );

    // First claim should get one job
    let (_ws, first) = claim_via_channel(&server, runner.uuid, runner_key, 1).await;
    let first = first.expect("Expected to claim first job");

    // Second claim should get the other job
    let (_ws, second) = claim_via_channel(&server, runner.uuid, runner_key, 1).await;
    let second = second.expect("Expected to claim second job");

    // Both jobs should have been claimed (order depends on priority/FIFO)
    let claimed_uuids = [job_of(&server, &first), job_of(&server, &second)];
    assert!(
        claimed_uuids.contains(&job_a),
        "Job A should have been claimed"
    );
    assert!(
        claimed_uuids.contains(&job_b),
        "Job B should have been claimed"
    );
    assert_ne!(
        job_of(&server, &first),
        job_of(&server, &second),
        "Should claim two different jobs"
    );
}

// =============================================================================
// Auth-Boundary Tests (Fix 16)
// =============================================================================

/// Non-admin user cannot PATCH a runner.
#[tokio::test]
async fn non_admin_cannot_patch_runner() {
    let server = TestServer::new().await;
    let admin = server.signup("Admin", "auth-patch-admin@example.com").await;
    let user = server.signup("User", "auth-patch-user@example.com").await;

    let runner = create_runner(&server, &admin.token, "Patch Auth Runner").await;

    let body = serde_json::json!({ "name": "Renamed Runner" });
    let resp = server
        .client
        .patch(server.api_url(&format!("/v0/runners/{}", runner.uuid)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .json(&body)
        .send()
        .await
        .expect("Request failed");

    assert_eq!(
        resp.status(),
        http::StatusCode::FORBIDDEN,
        "Non-admin should not be able to PATCH a runner"
    );
}

/// Wrong runner's token cannot connect to a different runner's channel.
#[tokio::test]
async fn wrong_runner_key_claim() {
    let server = TestServer::new().await;
    let admin = server.signup("Admin", "auth-wrong-claim@example.com").await;

    let runner1 = create_runner(&server, &admin.token, "Auth Runner One").await;
    let runner2 = create_runner(&server, &admin.token, "Auth Runner Two").await;
    let runner2_key: &str = runner2.key.as_ref();

    // Use runner2's token to connect to runner1's channel endpoint
    let result = try_connect_channel_ws(&server, runner1.uuid, runner2_key).await;
    match result {
        Err(_) => {},
        Ok(mut ws) => assert_ws_closed(&mut ws).await,
    }
}

/// Archived runner's token cannot connect to channel.
#[tokio::test]
async fn archived_runner_key_rejected() {
    let server = TestServer::new().await;
    let admin = server.signup("Admin", "auth-archived@example.com").await;

    let (_, spec_id) = insert_test_spec(&server);
    let runner = create_runner(&server, &admin.token, "Archived Auth Runner").await;
    let runner_key: &str = runner.key.as_ref();
    let runner_id = get_runner_id(&server, runner.uuid);
    associate_runner_spec(&server, runner_id, spec_id);

    // Archive the runner
    let body = serde_json::json!({ "archived": true });
    server
        .client
        .patch(server.api_url(&format!("/v0/runners/{}", runner.uuid)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&admin.token),
        )
        .json(&body)
        .send()
        .await
        .expect("Request failed");

    // Try to connect with the archived runner's token
    let result = try_connect_channel_ws(&server, runner.uuid, runner_key).await;
    match result {
        Err(_) => {},
        Ok(mut ws) => assert_ws_closed(&mut ws).await,
    }
}

// =============================================================================
// Additional Concurrency Tier Tests (Fix 2)
// =============================================================================

/// Free tier: blocked when same org has in-flight, even from a different runner.
#[tokio::test]
async fn free_tier_blocked_same_org_different_runner() {
    let server = server_with_no_heartbeat_timeout().await;
    let admin = server.signup("Admin", "free-diff-runner@example.com").await;
    let org = server.create_org(&admin, "Free DiffRunner Org").await;
    let project = server
        .create_project(&admin, &org, "Free DiffRunner Proj")
        .await;

    let (_, spec_id) = insert_test_spec(&server);
    let runner1 = create_runner(&server, &admin.token, "FreeOrgRunner1").await;
    let runner1_key: &str = runner1.key.as_ref();
    let runner1_id = get_runner_id(&server, runner1.uuid);
    associate_runner_spec(&server, runner1_id, spec_id);
    let runner2 = create_runner(&server, &admin.token, "FreeOrgRunner2").await;
    let runner2_key: &str = runner2.key.as_ref();
    let runner2_id = get_runner_id(&server, runner2.uuid);
    associate_runner_spec(&server, runner2_id, spec_id);

    let project_id = get_project_id(&server, project.slug.as_ref());
    let org_id = common::get_organization_id(&server, project_id);
    let report_id = create_test_report(&server, project_id);

    // Two Free tier jobs for the same org
    let job1 = insert_test_job_full(
        &server,
        report_id,
        project.uuid,
        org_id,
        "10.0.0.1",
        Priority::Free,
        spec_id,
    );
    let _job2 = insert_test_job_full(
        &server,
        report_id,
        project.uuid,
        org_id,
        "10.0.0.2",
        Priority::Free,
        spec_id,
    );

    // Runner1 claims first job
    let (_ws, claimed) = claim_via_channel(&server, runner1.uuid, runner1_key, 1).await;
    assert_eq!(claimed.as_ref().map(|j| job_of(&server, j)), Some(job1));

    // Set to running
    set_job_status(&server, job1, JobStatus::Running);
    set_job_runner_id(&server, job1, runner1_id);

    // Runner2 tries to claim second job — same org, should be blocked
    let (_ws, claimed) = claim_via_channel(&server, runner2.uuid, runner2_key, 1).await;
    assert!(
        claimed.is_none(),
        "Free tier: second job should be blocked for same org"
    );
}

/// Plus tier: mixed scenario where free is blocked but enterprise is claimable.
#[tokio::test]
async fn mixed_tier_free_blocked_enterprise_claimable() {
    let server = TestServer::new().await;
    let admin = server.signup("Admin", "mix-tier@example.com").await;
    let org = server.create_org(&admin, "MixTier Org").await;
    let project = server.create_project(&admin, &org, "MixTier Project").await;

    let (_, spec_id) = insert_test_spec(&server);
    let runner = create_runner(&server, &admin.token, "MixTier Runner").await;
    let runner_key: &str = runner.key.as_ref();
    let runner_id = get_runner_id(&server, runner.uuid);
    associate_runner_spec(&server, runner_id, spec_id);

    let project_id = get_project_id(&server, project.slug.as_ref());
    let org_id = common::get_organization_id(&server, project_id);
    let report_id = create_test_report(&server, project_id);

    // Insert a Free tier job and mark it as running to block the org
    let blocking_job = insert_test_job_full(
        &server,
        report_id,
        project.uuid,
        org_id,
        "10.0.0.1",
        Priority::Free,
        spec_id,
    );
    set_job_status(&server, blocking_job, JobStatus::Running);
    set_job_runner_id(&server, blocking_job, runner_id);

    // Insert a Free tier job (should be blocked) and an Enterprise tier job (should be claimable)
    let _free_job = insert_test_job_full(
        &server,
        report_id,
        project.uuid,
        org_id,
        "10.0.0.2",
        Priority::Free,
        spec_id,
    );
    let enterprise_job = insert_test_job_full(
        &server,
        report_id,
        project.uuid,
        org_id,
        "10.0.0.3",
        Priority::Plus,
        spec_id,
    );

    // Claim should skip the blocked Free job and grab the Enterprise job
    let (_ws, claimed) = claim_via_channel(&server, runner.uuid, runner_key, 1).await;
    assert_eq!(
        claimed.as_ref().map(|j| job_of(&server, j)),
        Some(enterprise_job),
        "Enterprise job should be claimable even when Free tier is blocked"
    );
}

// Claiming an organization upgrades pending Unclaimed jobs to Free priority.
#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "integration test with sequential setup steps"
)]
async fn claim_upgrades_pending_job_priority() {
    use bencher_json::{DateTime, JobStatus, OrganizationSlug, OrganizationUuid, ProjectUuid};
    use bencher_schema::schema;
    use common::{get_organization_id, insert_test_job_full};
    use diesel::{ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _};

    let server = TestServer::new().await;
    let admin = server.signup("Admin", "claim-upgrade@example.com").await;

    // --- Insert an unclaimed organization directly (no members) ---
    let unclaimed_org_uuid = OrganizationUuid::new();
    let unclaimed_org_slug: OrganizationSlug = format!("unclaimed-{unclaimed_org_uuid}")
        .parse()
        .expect("Invalid slug");
    let now = DateTime::now();
    {
        let mut conn = server.db_conn();
        diesel::insert_into(schema::organization::table)
            .values((
                schema::organization::uuid.eq(&unclaimed_org_uuid),
                schema::organization::name.eq("Unclaimed Upgrade Org"),
                schema::organization::slug.eq(&unclaimed_org_slug),
                schema::organization::created.eq(&now),
                schema::organization::modified.eq(&now),
            ))
            .execute(&mut conn)
            .expect("Failed to insert unclaimed org");
    }

    // Get the org's internal id
    let unclaimed_org_id: i32 = {
        let mut conn = server.db_conn();
        schema::organization::table
            .filter(schema::organization::uuid.eq(&unclaimed_org_uuid))
            .select(schema::organization::id)
            .first(&mut conn)
            .expect("Failed to get unclaimed org ID")
    };

    // --- Insert a project for the unclaimed org ---
    let project_uuid = ProjectUuid::new();
    let project_slug = format!("proj-{project_uuid}");
    {
        let mut conn = server.db_conn();
        diesel::insert_into(schema::project::table)
            .values((
                schema::project::uuid.eq(&project_uuid),
                schema::project::organization_id.eq(unclaimed_org_id),
                schema::project::name.eq("Upgrade Test Project"),
                schema::project::slug.eq(&project_slug),
                schema::project::visibility.eq(0),
                schema::project::created.eq(&now),
                schema::project::modified.eq(&now),
            ))
            .execute(&mut conn)
            .expect("Failed to insert project");
    }
    let project_id = get_project_id(&server, &project_slug);
    let report_id = create_test_report(&server, project_id);
    let (_, spec_id) = insert_test_spec(&server);

    // --- Insert pending Unclaimed jobs for the unclaimed org ---
    let pending_job_1 = insert_test_job_full(
        &server,
        report_id,
        project_uuid,
        unclaimed_org_id,
        "10.0.0.1",
        Priority::Unclaimed,
        spec_id,
    );
    let pending_job_2 = insert_test_job_full(
        &server,
        report_id,
        project_uuid,
        unclaimed_org_id,
        "10.0.0.2",
        Priority::Unclaimed,
        spec_id,
    );

    // --- Insert a Running Unclaimed job (should NOT be upgraded) ---
    let running_job = insert_test_job_full(
        &server,
        report_id,
        project_uuid,
        unclaimed_org_id,
        "10.0.0.3",
        Priority::Unclaimed,
        spec_id,
    );
    set_job_status(&server, running_job, JobStatus::Running);

    // --- Insert a pending job for a DIFFERENT org (should NOT be upgraded) ---
    let other_org = server.create_org(&admin, "Other Org Upgrade").await;
    let other_project = server
        .create_project(&admin, &other_org, "Other Upgrade Proj")
        .await;
    let other_project_id = get_project_id(&server, other_project.slug.as_ref());
    let other_org_id = get_organization_id(&server, other_project_id);
    let other_report_id = create_test_report(&server, other_project_id);
    let other_job = insert_test_job_full(
        &server,
        other_report_id,
        other_project.uuid,
        other_org_id,
        "10.0.0.4",
        Priority::Unclaimed,
        spec_id,
    );

    // --- Claim the unclaimed organization ---
    let resp = server
        .client
        .post(server.api_url(&format!("/v0/organizations/{unclaimed_org_slug}/claim")))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&admin.token),
        )
        .json(&serde_json::json!({}))
        .send()
        .await
        .expect("Claim request failed");
    assert_eq!(
        resp.status(),
        http::StatusCode::CREATED,
        "Claim should succeed: {}",
        resp.text().await.unwrap_or_default()
    );

    // --- Assert: pending jobs for the claimed org now have Free priority ---
    assert_eq!(
        get_job_priority(&server, pending_job_1),
        Priority::Free,
        "Pending job 1 should be upgraded to Free"
    );
    assert_eq!(
        get_job_priority(&server, pending_job_2),
        Priority::Free,
        "Pending job 2 should be upgraded to Free"
    );

    // --- Assert: Running job still has Unclaimed priority ---
    assert_eq!(
        get_job_priority(&server, running_job),
        Priority::Unclaimed,
        "Running job should NOT be upgraded"
    );

    // --- Assert: other org's job still has Unclaimed priority ---
    assert_eq!(
        get_job_priority(&server, other_job),
        Priority::Unclaimed,
        "Other org's job should NOT be upgraded"
    );
}

// Claiming an organization with no pending jobs succeeds without error.
#[tokio::test]
async fn claim_no_pending_jobs_succeeds() {
    use bencher_json::{DateTime, OrganizationSlug, OrganizationUuid};
    use bencher_schema::schema;
    use diesel::{ExpressionMethods as _, RunQueryDsl as _};

    let server = TestServer::new().await;
    let admin = server.signup("Admin", "claim-nojobs@example.com").await;

    // Insert an unclaimed organization directly (no members, no jobs)
    let unclaimed_org_uuid = OrganizationUuid::new();
    let unclaimed_org_slug: OrganizationSlug = format!("unclaimed-nj-{unclaimed_org_uuid}")
        .parse()
        .expect("Invalid slug");
    let now = DateTime::now();
    {
        let mut conn = server.db_conn();
        diesel::insert_into(schema::organization::table)
            .values((
                schema::organization::uuid.eq(&unclaimed_org_uuid),
                schema::organization::name.eq("Unclaimed No Jobs Org"),
                schema::organization::slug.eq(&unclaimed_org_slug),
                schema::organization::created.eq(&now),
                schema::organization::modified.eq(&now),
            ))
            .execute(&mut conn)
            .expect("Failed to insert unclaimed org");
    }

    // Claim should succeed even with no pending jobs
    let resp = server
        .client
        .post(server.api_url(&format!("/v0/organizations/{unclaimed_org_slug}/claim")))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&admin.token),
        )
        .json(&serde_json::json!({}))
        .send()
        .await
        .expect("Claim request failed");
    assert_eq!(
        resp.status(),
        http::StatusCode::CREATED,
        "Claim with no pending jobs should succeed: {}",
        resp.text().await.unwrap_or_default()
    );
}

// =============================================================================
// Recovery Tests
// =============================================================================

/// Test that `mark_orphaned_sent_executions_unknown` marks orphaned sent executions, and their
/// Claimed jobs, as Unknown. An execution is "orphaned" when it's been sent longer ago than the
/// heartbeat timeout.
#[tokio::test]
async fn mark_orphaned_sent_executions_unknown_marks_as_unknown() {
    let server = TestServer::new().await;
    let admin = server.signup("Admin", "recover-orphan@example.com").await;
    let org = server.create_org(&admin, "Recover Orphan").await;
    let project = server
        .create_project(&admin, &org, "Recover Orphan proj")
        .await;

    let project_id = get_project_id(&server, project.slug.as_ref());
    let report_id = create_test_report(&server, project_id);
    let (_, spec_id) = insert_test_spec(&server);
    let job_uuid = insert_test_job(&server, report_id, spec_id);

    // Set job to Claimed with an old claimed timestamp (5 minutes ago)
    let old_timestamp: i64 = base_timestamp().timestamp() - 300;
    let old_time: DateTime = old_timestamp.try_into().expect("Invalid timestamp");
    {
        let mut conn = server.db_conn();
        diesel::update(schema::job::table.filter(schema::job::uuid.eq(job_uuid)))
            .set((
                schema::job::status.eq(JobStatus::Claimed),
                schema::job::claimed.eq(Some(old_time)),
                schema::job::modified.eq(old_time),
            ))
            .execute(&mut conn)
            .expect("Failed to set job to claimed");
    }
    insert_whole_job_execution(&server, job_uuid);

    // Call mark_orphaned_sent_executions_unknown with a 5-second timeout
    let log = slog::Logger::root(slog::Discard, slog::o!());
    let heartbeat_timeout = std::time::Duration::from_secs(5);
    let mut conn = server.db_conn();
    let marked = mark_orphaned_sent_executions_unknown(
        &log,
        &mut conn,
        heartbeat_timeout,
        &bencher_json::Clock::System,
    );
    assert_eq!(marked, 1, "Expected 1 orphaned job to be marked Unknown");

    // Verify job is now Unknown
    let status: JobStatus = schema::job::table
        .filter(schema::job::uuid.eq(job_uuid))
        .select(schema::job::status)
        .first(&mut conn)
        .expect("Failed to get job status");
    assert_eq!(
        status,
        JobStatus::Unknown,
        "Orphaned claimed job should be Unknown"
    );
}

/// Test that `mark_orphaned_sent_executions_unknown` spares recently sent executions.
/// An execution sent within the heartbeat timeout should survive into
/// Phase 2 (`JobTimeout::spawn`) rather than being marked early.
#[tokio::test]
async fn mark_orphaned_sent_executions_unknown_spares_recently_sent() {
    let server = TestServer::new().await;
    let admin = server.signup("Admin", "recover-recent@example.com").await;
    let org = server.create_org(&admin, "Recover Recent").await;
    let project = server
        .create_project(&admin, &org, "Recover Recent proj")
        .await;

    let project_id = get_project_id(&server, project.slug.as_ref());
    let report_id = create_test_report(&server, project_id);
    let (_, spec_id) = insert_test_spec(&server);
    let job_uuid = insert_test_job(&server, report_id, spec_id);

    // Set job to Claimed with a timestamp 3 seconds ago.
    // With a 5-second heartbeat timeout, 3 seconds is within the
    // timeout and should NOT be orphaned.
    let recent_timestamp: i64 = base_timestamp().timestamp() - 3;
    let recent_time: DateTime = recent_timestamp.try_into().expect("Invalid timestamp");
    {
        let mut conn = server.db_conn();
        diesel::update(schema::job::table.filter(schema::job::uuid.eq(job_uuid)))
            .set((
                schema::job::status.eq(JobStatus::Claimed),
                schema::job::claimed.eq(Some(recent_time)),
                schema::job::modified.eq(recent_time),
            ))
            .execute(&mut conn)
            .expect("Failed to set job to claimed");
    }
    insert_whole_job_execution(&server, job_uuid);

    // Use a custom clock pinned to base_timestamp so the cutoff is deterministic
    let clock = bencher_json::Clock::Custom(Arc::new(base_timestamp));

    let log = slog::Logger::root(slog::Discard, slog::o!());
    let heartbeat_timeout = std::time::Duration::from_secs(5);
    let mut conn = server.db_conn();
    let marked = mark_orphaned_sent_executions_unknown(&log, &mut conn, heartbeat_timeout, &clock);
    assert_eq!(
        marked, 0,
        "Recently claimed job should NOT be marked (within heartbeat timeout)"
    );

    // Verify job is still Claimed
    let status: JobStatus = schema::job::table
        .filter(schema::job::uuid.eq(job_uuid))
        .select(schema::job::status)
        .first(&mut conn)
        .expect("Failed to get job status");
    assert_eq!(
        status,
        JobStatus::Claimed,
        "Recently claimed job should still be Claimed"
    );
}

/// Test that `JobTimeout::spawn` marks a Running job as Unknown after timeout.
/// Simulates what `spawn_job_recovery` does for in-flight jobs on server restart.
///
/// Uses `tokio::time::pause()` / `advance()` to make the test deterministic
/// without wall-clock waits. The `last_heartbeat` is left `None` so
/// the freshness check inside `JobTimeout::spawn` is skipped, and the
/// main `tokio::time::sleep(timeout)` respects virtual time.
#[tokio::test]
async fn spawn_heartbeat_timeout_marks_running_job_unknown() {
    let server = TestServer::new().await;
    let admin = server.signup("Admin", "hb-running@example.com").await;
    let org = server.create_org(&admin, "Hb Running").await;
    let project = server.create_project(&admin, &org, "Hb Running proj").await;

    let project_id = get_project_id(&server, project.slug.as_ref());
    let report_id = create_test_report(&server, project_id);
    let (_, spec_id) = insert_test_spec(&server);
    let job_uuid = insert_test_job(&server, report_id, spec_id);

    // Set job to Running via direct DB update (last_heartbeat stays NULL)
    set_job_status(&server, job_uuid, JobStatus::Running);
    set_job_times(
        &server,
        job_uuid,
        Some(base_timestamp()),
        Some(base_timestamp()),
    );

    let execution_id = insert_whole_job_execution(&server, job_uuid);

    // Create the infrastructure JobTimeout::spawn needs
    let connection = Arc::new(Mutex::new(server.db_conn()));
    let heartbeat_tasks = HeartbeatTasks::new();
    let log = slog::Logger::root(slog::Discard, slog::o!());
    let timeout = std::time::Duration::from_secs(5);
    let grace_period = std::time::Duration::from_mins(1);
    let now = at_offset(6);

    // Pause time before spawning so the sleep timer is registered in virtual time
    tokio::time::pause();

    JobTimeout {
        heartbeat: timeout,
        grace_period,
    }
    .spawn(
        log,
        connection,
        execution_id,
        &heartbeat_tasks,
        bencher_json::Clock::Custom(Arc::new(move || now)),
        server.context().callbacks.clone(),
    );

    // Let the spawned task start and register its sleep(5s) timer
    tokio::task::yield_now().await;
    // Advance past the 5s timeout
    tokio::time::advance(std::time::Duration::from_secs(6)).await;
    // Let the spawned task complete after the timer fires
    tokio::task::yield_now().await;
    tokio::time::resume();

    assert_eq!(
        get_status(&server, job_uuid),
        JobStatus::Unknown,
        "Running job should be Unknown after heartbeat timeout"
    );
}

/// A runner that keeps heartbeating keeps its job Running: each check measures the last
/// heartbeat against the full heartbeat timeout, so the job is marked Unknown only once
/// its last heartbeat is 5s old.
#[tokio::test]
async fn spawn_heartbeat_timeout_keeps_full_limit_between_heartbeats() {
    let server = TestServer::new().await;
    let admin = server.signup("Admin", "hb-fresh@example.com").await;
    let org = server.create_org(&admin, "Hb Fresh").await;
    let project = server.create_project(&admin, &org, "Hb Fresh proj").await;

    let project_id = get_project_id(&server, project.slug.as_ref());
    let report_id = create_test_report(&server, project_id);
    let (_, spec_id) = insert_test_spec(&server);
    let job_uuid = insert_test_job(&server, report_id, spec_id);
    set_job_status(&server, job_uuid, JobStatus::Running);
    set_job_times(
        &server,
        job_uuid,
        Some(base_timestamp()),
        Some(base_timestamp()),
    );
    set_job_last_heartbeat(&server, job_uuid, base_timestamp());
    let execution_id = insert_whole_job_execution(&server, job_uuid);

    let (clock, mock_time) = mock_clock(0);
    let heartbeat_tasks = HeartbeatTasks::new();

    tokio::time::pause();
    JobTimeout {
        heartbeat: std::time::Duration::from_secs(5),
        grace_period: std::time::Duration::from_mins(1),
    }
    .spawn(
        slog::Logger::root(slog::Discard, slog::o!()),
        Arc::new(Mutex::new(server.db_conn())),
        execution_id,
        &heartbeat_tasks,
        clock,
        server.context().callbacks.clone(),
    );
    tokio::task::yield_now().await;

    // Each step moves the fake clock to `t`, then tokio time just past `t`, so a timer
    // due at `t` fires and its task reads `t` before scheduling its next check.
    let mut elapsed = 0;
    for (t, heartbeat, expected) in [
        (3, true, JobStatus::Running),
        // First check: last heartbeat 2s old, next check due at t=8
        (5, false, JobStatus::Running),
        (7, true, JobStatus::Running),
        // Last heartbeat 1s old, so the next check waits the full limit, until t=12
        (8, false, JobStatus::Running),
        (9, false, JobStatus::Running),
        (11, false, JobStatus::Running),
        // Last heartbeat 5s old
        (12, false, JobStatus::Unknown),
    ] {
        mock_time.store(at_offset(t).timestamp(), Ordering::Relaxed);
        if heartbeat {
            set_job_last_heartbeat(&server, job_uuid, at_offset(t));
        }
        let step = u64::try_from(t - elapsed).unwrap_or_default();
        tokio::time::advance(
            std::time::Duration::from_secs(step) + std::time::Duration::from_millis(1),
        )
        .await;
        tokio::task::yield_now().await;
        elapsed = t;
        assert_eq!(get_status(&server, job_uuid), expected, "at t={t}");
    }
    tokio::time::resume();
}

/// A Running job that loses contact is marked Unknown at the heartbeat timeout,
/// then Canceled once its deadline (started + timeout + grace period) passes,
/// even though no heartbeat ever arrives to trigger the check.
#[tokio::test]
async fn spawn_heartbeat_timeout_cancels_unknown_job_at_deadline_from_started() {
    let server = TestServer::new().await;
    let admin = server.signup("Admin", "hb-deadline@example.com").await;
    let org = server.create_org(&admin, "Hb Deadline").await;
    let project = server
        .create_project(&admin, &org, "Hb Deadline proj")
        .await;

    let project_id = get_project_id(&server, project.slug.as_ref());
    let report_id = create_test_report(&server, project_id);
    let (_, spec_id) = insert_test_spec(&server);
    // Deadline: started + 10s timeout + 60s grace period = base + 70s
    let job_uuid = insert_test_job_with_timeout(&server, report_id, spec_id, 10);
    set_job_status(&server, job_uuid, JobStatus::Running);
    set_job_times(
        &server,
        job_uuid,
        Some(base_timestamp()),
        Some(base_timestamp()),
    );
    set_job_last_heartbeat(&server, job_uuid, base_timestamp());
    let execution_id = insert_whole_job_execution(&server, job_uuid);

    let (clock, mock_time) = mock_clock(6);
    let heartbeat_tasks = HeartbeatTasks::new();

    tokio::time::pause();
    JobTimeout {
        heartbeat: std::time::Duration::from_secs(5),
        grace_period: std::time::Duration::from_mins(1),
    }
    .spawn(
        slog::Logger::root(slog::Discard, slog::o!()),
        Arc::new(Mutex::new(server.db_conn())),
        execution_id,
        &heartbeat_tasks,
        clock,
        server.context().callbacks.clone(),
    );
    tokio::task::yield_now().await;
    tokio::time::advance(std::time::Duration::from_secs(6)).await;
    tokio::task::yield_now().await;
    assert_eq!(get_status(&server, job_uuid), JobStatus::Unknown);

    // Marked at base + 6s, so the deadline check is due 65s later.
    mock_time.store(at_offset(71).timestamp(), Ordering::Relaxed);
    tokio::time::advance(std::time::Duration::from_mins(1)).await;
    tokio::task::yield_now().await;
    assert_eq!(get_status(&server, job_uuid), JobStatus::Unknown);

    tokio::time::advance(std::time::Duration::from_secs(6)).await;
    tokio::task::yield_now().await;
    tokio::time::resume();
    assert_eq!(get_status(&server, job_uuid), JobStatus::Canceled);
}

/// An Unknown job that was claimed but never started has its deadline counted from
/// `claimed`, so it cannot stay Unknown forever.
#[tokio::test]
async fn spawn_heartbeat_timeout_cancels_unknown_job_at_deadline_from_claimed() {
    let server = TestServer::new().await;
    let admin = server
        .signup("Admin", "hb-deadline-claimed@example.com")
        .await;
    let org = server.create_org(&admin, "Hb Deadline Claimed").await;
    let project = server
        .create_project(&admin, &org, "Hb Deadline Claimed proj")
        .await;

    let project_id = get_project_id(&server, project.slug.as_ref());
    let report_id = create_test_report(&server, project_id);
    let (_, spec_id) = insert_test_spec(&server);
    // Deadline: claimed + 10s timeout + 60s grace period = base + 70s
    let job_uuid = insert_test_job_with_timeout(&server, report_id, spec_id, 10);
    set_job_status(&server, job_uuid, JobStatus::Unknown);
    set_job_times(&server, job_uuid, Some(base_timestamp()), None);
    let execution_id = insert_whole_job_execution(&server, job_uuid);

    let (clock, mock_time) = mock_clock(6);
    let heartbeat_tasks = HeartbeatTasks::new();

    tokio::time::pause();
    JobTimeout {
        heartbeat: std::time::Duration::from_secs(5),
        grace_period: std::time::Duration::from_mins(1),
    }
    .spawn(
        slog::Logger::root(slog::Discard, slog::o!()),
        Arc::new(Mutex::new(server.db_conn())),
        execution_id,
        &heartbeat_tasks,
        clock,
        server.context().callbacks.clone(),
    );
    tokio::task::yield_now().await;
    tokio::time::advance(std::time::Duration::from_secs(6)).await;
    tokio::task::yield_now().await;
    assert_eq!(get_status(&server, job_uuid), JobStatus::Unknown);

    // Checked at base + 6s, so the deadline check is due 65s later.
    mock_time.store(at_offset(71).timestamp(), Ordering::Relaxed);
    tokio::time::advance(std::time::Duration::from_mins(1)).await;
    tokio::task::yield_now().await;
    assert_eq!(get_status(&server, job_uuid), JobStatus::Unknown);

    tokio::time::advance(std::time::Duration::from_secs(6)).await;
    tokio::task::yield_now().await;
    tokio::time::resume();
    assert_eq!(get_status(&server, job_uuid), JobStatus::Canceled);
}

/// The query startup recovery arms heartbeat timeouts from returns every execution
/// still in flight, including one whose outcome is Unknown, and no other execution.
#[tokio::test]
async fn in_flight_executions_include_unknown() {
    let server = TestServer::new().await;
    let admin = server.signup("Admin", "in-flight@example.com").await;
    let org = server.create_org(&admin, "In Flight").await;
    let project = server.create_project(&admin, &org, "In Flight proj").await;

    let project_id = get_project_id(&server, project.slug.as_ref());
    let first_report_id = create_test_report(&server, project_id);
    let (_, spec_id) = insert_test_spec(&server);

    let mut expected = Vec::new();
    for status in [
        ExecutionStatus::Sent,
        ExecutionStatus::Running,
        ExecutionStatus::Completed,
        ExecutionStatus::Failed,
        ExecutionStatus::Canceled,
        ExecutionStatus::Unknown,
    ] {
        let report_id = create_sibling_report(&server, first_report_id);
        let job_uuid = insert_test_job(&server, report_id, spec_id);
        set_job_status(&server, job_uuid, JobStatus::Running);
        let execution_id = insert_whole_job_execution(&server, job_uuid);
        diesel::update(
            schema::job_execution::table.filter(schema::job_execution::id.eq(execution_id)),
        )
        .set(schema::job_execution::status.eq(status))
        .execute(&mut server.db_conn())
        .expect("Failed to set the execution's status");
        if status.is_in_flight() {
            expected.push(execution_id);
        }
    }

    let mut in_flight: Vec<_> = in_flight_executions(&mut server.db_conn())
        .expect("Failed to query in-flight executions")
        .into_iter()
        .map(|execution| execution.id)
        .collect();
    in_flight.sort_unstable();
    expected.sort_unstable();
    assert_eq!(in_flight, expected);
}

/// Claiming a job with invalid config (missing required fields) fails gracefully.
/// The claim endpoint parses the config after claiming, so the job transitions to
/// Claimed but the response is an error.
#[tokio::test]
async fn claim_job_invalid_config() {
    let server = TestServer::new().await;
    let admin = server.signup("Admin", "invalid-config@example.com").await;
    let org = server.create_org(&admin, "Invalid Config").await;
    let project = server
        .create_project(&admin, &org, "Invalid Config proj")
        .await;

    let project_id = get_project_id(&server, project.slug.as_ref());
    let report_id = create_test_report(&server, project_id);
    let (_, spec_id) = insert_test_spec(&server);

    // Insert a job with invalid config (missing required fields like digest, timeout)
    insert_test_job_with_invalid_config(&server, report_id, spec_id);

    let runner = create_runner(&server, &admin.token, "Invalid Config Runner").await;
    let runner_key: &str = runner.key.as_ref();
    let runner_id = get_runner_id(&server, runner.uuid);
    associate_runner_spec(&server, runner_id, spec_id);

    // Try to claim the job via channel WS — parse_config should fail
    let mut ws = connect_channel_ws(&server, runner.uuid, runner_key).await;
    let ready = RunnerMessage::Ready(JsonReady::new(
        Some(PollTimeout::try_from(1).unwrap()),
        Some(common::runner_metadata()),
    ));
    send_msg(&mut ws, &ready).await;

    // The server should close the connection or not send a valid Job
    let result = tokio::time::timeout(std::time::Duration::from_secs(5), ws.next()).await;
    match result {
        Ok(Some(Ok(Message::Text(text)))) => {
            // If we get a message, it should NOT be a valid Job with a parsed config
            let msg: Result<ServerMessage, _> = serde_json::from_str(&text);
            if let Ok(ServerMessage::Job(_)) = msg {
                panic!("Claiming a job with invalid config should not succeed");
            }
        },
        // Timed out, stream ended, close frame, error, or non-text message
        Err(_)
        | Ok(
            None
            | Some(
                Err(_)
                | Ok(
                    Message::Close(_)
                    | Message::Binary(_)
                    | Message::Ping(_)
                    | Message::Pong(_)
                    | Message::Frame(_),
                ),
            ),
        ) => {},
    }
}

/// Heartbeat timeout for a claimed job without completing execution.
/// Simulates what `spawn_job_recovery` does on server restart: spawns heartbeat
/// timeouts for in-flight jobs that were claimed but never completed.
///
/// Uses `tokio::time::pause()` / `advance()` to make the test deterministic.
/// `last_heartbeat` is cleared to `None` so the freshness check is skipped,
/// and the main `tokio::time::sleep(timeout)` respects virtual time.
#[tokio::test]
async fn heartbeat_timeout_claimed_job_without_ws() {
    let server = TestServer::new().await;
    let admin = server.signup("Admin", "hb-nows@example.com").await;
    let org = server.create_org(&admin, "Hb No WS").await;
    let project = server.create_project(&admin, &org, "Hb No WS proj").await;

    let (_, spec_id) = insert_test_spec(&server);
    let runner = create_runner(&server, &admin.token, "No WS Runner").await;
    let runner_key: &str = runner.key.as_ref();
    let runner_id = get_runner_id(&server, runner.uuid);
    associate_runner_spec(&server, runner_id, spec_id);

    let project_id = get_project_id(&server, project.slug.as_ref());
    let report_id = create_test_report(&server, project_id);
    let job_uuid = insert_test_job(&server, report_id, spec_id);

    // Claim the job via channel WS.
    let (_ws, claimed) = claim_via_channel(&server, runner.uuid, runner_key, 5).await;
    let claimed = claimed.expect("Expected to claim a job");

    // Get the execution for JobTimeout::spawn
    let execution_id = {
        let mut conn = server.db_conn();
        schema::job_execution::table
            .inner_join(schema::job::table)
            .filter(schema::job::uuid.eq(job_uuid))
            .filter(schema::job_execution::uuid.eq(claimed.uuid))
            .select(schema::job_execution::id)
            .first(&mut conn)
            .expect("Failed to get the job's execution")
    };

    // Age last_heartbeat past the timeout so the freshness check passes
    {
        let mut conn = server.db_conn();
        diesel::update(
            schema::job_execution::table.filter(schema::job_execution::id.eq(execution_id)),
        )
        .set(schema::job_execution::last_heartbeat.eq(base_timestamp()))
        .execute(&mut conn)
        .expect("Failed to age last_heartbeat");
    }

    // Simulate server recovery: spawn heartbeat timeout for the claimed job
    let connection = Arc::new(Mutex::new(server.db_conn()));
    let heartbeat_tasks = HeartbeatTasks::new();
    let log = slog::Logger::root(slog::Discard, slog::o!());
    let timeout = std::time::Duration::from_secs(5);
    let grace_period = std::time::Duration::from_mins(1);

    // Pause time before spawning so the sleep timer is registered in virtual time
    tokio::time::pause();

    JobTimeout {
        heartbeat: timeout,
        grace_period,
    }
    .spawn(
        log,
        connection,
        execution_id,
        &heartbeat_tasks,
        bencher_json::Clock::System,
        server.context().callbacks.clone(),
    );

    // Let the spawned task start and register its sleep(5s) timer
    tokio::task::yield_now().await;
    // Advance past the 5s timeout
    tokio::time::advance(std::time::Duration::from_secs(6)).await;
    // Let the spawned task complete after the timer fires
    tokio::task::yield_now().await;
    tokio::time::resume();

    // Verify the job is now Unknown (heartbeat timeout, no further interaction)
    assert_eq!(
        get_status(&server, job_uuid),
        JobStatus::Unknown,
        "Claimed job should be Unknown after heartbeat timeout without WS"
    );
}

// --- reprocess_completed_jobs startup recovery tests ---

/// Test that `reprocess_completed_jobs` transitions a Completed job with stored
/// output to Processed.
#[tokio::test]
async fn reprocess_completed_job_success() {
    let server = TestServer::new().await;
    let admin = server.signup("Admin", "reprocess-ok@example.com").await;
    let org = server.create_org(&admin, "Reprocess Org").await;
    let project = server.create_project(&admin, &org, "Reprocess proj").await;

    let project_id = get_project_id(&server, project.slug.as_ref());
    let report_id = create_test_report(&server, project_id);
    let (_, spec_id) = insert_test_spec(&server);
    let job_uuid = insert_test_job_with_project(&server, report_id, project.uuid, spec_id);

    // Transition job to Completed
    set_job_status(&server, job_uuid, JobStatus::Completed);

    // Store valid (empty) benchmark output in OCI storage
    let output = bencher_json::runner::JsonJobOutput {
        results: Vec::new(),
        error: None,
    };
    server
        .context()
        .oci_storage()
        .job_output()
        .put(project.uuid, job_uuid, &output)
        .await
        .expect("Failed to store job output");

    // Call startup recovery
    let log = slog::Logger::root(slog::Discard, slog::o!());
    reprocess_completed_jobs(&log, server.context()).await;

    // Verify job transitioned to Processed
    let mut conn = server.db_conn();
    let status: JobStatus = schema::job::table
        .filter(schema::job::uuid.eq(job_uuid))
        .select(schema::job::status)
        .first(&mut conn)
        .expect("Failed to get job status");
    assert_eq!(
        status,
        JobStatus::Processed,
        "Completed job with stored output should be reprocessed to Processed"
    );
}

/// Test that `reprocess_completed_jobs` marks a Completed job as Unknown when no
/// output is stored (orphaned job recovery), so the runner's resent result can land.
#[tokio::test]
async fn reprocess_completed_job_no_output() {
    let server = TestServer::new().await;
    let admin = server.signup("Admin", "reprocess-noout@example.com").await;
    let org = server.create_org(&admin, "Reprocess NoOut Org").await;
    let project = server
        .create_project(&admin, &org, "Reprocess noout proj")
        .await;

    let project_id = get_project_id(&server, project.slug.as_ref());
    let report_id = create_test_report(&server, project_id);
    let (_, spec_id) = insert_test_spec(&server);
    let job_uuid = insert_test_job_with_project(&server, report_id, project.uuid, spec_id);

    // Transition job to Completed — but do NOT store any output
    set_job_status(&server, job_uuid, JobStatus::Completed);

    // Call startup recovery
    let log = slog::Logger::root(slog::Discard, slog::o!());
    reprocess_completed_jobs(&log, server.context()).await;

    // Verify job transitioned to Unknown (orphaned completed job)
    assert_eq!(
        get_status(&server, job_uuid),
        JobStatus::Unknown,
        "Completed job without stored output should be marked as Unknown"
    );
}

/// An orphaned Completed job marked Unknown gets a heartbeat timeout of its own,
/// so a job whose deadline has already passed is Canceled rather than left Unknown.
#[tokio::test]
async fn reprocess_completed_job_no_output_arms_deadline() {
    // Deadline: started + 3600s timeout + 60s grace period = base + 3660s
    let server = TestServer::new_at(at_offset(3700)).await;
    let admin = server
        .signup("Admin", "reprocess-deadline@example.com")
        .await;
    let org = server.create_org(&admin, "Reprocess Deadline Org").await;
    let project = server
        .create_project(&admin, &org, "Reprocess deadline proj")
        .await;

    let project_id = get_project_id(&server, project.slug.as_ref());
    let report_id = create_test_report(&server, project_id);
    let (_, spec_id) = insert_test_spec(&server);
    let job_uuid = insert_test_job_with_project(&server, report_id, project.uuid, spec_id);

    // Started before the server's clock by more than its timeout plus grace period, by a runner.
    let runner = create_runner(&server, &admin.token, "Reprocess deadline runner").await;
    set_job_runner_id(&server, job_uuid, get_runner_id(&server, runner.uuid));
    set_job_status(&server, job_uuid, JobStatus::Completed);
    set_job_times(
        &server,
        job_uuid,
        Some(base_timestamp()),
        Some(base_timestamp()),
    );

    let log = slog::Logger::root(slog::Discard, slog::o!());
    reprocess_completed_jobs(&log, server.context()).await;
    assert_eq!(get_status(&server, job_uuid), JobStatus::Unknown);

    // Let the armed timeout register its sleep, then advance past the 5s heartbeat timeout
    tokio::time::pause();
    tokio::task::yield_now().await;
    tokio::time::advance(std::time::Duration::from_secs(6)).await;
    tokio::task::yield_now().await;
    tokio::time::resume();

    assert_eq!(get_status(&server, job_uuid), JobStatus::Canceled);
}

/// Complete a job whose config declares `bmf_version` with BMF v1 stdout, then
/// reprocess it, returning the job's status and how many metrics it wrote.
async fn reprocess_v1_output_at(bmf_version: Option<u8>, label: &str) -> (JobStatus, i64) {
    let (status, metrics, _, _) = reprocess_v1_output_with(None, bmf_version, label).await;
    (status, metrics)
}

/// Complete a job whose report records `report_version`, as a report created before reports
/// recorded their version does not, and whose config declares `bmf_version`, with BMF v1 stdout,
/// then reprocess it, returning the job's status, how many metrics it wrote, the parse its
/// report recorded, and the error its stored output records.
async fn reprocess_v1_output_with(
    report_version: Option<BmfVersion>,
    bmf_version: Option<u8>,
    label: &str,
) -> (JobStatus, i64, ReportParse, Option<String>) {
    let v1_results = serde_json::json!({
        "bench_a": [{
            "parameters": { "size_mb": 16 },
            "measures": { "latency": { "value": 42.0 } },
        }]
    });
    let log = slog::Logger::root(slog::Discard, slog::o!());
    reprocess_output_with(report_version, bmf_version, &v1_results, &log, label).await
}

/// [`reprocess_v1_output_with`] for any stdout, logging to `log`.
async fn reprocess_output_with(
    report_version: Option<BmfVersion>,
    bmf_version: Option<u8>,
    results: &serde_json::Value,
    log: &slog::Logger,
    label: &str,
) -> (JobStatus, i64, ReportParse, Option<String>) {
    reprocess_stdout_with(
        Adapter::Magic,
        report_version,
        bmf_version,
        &results.to_string(),
        log,
        label,
    )
    .await
}

/// [`reprocess_output_with`] for any stdout as text, read by `adapter`.
#[expect(clippy::expect_used, reason = "test helper")]
async fn reprocess_stdout_with(
    adapter: Adapter,
    report_version: Option<BmfVersion>,
    bmf_version: Option<u8>,
    stdout: &str,
    log: &slog::Logger,
    label: &str,
) -> (JobStatus, i64, ReportParse, Option<String>) {
    let server = TestServer::new().await;
    let admin = server
        .signup("Admin", &format!("reprocess-bmf-{label}@example.com"))
        .await;
    let org = server
        .create_org(&admin, &format!("Reprocess Bmf Org {label}"))
        .await;
    let project = server
        .create_project(&admin, &org, &format!("Reprocess bmf {label}"))
        .await;

    let project_id = get_project_id(&server, project.slug.as_ref());
    let report_id = create_test_report(&server, project_id);
    let (_, spec_id) = insert_test_spec(&server);
    let job_uuid =
        insert_test_job_with_bmf_version(&server, report_id, project.uuid, spec_id, bmf_version);
    set_job_status(&server, job_uuid, JobStatus::Completed);
    diesel::update(schema::report::table.filter(schema::report::id.eq(report_id)))
        .set((
            schema::report::bmf_version.eq(report_version),
            schema::report::adapter.eq(adapter),
        ))
        .execute(&mut server.db_conn())
        .expect("Failed to set the report's version and adapter");

    let output = bencher_json::runner::JsonJobOutput {
        results: vec![bencher_json::runner::JsonIterationOutput {
            exit_code: 0,
            stdout: Some(stdout.to_owned()),
            stderr: None,
            output: None,
            failed_artifacts: None,
        }],
        error: None,
    };
    server
        .context()
        .oci_storage()
        .job_output()
        .put(project.uuid, job_uuid, &output)
        .await
        .expect("Failed to store job output");

    reprocess_completed_jobs(log, server.context()).await;

    let mut conn = server.db_conn();
    let status: JobStatus = schema::job::table
        .filter(schema::job::uuid.eq(job_uuid))
        .select(schema::job::status)
        .first(&mut conn)
        .expect("Failed to get job status");
    let metrics: i64 = schema::metric::table
        .count()
        .get_result(&mut conn)
        .expect("Failed to count metrics");
    let error = server
        .context()
        .oci_storage()
        .job_output()
        .get(project.uuid, job_uuid)
        .await
        .expect("Failed to read job output")
        .and_then(|output| output.error);
    (status, metrics, report_parse(&server, job_uuid), error)
}

/// A job's results are processed after its run returns, and what they skip is stored on its report.
#[tokio::test]
async fn reprocess_completed_job_stores_its_warnings_on_its_report() {
    let server = TestServer::new().await;
    let admin = server
        .signup("Admin", "reprocess-warnings@example.com")
        .await;
    let org = server.create_org(&admin, "Reprocess Warnings Org").await;
    let project = server
        .create_project(&admin, &org, "Reprocess warnings")
        .await;

    let project_id = get_project_id(&server, project.slug.as_ref());
    let report_id = create_test_report(&server, project_id);
    let (_, spec_id) = insert_test_spec(&server);
    let job_uuid =
        insert_test_job_with_bmf_version(&server, report_id, project.uuid, spec_id, Some(1));
    set_job_status(&server, job_uuid, JobStatus::Completed);

    // 34 metric names on one measure, two past the per measure cap of 32.
    let names = (1..=34)
        .map(|n| (format!("p{n}"), serde_json::json!(n)))
        .collect::<serde_json::Map<_, _>>();
    let results = serde_json::json!({ "bench": [{ "measures": { "latency": names } }] });
    let output = bencher_json::runner::JsonJobOutput {
        results: vec![bencher_json::runner::JsonIterationOutput {
            exit_code: 0,
            stdout: Some(results.to_string()),
            stderr: None,
            output: None,
            failed_artifacts: None,
        }],
        error: None,
    };
    server
        .context()
        .oci_storage()
        .job_output()
        .put(project.uuid, job_uuid, &output)
        .await
        .expect("Failed to store job output");

    let log = slog::Logger::root(slog::Discard, slog::o!());
    reprocess_completed_jobs(&log, server.context()).await;
    assert_eq!(get_status(&server, job_uuid), JobStatus::Processed);

    let report_uuid: ReportUuid = schema::report::table
        .filter(schema::report::id.eq(report_id))
        .select(schema::report::uuid)
        .first(&mut server.db_conn())
        .expect("Failed to load the report uuid");
    let resp = server
        .client
        .get(server.api_url(&format!(
            "/v0/projects/{}/reports/{report_uuid}",
            project.slug
        )))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&admin.token),
        )
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), http::StatusCode::OK);
    let report: JsonReport = resp.json().await.expect("Failed to parse the report");
    assert_eq!(
        report.warnings,
        Some(vec![JsonReportWarning {
            resource: ReportWarningResource::Metric,
            action: ReportWarningAction::Skip,
            count: 2,
        }])
    );
}

/// A job keeps only the measures its run listed, and ignores its run's average at version 1 with
/// a warning on its report.
///
/// Kills: a job config that loses the kept measures or the average, and a job processed without
/// them.
#[tokio::test]
async fn reprocess_completed_job_keeps_the_listed_measures_and_ignores_the_average() {
    let server = TestServer::new().await;
    let admin = server.signup("Admin", "reprocess-keep@example.com").await;
    let org = server.create_org(&admin, "Reprocess Keep Org").await;
    let project = server.create_project(&admin, &org, "Reprocess keep").await;

    let project_id = get_project_id(&server, project.slug.as_ref());
    let report_id = create_test_report(&server, project_id);
    let (_, spec_id) = insert_test_spec(&server);
    let job_uuid =
        insert_test_job_with_bmf_version(&server, report_id, project.uuid, spec_id, Some(1));
    let mut config: serde_json::Value = serde_json::from_str(
        &schema::job::table
            .filter(schema::job::uuid.eq(job_uuid))
            .select(schema::job::config)
            .first::<String>(&mut server.db_conn())
            .expect("Failed to load the job config"),
    )
    .expect("Failed to parse the job config");
    let object = config.as_object_mut().expect("The job config is an object");
    object.insert("average".to_owned(), serde_json::json!("median"));
    object.insert("measures".to_owned(), serde_json::json!(["Latency"]));
    diesel::update(schema::job::table.filter(schema::job::uuid.eq(job_uuid)))
        .set(schema::job::config.eq(config.to_string()))
        .execute(&mut server.db_conn())
        .expect("Failed to set the job config");
    set_job_status(&server, job_uuid, JobStatus::Completed);

    let results = serde_json::json!({
        "bench": [{ "measures": {
            "latency": { "value": 1.0 },
            "throughput": { "value": 2.0 },
        } }],
    });
    let output = bencher_json::runner::JsonJobOutput {
        results: vec![bencher_json::runner::JsonIterationOutput {
            exit_code: 0,
            stdout: Some(results.to_string()),
            stderr: None,
            output: None,
            failed_artifacts: None,
        }],
        error: None,
    };
    server
        .context()
        .oci_storage()
        .job_output()
        .put(project.uuid, job_uuid, &output)
        .await
        .expect("Failed to store job output");

    let log = slog::Logger::root(slog::Discard, slog::o!());
    reprocess_completed_jobs(&log, server.context()).await;
    assert_eq!(get_status(&server, job_uuid), JobStatus::Processed);

    let measures: Vec<String> = schema::metric::table
        .inner_join(schema::report_benchmark::table)
        .inner_join(schema::measure::table)
        .filter(schema::report_benchmark::report_id.eq(report_id))
        .select(schema::measure::slug)
        .load::<bencher_json::Slug>(&mut server.db_conn())
        .expect("Failed to load the measures")
        .into_iter()
        .map(|slug| slug.to_string())
        .collect();
    assert_eq!(measures, vec!["latency".to_owned()]);
    let warnings: Vec<(ReportWarningResource, ReportWarningAction, i32)> =
        schema::report_warning::table
            .filter(schema::report_warning::report_id.eq(report_id))
            .select((
                schema::report_warning::resource,
                schema::report_warning::action,
                schema::report_warning::count,
            ))
            .load(&mut server.db_conn())
            .expect("Failed to load the warnings");
    assert_eq!(
        warnings,
        vec![(
            ReportWarningResource::Average,
            ReportWarningAction::Ignore,
            1
        )]
    );
}

/// A job at version 1 puts its run's benchmark prefix in front of every benchmark name.
///
/// Kills: a job config that loses the prefix, and a job processed without it.
#[tokio::test]
async fn reprocess_completed_job_prefixes_its_benchmark_names() {
    let server = TestServer::new().await;
    let admin = server.signup("Admin", "reprocess-prefix@example.com").await;
    let org = server.create_org(&admin, "Reprocess Prefix Org").await;
    let project = server
        .create_project(&admin, &org, "Reprocess prefix")
        .await;

    let project_id = get_project_id(&server, project.slug.as_ref());
    let report_id = create_test_report(&server, project_id);
    let (_, spec_id) = insert_test_spec(&server);
    let job_uuid =
        insert_test_job_with_bmf_version(&server, report_id, project.uuid, spec_id, Some(1));
    let mut config: serde_json::Value = serde_json::from_str(
        &schema::job::table
            .filter(schema::job::uuid.eq(job_uuid))
            .select(schema::job::config)
            .first::<String>(&mut server.db_conn())
            .expect("Failed to load the job config"),
    )
    .expect("Failed to parse the job config");
    config
        .as_object_mut()
        .expect("The job config is an object")
        .insert("benchmark_prefix".to_owned(), serde_json::json!("api "));
    diesel::update(schema::job::table.filter(schema::job::uuid.eq(job_uuid)))
        .set(schema::job::config.eq(config.to_string()))
        .execute(&mut server.db_conn())
        .expect("Failed to set the job config");
    set_job_status(&server, job_uuid, JobStatus::Completed);

    let results = serde_json::json!({ "bench": [{ "measures": { "latency": { "value": 1.0 } } }] });
    let output = bencher_json::runner::JsonJobOutput {
        results: vec![bencher_json::runner::JsonIterationOutput {
            exit_code: 0,
            stdout: Some(results.to_string()),
            stderr: None,
            output: None,
            failed_artifacts: None,
        }],
        error: None,
    };
    server
        .context()
        .oci_storage()
        .job_output()
        .put(project.uuid, job_uuid, &output)
        .await
        .expect("Failed to store job output");

    let log = slog::Logger::root(slog::Discard, slog::o!());
    reprocess_completed_jobs(&log, server.context()).await;
    assert_eq!(get_status(&server, job_uuid), JobStatus::Processed);

    let benchmarks: Vec<String> = schema::benchmark::table
        .filter(schema::benchmark::project_id.eq(project_id))
        .select(schema::benchmark::name)
        .load::<bencher_json::BenchmarkName>(&mut server.db_conn())
        .expect("Failed to load the benchmarks")
        .into_iter()
        .map(|name| name.to_string())
        .collect();
    assert_eq!(benchmarks, vec!["api bench".to_owned()]);
}

/// A job declared at version 1 parses its v1 output under the contract.
#[tokio::test]
async fn reprocess_completed_job_declared_v1_ingests_v1_output() {
    let (status, metrics) = reprocess_v1_output_at(Some(1), "v1").await;
    assert_eq!(
        status,
        JobStatus::Processed,
        "v1 output at version 1 ingests"
    );
    assert!(metrics > 0, "v1 output at version 1 writes its metrics");
}

/// A job config without the key is version 0, so its v1 output is refused and
/// writes no metrics.
#[tokio::test]
async fn reprocess_completed_job_undeclared_refuses_v1_output() {
    let (status, metrics) = reprocess_v1_output_at(None, "v0").await;
    assert_eq!(
        status,
        JobStatus::Failed,
        "v1 output at version 0 is refused"
    );
    assert_eq!(metrics, 0, "a refused job writes no metrics");
}

/// A job's results parse at the version its report records, whatever its config declares, and
/// its report records the leaf they resolved to and how they parsed.
///
/// Kills: a job parsed at its config's version ahead of its report's, and a job that records
/// nothing of its parse.
#[tokio::test]
async fn reprocess_completed_job_parses_at_its_reports_version() {
    let parsed = (Some(Adapter::JsonV1), Some(ParseOutcome::Parsed));
    let failed = (None, Some(ParseOutcome::Failed));
    for (report_version, bmf_version, label, expected) in [
        (
            Some(BmfVersion::V1),
            None,
            "report1",
            (JobStatus::Processed, parsed),
        ),
        (
            Some(BmfVersion::V0),
            Some(1),
            "report0",
            (JobStatus::Failed, failed),
        ),
        // A report created before reports recorded their version falls back to its job config's.
        (None, Some(1), "config1", (JobStatus::Processed, parsed)),
        (None, None, "default", (JobStatus::Failed, failed)),
    ] {
        let (status, _, parse, _) =
            reprocess_v1_output_with(report_version, bmf_version, label).await;
        assert_eq!((status, parse), expected, "{label}");
    }
}

/// A job whose results parse at the other version is refused by a message that says its version
/// came from the remote job and names the fixes, in both directions: a user who can edit the
/// project moves it up to version 1, and only a server admin moves it back.
///
/// Kills: a job refusal that names a declaration or the project's version as where its version
/// came from, that names the fixes for the wrong direction, or that names a server admin for the
/// move up.
#[tokio::test]
async fn reprocess_completed_job_refusal_names_the_remote_job() {
    let v0 = serde_json::json!({ "bench_a": { "latency": { "value": 42.0 } } });
    let v1 = serde_json::json!({ "bench_a": [{ "measures": { "latency": { "value": 42.0 } } }] });
    let editor = "a user who can edit the project";
    let admin = "a server admin";
    for (expected, results, parsed, mover, other, label) in [
        (1, v0, 0, admin, editor, "job1"),
        (0, v1, 1, editor, admin, "job0"),
    ] {
        let capture = LogCapture::default();
        let (status, _, _, _) =
            reprocess_output_with(None, Some(expected), &results, &capture.logger(), label).await;
        assert_eq!(status, JobStatus::Failed, "{label}");
        let refusal = refusal_logged(&capture);
        for phrase in [
            format!("parsed as BMF version {parsed}"),
            format!("the remote job was accepted at BMF version {expected}"),
            format!("Send BMF version {expected} results"),
            format!("declare `bmf_version` {parsed} through the API"),
            format!("have {mover} move the project"),
            format!("`bencher project update --bmf-version {parsed}`"),
        ] {
            assert!(
                refusal.contains(&phrase),
                "expected `{phrase}` in the refusal: {refusal}"
            );
        }
        assert!(!refusal.contains(other), "{label}: {refusal}");
    }
}

/// A job at version 0 whose adapter reads results at version 1 only is refused by a message that
/// names the adapter, the job's version, and the editors' move up.
///
/// Kills: the generic adapter refusal for a version 1 only adapter in a job, and a job refusal
/// that names the project's version as where its version came from.
#[tokio::test]
async fn reprocess_completed_job_version_1_only_adapter_refuses_version_0() {
    let stdout = include_str!("../../../../lib/bencher_adapter/tool_output/rust/bench/json.txt");
    let capture = LogCapture::default();
    let (status, metrics, _, _) = reprocess_stdout_with(
        Adapter::RustBenchJson,
        None,
        None,
        stdout,
        &capture.logger(),
        "v1only",
    )
    .await;
    assert_eq!((status, metrics), (JobStatus::Failed, 0));
    let refusal = refusal_logged(&capture);
    for phrase in [
        "`rust_bench_json` reads results at BMF version 1 only",
        "the remote job was accepted at BMF version 0",
        "declare `bmf_version` 1 through the API",
        "have a user who can edit the project move the project to BMF version 1",
    ] {
        assert!(
            refusal.contains(phrase),
            "expected `{phrase}` in the refusal: {refusal}"
        );
    }
    assert!(!refusal.contains("right adapter"), "{refusal}");
}

/// A reprocessed job whose results are refused records the 400's text as its error, and a job whose
/// results land records none.
///
/// Kills: a startup reprocess that marks a job `Failed` for its results without recording why,
/// which a remote run reports as an unknown error.
#[tokio::test]
async fn reprocess_completed_job_records_its_refusal_as_its_error() {
    let v1 = serde_json::json!({ "bench_a": [{ "measures": { "latency": { "value": 42.0 } } }] });
    let capture = LogCapture::default();
    let (status, _, _, error) =
        reprocess_output_with(None, None, &v1, &capture.logger(), "refused").await;
    assert_eq!(status, JobStatus::Failed);
    let error = error.expect("expected the refusal recorded as the job's error");
    assert!(
        error.starts_with(
            "Results parsed as BMF version 1, but the remote job was accepted at BMF version 0."
        ),
        "{error}"
    );
    let refusal = refusal_logged(&capture);
    assert!(refusal.contains(&error), "{refusal}");

    let (status, _, _, error) = reprocess_v1_output_with(None, Some(1), "landed").await;
    assert_eq!((status, error), (JobStatus::Processed, None));
}

/// The logged refusal of a reprocessed job.
#[expect(clippy::expect_used, reason = "test helper")]
fn refusal_logged(capture: &LogCapture) -> String {
    capture
        .lines()
        .into_iter()
        .find(|line| line.contains("Failed to reprocess job results"))
        .expect("expected the refusal to be logged")
}

// =============================================================================
// Poll Timeout Timing Test
// =============================================================================

/// Verify the server respects `poll_timeout`: with no pending jobs and a short
/// timeout (2s), `NoJob` should arrive after the deadline — not instantly.
///
/// Uses `tokio::time::pause()` / `advance()` for deterministic timing instead
/// of wall-clock assertions that would be flaky under CI load.
#[tokio::test]
async fn poll_timeout_delays_nojob() {
    let server = TestServer::new().await;
    let admin = server.signup("Admin", "poll-timeout@example.com").await;

    let (_, spec_id) = insert_test_spec(&server);
    let runner = create_runner(&server, &admin.token, "Poll Timeout Runner").await;
    let runner_key: &str = runner.key.as_ref();
    let runner_id = get_runner_id(&server, runner.uuid);
    associate_runner_spec(&server, runner_id, spec_id);

    let mut ws = connect_channel_ws(&server, runner.uuid, runner_key).await;
    let ready = RunnerMessage::Ready(JsonReady::new(
        Some(PollTimeout::try_from(2).expect("Invalid poll timeout")),
        Some(common::runner_metadata()),
    ));
    send_msg(&mut ws, &ready).await;

    // Pause tokio time so all timers use virtual time.
    tokio::time::pause();

    // The server should NOT respond before the poll_timeout expires.
    let before_deadline =
        tokio::time::timeout(std::time::Duration::from_secs(1), recv_msg(&mut ws)).await;
    assert!(
        before_deadline.is_err(),
        "NoJob arrived before poll_timeout expired"
    );

    // Advance past the 2s poll_timeout so the server's deadline fires.
    tokio::time::advance(std::time::Duration::from_secs(2)).await;
    tokio::time::resume();

    let resp = recv_msg(&mut ws).await;
    assert!(
        matches!(resp, ServerMessage::NoJob),
        "Expected NoJob, got: {resp:?}"
    );
}

// =============================================================================
// Phase 7 Tests — Review Findings
// =============================================================================

/// Test that `reprocess_completed_jobs` transitions a Completed job to Failed
/// when the stored output is malformed (unparseable JSON).
#[tokio::test]
async fn reprocess_completed_jobs_malformed_output() {
    let server = TestServer::new().await;
    let admin = server
        .signup("Admin", "reprocess-malformed@example.com")
        .await;
    let org = server.create_org(&admin, "Reprocess Malformed Org").await;
    let project = server
        .create_project(&admin, &org, "Reprocess malformed proj")
        .await;

    let project_id = get_project_id(&server, project.slug.as_ref());
    let report_id = create_test_report(&server, project_id);
    let (_, spec_id) = insert_test_spec(&server);
    let job_uuid = insert_test_job_with_project(&server, report_id, project.uuid, spec_id);

    // Transition job to Completed
    set_job_status(&server, job_uuid, JobStatus::Completed);

    // Store malformed output (valid JSON but with unparseable benchmark results)
    let output = bencher_json::runner::JsonJobOutput {
        results: vec![bencher_json::runner::JsonIterationOutput {
            exit_code: 0,
            stdout: Some("this is not valid benchmark output at all!!!".to_owned()),
            stderr: None,
            output: None,
            failed_artifacts: None,
        }],
        error: None,
    };
    server
        .context()
        .oci_storage()
        .job_output()
        .put(project.uuid, job_uuid, &output)
        .await
        .expect("Failed to store job output");

    // Call startup recovery
    let log = slog::Logger::root(slog::Discard, slog::o!());
    reprocess_completed_jobs(&log, server.context()).await;

    // Verify job transitioned to Failed (adapter couldn't parse the output)
    let mut conn = server.db_conn();
    let status: JobStatus = schema::job::table
        .filter(schema::job::uuid.eq(job_uuid))
        .select(schema::job::status)
        .first(&mut conn)
        .expect("Failed to get job status");
    assert_eq!(
        status,
        JobStatus::Failed,
        "Completed job with malformed output should be marked as Failed"
    );
}

#[expect(clippy::expect_used, reason = "test helper")]
fn get_status(server: &TestServer, job_uuid: bencher_json::JobUuid) -> JobStatus {
    schema::job::table
        .filter(schema::job::uuid.eq(job_uuid))
        .select(schema::job::status)
        .first(&mut server.db_conn())
        .expect("Failed to get job status")
}

/// The leaf adapter and the parse outcome a job's report recorded.
type ReportParse = (Option<Adapter>, Option<ParseOutcome>);

#[expect(clippy::expect_used, reason = "test helper")]
fn report_parse(server: &TestServer, job_uuid: bencher_json::JobUuid) -> ReportParse {
    schema::job::table
        .inner_join(schema::report::table)
        .filter(schema::job::uuid.eq(job_uuid))
        .select((
            schema::report::resolved_adapter,
            schema::report::parse_outcome,
        ))
        .first(&mut server.db_conn())
        .expect("Failed to read the job's report")
}

#[expect(clippy::expect_used, reason = "test helper")]
fn set_job_times(
    server: &TestServer,
    job_uuid: bencher_json::JobUuid,
    claimed: Option<DateTime>,
    started: Option<DateTime>,
) {
    diesel::update(schema::job::table.filter(schema::job::uuid.eq(job_uuid)))
        .set((
            schema::job::claimed.eq(claimed),
            schema::job::started.eq(started),
        ))
        .execute(&mut server.db_conn())
        .expect("Failed to set job times");
}

#[expect(clippy::expect_used, reason = "test helper")]
fn set_job_last_heartbeat(server: &TestServer, job_uuid: bencher_json::JobUuid, at: DateTime) {
    diesel::update(schema::job::table.filter(schema::job::uuid.eq(job_uuid)))
        .set(schema::job::last_heartbeat.eq(Some(at)))
        .execute(&mut server.db_conn())
        .expect("Failed to set last heartbeat");
    // The job's whole-job execution, once it has one, hears the heartbeat too.
    diesel::update(schema::job_execution::table.filter(schema::job_execution::uuid.eq(job_uuid)))
        .set(schema::job_execution::last_heartbeat.eq(at))
        .execute(&mut server.db_conn())
        .expect("Failed to set last heartbeat");
}

/// `base_timestamp()` plus `secs`.
#[expect(clippy::expect_used, reason = "test helper")]
fn at_offset(secs: i64) -> DateTime {
    DateTime::try_from(base_timestamp().timestamp() + secs).expect("Invalid timestamp")
}

/// A clock starting at `base_timestamp()` plus `secs`, and the handle that moves it.
fn mock_clock(secs: i64) -> (bencher_json::Clock, Arc<AtomicI64>) {
    let mock_time = Arc::new(AtomicI64::new(at_offset(secs).timestamp()));
    let time_ref = mock_time.clone();
    let clock = bencher_json::Clock::Custom(Arc::new(move || {
        DateTime::try_from(time_ref.load(Ordering::Relaxed)).unwrap_or_else(|_| base_timestamp())
    }));
    (clock, mock_time)
}
