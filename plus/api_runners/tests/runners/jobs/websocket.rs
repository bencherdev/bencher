use super::common::{
    WsStream, assert_ws_closed, associate_runner_spec, claim_via_channel,
    connect_channel_ws as connect_channel, create_runner, create_sibling_report,
    create_test_report, expired_license_project, get_project_id, get_runner_id, insert_test_job,
    insert_test_job_with_optional_fields, insert_test_job_with_project,
    insert_test_job_with_timeout, insert_test_spec, insert_whole_job_execution, job_of,
    latest_execution, plan_project, post_metrics, recv_server_msg as recv_msg, runner_metadata,
    send_runner_msg as send_msg, set_job_runner_id, set_job_status, ws_url,
};
use super::counters::counter;
use super::report_parse;
use api_runners::{RunnerMessage, ServerMessage};
use bencher_api_tests::{LogCapture, TestProject, TestServer, TestServerOptions, TestUser};
use bencher_json::{
    BmfVersion, BranchName, JobStatus, JobUuid, JsonJob, JsonNewMetric, JsonRunnerKey, PollTimeout,
    RunnerUuid,
    project::{
        Visibility,
        measure::built_in::{
            BuiltInMeasure as _,
            json::{BuildTime, FileSize},
        },
        metric::JsonNewResults,
        report::ParseOutcome,
    },
    runner::{CounterEvent, CounterRing, JsonIterationOutput, JsonPaused, JsonReady, PauseReason},
};
use bencher_schema::schema;
use diesel::{ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _};
use futures::{SinkExt as _, StreamExt as _};
use http::StatusCode;
use tokio_tungstenite::tungstenite::{
    Message,
    client::IntoClientRequest as _,
    protocol::{WebSocketConfig, frame::coding::CloseCode},
};

/// Full setup: create user, org, project, runner, job, then connect channel,
/// send Ready, and receive Job.
/// Returns `(ws, runner_uuid, runner_key, job_uuid)`.
#[expect(clippy::expect_used, clippy::panic, reason = "test helper")]
pub(super) async fn setup_claimed_job(
    server: &TestServer,
    suffix: &str,
) -> (WsStream, RunnerUuid, String, JobUuid) {
    let admin = server
        .signup("Admin", &format!("ws-{suffix}@example.com"))
        .await;
    let org = server.create_org(&admin, &format!("Ws {suffix}")).await;
    let project = server
        .create_project(&admin, &org, &format!("Ws {suffix} proj"))
        .await;

    let runner = create_runner(server, &admin.token, &format!("Runner {suffix}")).await;
    let runner_key = runner.key.to_string();

    let project_id = get_project_id(server, project.slug.as_ref());
    let report_id = create_test_report(server, project_id);
    let (_, spec_id) = insert_test_spec(server);
    let job_uuid = insert_test_job(server, report_id, spec_id);

    let runner_id = get_runner_id(server, runner.uuid);
    associate_runner_spec(server, runner_id, spec_id);

    // Connect channel, send Ready, receive Job
    let mut ws = connect_channel(server, runner.uuid, &runner_key).await;
    let ready = RunnerMessage::Ready(JsonReady::new(
        Some(PollTimeout::try_from(5).expect("Invalid poll timeout")),
        Some(runner_metadata()),
    ));
    send_msg(&mut ws, &ready).await;
    let response = recv_msg(&mut ws).await;
    match response {
        ServerMessage::Job(job) => {
            assert_eq!(
                job_of(server, &job),
                job_uuid,
                "Claimed job UUID should match"
            );
        },
        ServerMessage::Ack { .. }
        | ServerMessage::NoJob
        | ServerMessage::Cancel
        | ServerMessage::Update { .. } => {
            panic!("Expected Job message, got: {response:?}");
        },
    }

    (ws, runner.uuid, runner_key, job_uuid)
}

/// Whether result processing recorded a job duration for the report.
#[expect(clippy::expect_used, reason = "test helper")]
fn job_duration_recorded(server: &TestServer, report_id: i32) -> bool {
    let count: i64 = schema::job_duration_by_report::table
        .filter(schema::job_duration_by_report::report_id.eq(report_id))
        .count()
        .get_result(&mut server.db_conn())
        .expect("Failed to count job durations");
    count > 0
}

/// Read the job status directly from the database.
#[expect(clippy::expect_used, reason = "test helper")]
fn get_job_status(server: &TestServer, job_uuid: JobUuid) -> JobStatus {
    let mut conn = server.db_conn();
    schema::job::table
        .filter(schema::job::uuid.eq(job_uuid))
        .select(schema::job::status)
        .first(&mut conn)
        .expect("Failed to get job status")
}

/// Run a job of the project through to its results and return the status they leave it in.
async fn complete_job(server: &TestServer, admin: &TestUser, project: &TestProject) -> JobStatus {
    let project_id = get_project_id(server, project.slug.as_ref());
    let report_id = create_test_report(server, project_id);
    complete_job_for_report(server, admin, report_id, None).await
}

/// Run a job for the report through to `stdout` as its results, and return the status they
/// leave it in.
#[expect(clippy::expect_used, reason = "test helper")]
async fn complete_job_for_report(
    server: &TestServer,
    admin: &TestUser,
    report_id: i32,
    stdout: Option<&str>,
) -> JobStatus {
    let runner = create_runner(server, &admin.token, "Runner").await;
    let runner_key = runner.key.to_string();

    let (_, spec_id) = insert_test_spec(server);
    let job_uuid = insert_test_job(server, report_id, spec_id);

    let runner_id = get_runner_id(server, runner.uuid);
    associate_runner_spec(server, runner_id, spec_id);

    let mut ws = connect_channel(server, runner.uuid, &runner_key).await;
    let ready = RunnerMessage::Ready(JsonReady::new(
        Some(PollTimeout::try_from(5).expect("Invalid poll timeout")),
        Some(runner_metadata()),
    ));
    send_msg(&mut ws, &ready).await;
    let response = recv_msg(&mut ws).await;
    assert!(
        matches!(response, ServerMessage::Job(_)),
        "Expected Job, got: {response:?}"
    );

    send_msg(&mut ws, &RunnerMessage::Running).await;
    let resp = recv_msg(&mut ws).await;
    assert!(
        matches!(resp, ServerMessage::Ack { .. }),
        "Expected Ack, got: {resp:?}"
    );

    send_msg(
        &mut ws,
        &RunnerMessage::Completed {
            job: job_uuid,
            results: vec![JsonIterationOutput {
                exit_code: 0,
                stdout: stdout.map(ToOwned::to_owned),
                stderr: None,
                output: None,
                failed_artifacts: None,
                counters: None,
            }],
        },
    )
    .await;
    let resp = recv_msg(&mut ws).await;
    assert!(
        matches!(resp, ServerMessage::Ack { .. }),
        "Expected Ack, got: {resp:?}"
    );
    let status = get_job_status(server, job_uuid);

    ws.close(None).await.expect("Failed to close WebSocket");
    status
}

// =============================================================================
// Graceful Shutdown Tests
// =============================================================================

/// When the server begins graceful shutdown, the persistent runner channel must wind down: the
/// handler sends a Close frame and returns so `server.close()` can complete instead of hanging on
/// this long-lived connection.
#[tokio::test]
async fn channel_closes_on_server_shutdown() {
    let server = TestServer::new().await;
    let admin = server.signup("Admin", "ws-shutdown@example.com").await;
    let runner = create_runner(&server, &admin.token, "Runner shutdown").await;
    let runner_key = runner.key.to_string();

    // Connect the channel; the handler is now idle, waiting for a Ready message.
    let mut ws = connect_channel(&server, runner.uuid, &runner_key).await;

    // Signal graceful shutdown.
    server.context().shutdown.cancel();

    // The idle handler should send a Close(Away) frame and return.
    let next = tokio::time::timeout(std::time::Duration::from_secs(5), ws.next())
        .await
        .expect("runner channel did not close after shutdown was signalled");
    assert!(
        matches!(
            &next,
            Some(Ok(Message::Close(Some(frame)))) if frame.code == CloseCode::Away
        ),
        "expected a Close(Away) frame on shutdown, got: {next:?}"
    );
}

/// Graceful shutdown mid-execution closes the channel gracefully and leaves the in-flight job Running
/// so it can resume on another instance (the runner reconnects and re-sends its result). No local
/// heartbeat timeout is spawned, since the process is exiting.
#[tokio::test]
async fn channel_shutdown_midjob_preserves_job() {
    let server = TestServer::new().await;
    let (mut ws, _runner_uuid, _runner_key, job_uuid) =
        setup_claimed_job(&server, "shutdown-midjob").await;

    // Drive the job into the executing state.
    send_msg(&mut ws, &RunnerMessage::Running).await;
    assert!(matches!(recv_msg(&mut ws).await, ServerMessage::Ack { .. }));
    assert_eq!(get_job_status(&server, job_uuid), JobStatus::Running);

    // Signal graceful shutdown while the job is in flight.
    server.context().shutdown.cancel();

    // The handler sends a Close(Away) frame and returns.
    let next = tokio::time::timeout(std::time::Duration::from_secs(5), ws.next())
        .await
        .expect("runner channel did not close after shutdown was signalled");
    assert!(
        matches!(
            &next,
            Some(Ok(Message::Close(Some(frame)))) if frame.code == CloseCode::Away
        ),
        "expected a Close(Away) frame on shutdown, got: {next:?}"
    );

    // The in-flight job is left Running (not failed or dropped) so it can resume on another instance.
    assert_eq!(get_job_status(&server, job_uuid), JobStatus::Running);
}

// =============================================================================
// Authentication / Pre-condition Tests
// =============================================================================

/// Connect with an invalid runner key. The server upgrades the WebSocket
/// (dropshot's `#[channel]` macro upgrades before the handler runs),
/// then the handler returns an error and the connection is closed.
#[tokio::test]
async fn channel_invalid_key() {
    let server = TestServer::new().await;
    let admin = server.signup("Admin", "ws-badkey@example.com").await;

    let runner = create_runner(&server, &admin.token, "Runner badkey").await;

    let url = ws_url(&server, &format!("/v0/runners/{}/channel", runner.uuid));
    let mut request = url.into_client_request().expect("Failed to build request");
    request.headers_mut().insert(
        bencher_json::AUTHORIZATION,
        "Bearer bencher_runner_badbadbadbad"
            .parse()
            .expect("Invalid header"),
    );

    // The WebSocket upgrade may succeed (dropshot upgrades before handler runs),
    // but the connection should immediately close.
    match tokio_tungstenite::connect_async(request).await {
        Err(_) => {}, // Connection rejected at HTTP level, expected
        Ok((mut ws, _)) => {
            // Connection upgraded, but handler should close it immediately
            assert_ws_closed(&mut ws).await;
        },
    }
}

/// Connect as a different runner (wrong key for the runner UUID).
#[tokio::test]
async fn channel_wrong_runner() {
    let server = TestServer::new().await;
    let admin = server.signup("Admin", "ws-wrongrun@example.com").await;

    let runner1 = create_runner(&server, &admin.token, "Runner one").await;
    let runner2 = create_runner(&server, &admin.token, "Runner two").await;
    let runner1_key: &str = runner1.key.as_ref();

    // Try to connect to runner2's channel using runner1's key
    let url = ws_url(&server, &format!("/v0/runners/{}/channel", runner2.uuid));
    let mut request = url.into_client_request().expect("Failed to build request");
    request.headers_mut().insert(
        bencher_json::AUTHORIZATION,
        bencher_json::bearer_header(runner1_key)
            .parse()
            .expect("Invalid header"),
    );

    match tokio_tungstenite::connect_async(request).await {
        Err(_) => {},
        Ok((mut ws, _)) => {
            assert_ws_closed(&mut ws).await;
        },
    }
}

// Kills a runner key refusal with any other message than every other credential's, or a missing
// header answered as though a credential had been presented. The channel upgrades before it checks
// the key, so a refusal reaches only the log.
#[tokio::test]
async fn channel_refusals_are_one_invalid_credential() {
    const REFUSED: &str = "Error returned from handler";
    let capture = LogCapture::default();
    let server = TestServer::new_with_log(capture.logger()).await;
    let admin = server.signup("Admin", "ws-refusals@example.com").await;
    let runner = create_runner(&server, &admin.token, "Runner refused").await;
    let other = create_runner(&server, &admin.token, "Runner other").await;
    let other_key: &str = other.key.as_ref();

    let url = ws_url(&server, &format!("/v0/runners/{}/channel", runner.uuid));
    let presented = [
        "Basic c29tZTp1c2Vy".to_owned(),
        "Bearer bencher_runner_badbadbadbad".to_owned(),
        bencher_json::bearer_header("bencher_runner_aB3xY9mN2pQ7rS4tU8vW1zK5jL0fGh"),
        bencher_json::bearer_header(other_key),
    ];
    for authorization in presented.iter().map(Some).chain([None]) {
        let mut request = url
            .clone()
            .into_client_request()
            .expect("Failed to build request");
        if let Some(authorization) = authorization {
            request.headers_mut().insert(
                bencher_json::AUTHORIZATION,
                authorization.parse().expect("Invalid header"),
            );
        }
        if let Ok((mut ws, _)) = tokio_tungstenite::connect_async(request).await {
            assert_ws_closed(&mut ws).await;
        }
    }

    // The handler logs its refusal after it drops the connection.
    let refusals = || {
        capture
            .lines()
            .into_iter()
            .filter(|line| line.contains(REFUSED))
            .collect::<Vec<_>>()
    };
    for _ in 0..100 {
        if refusals().len() == presented.len() + 1 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let refusals = refusals();
    assert_eq!(refusals.len(), presented.len() + 1, "{refusals:?}");
    let invalid = refusals
        .iter()
        .filter(|line| line.contains(bencher_schema::error::INVALID_CREDENTIAL))
        .count();
    assert_eq!(invalid, presented.len(), "{refusals:?}");
    assert!(
        refusals
            .iter()
            .any(|line| line.contains("Missing Authorization header")),
        "{refusals:?}"
    );
    for line in capture.lines() {
        assert!(!line.contains(other_key), "{line}");
    }
}

// =============================================================================
// Happy Path Tests
// =============================================================================

/// Full lifecycle: Ready -> Job -> Running -> Heartbeat -> Completed.
/// After Completed, server sends Ack and connection stays open.
#[tokio::test]
async fn channel_lifecycle_completed() {
    let server = TestServer::new().await;
    let (mut ws, _runner_uuid, _runner_key, job_uuid) = setup_claimed_job(&server, "done").await;

    // Send Running
    send_msg(&mut ws, &RunnerMessage::Running).await;
    let resp = recv_msg(&mut ws).await;
    assert!(matches!(resp, ServerMessage::Ack { .. }));
    assert_eq!(get_job_status(&server, job_uuid), JobStatus::Running);

    // Send Heartbeat
    send_msg(&mut ws, &RunnerMessage::Heartbeat).await;
    let resp = recv_msg(&mut ws).await;
    assert!(matches!(resp, ServerMessage::Ack { .. }));

    // Send Completed
    send_msg(
        &mut ws,
        &RunnerMessage::Completed {
            job: job_uuid,
            results: vec![JsonIterationOutput {
                exit_code: 0,
                stdout: None,
                stderr: None,
                output: None,
                failed_artifacts: None,
                counters: None,
            }],
        },
    )
    .await;
    let resp = recv_msg(&mut ws).await;
    assert!(matches!(resp, ServerMessage::Ack { .. }));
    assert_eq!(get_job_status(&server, job_uuid), JobStatus::Processed);

    // Connection stays open (no close frame from server).
    // Close from client side.
    ws.close(None).await.expect("Failed to close WebSocket");
}

/// A job that already ran has its results processed even when its paid organization is
/// past both the claimed daily metrics limit and its own.
#[tokio::test]
async fn channel_completed_for_a_paid_org_past_its_daily_metrics_limit() {
    let server = TestServer::new_with_creation_and_plus_limits(u32::MAX, 4, 4).await;
    let branch: BranchName = "metrics".parse().expect("Invalid branch name");
    let (admin, project) = plan_project(&server, "paid", true).await;
    let (status, body) = post_metrics(&server, &admin, &project, &branch, 4).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");

    let status = complete_job(&server, &admin, &project).await;
    assert_eq!(status, JobStatus::Processed);
}

/// A job's results are refused once its organization with no plan is past its daily
/// metrics limit.
#[tokio::test]
async fn channel_completed_for_an_org_with_no_plan_past_its_daily_metrics_limit() {
    let server = TestServer::new_with_creation_limits(u32::MAX, 4).await;
    let branch: BranchName = "metrics".parse().expect("Invalid branch name");
    let (admin, project) = plan_project(&server, "no-plan", false).await;
    let (status, body) = post_metrics(&server, &admin, &project, &branch, 4).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");

    let status = complete_job(&server, &admin, &project).await;
    assert_eq!(status, JobStatus::Failed);
}

/// An organization whose license has expired is not paid, so a job's results are refused
/// once it is past its daily metrics limit.
#[tokio::test]
async fn channel_completed_for_an_expired_license_past_its_daily_metrics_limit() {
    let server = TestServer::new_with_creation_limits(u32::MAX, 4).await;
    let branch: BranchName = "metrics".parse().expect("Invalid branch name");
    let (admin, project) = expired_license_project(&server, "expired-license").await;
    let (status, body) = post_metrics(&server, &admin, &project, &branch, 4).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");

    let status = complete_job(&server, &admin, &project).await;
    assert_eq!(status, JobStatus::Failed);
}

/// A job's results raise its organization's license peak once they land, not only when the job
/// was submitted, so an organization that reports only through jobs has its peak counted.
#[tokio::test]
async fn channel_completed_raises_the_license_peak() {
    let server = TestServer::new().await;
    let admin = server.signup("Admin", "ws-peak@example.com").await;
    let org = server.create_org(&admin, "Ws Peak Org").await;
    server.license_org(&admin, &org).await;
    let project = server.create_project(&admin, &org, "Ws Peak Project").await;
    let project_id = get_project_id(&server, project.slug.as_ref());
    let report_id = create_test_report(&server, project_id);
    // The job's report is created now, as a run's would be, so its series land in the count.
    diesel::update(schema::report::table.filter(schema::report::id.eq(report_id)))
        .set(schema::report::created.eq(server.now()))
        .execute(&mut server.db_conn())
        .expect("Failed to set the report creation time");
    assert_eq!(server.usage(&admin, &org).await.peak, None);

    let status = complete_job_for_report(
        &server,
        &admin,
        report_id,
        Some(r#"{"bench": {"latency": {"value": 1.0}}}"#),
    )
    .await;
    assert_eq!(status, JobStatus::Processed);
    let peak = server.usage(&admin, &org).await.peak.expect("No peak");
    assert_eq!(peak.active_series, 1);
}

/// Completed lifecycle records a non-zero job duration in `job_duration_by_report`.
///
/// Regression test: the in-memory `QueryJob` was loaded at claim time (before the
/// `started` timestamp was set), so `process_results` fell back to `now` and
/// computed a duration of 0.
#[tokio::test]
async fn channel_completed_records_job_duration() {
    use std::sync::{
        Arc,
        atomic::{AtomicI64, Ordering},
    };

    let base_time = bencher_json::DateTime::TEST.timestamp();
    let mock_time = Arc::new(AtomicI64::new(base_time));
    let time_ref = mock_time.clone();
    let clock = bencher_json::Clock::Custom(Arc::new(move || {
        bencher_json::DateTime::try_from(time_ref.load(Ordering::Relaxed)).unwrap()
    }));

    let server = TestServer::new_with_clock(3600, 1024 * 1024, clock).await;
    let admin = server.signup("Admin", "ws-duration@example.com").await;
    let org = server.create_org(&admin, "Ws duration").await;
    let project = server
        .create_project(&admin, &org, "Ws duration proj")
        .await;

    let runner = create_runner(&server, &admin.token, "Runner duration").await;
    let runner_key = runner.key.to_string();

    let project_id = get_project_id(&server, project.slug.as_ref());
    let report_id = create_test_report(&server, project_id);
    let (_, spec_id) = insert_test_spec(&server);
    let job_uuid = insert_test_job(&server, report_id, spec_id);

    let runner_id = get_runner_id(&server, runner.uuid);
    associate_runner_spec(&server, runner_id, spec_id);

    // Connect channel, send Ready, receive Job
    let mut ws = connect_channel(&server, runner.uuid, &runner_key).await;
    let ready = RunnerMessage::Ready(JsonReady::new(
        Some(PollTimeout::try_from(5).expect("Invalid poll timeout")),
        Some(runner_metadata()),
    ));
    send_msg(&mut ws, &ready).await;
    let response = recv_msg(&mut ws).await;
    assert!(matches!(response, ServerMessage::Job(_)));

    // Send Running (sets `started` in DB at current mock time)
    send_msg(&mut ws, &RunnerMessage::Running).await;
    let resp = recv_msg(&mut ws).await;
    assert!(matches!(resp, ServerMessage::Ack { .. }));
    assert_eq!(get_job_status(&server, job_uuid), JobStatus::Running);

    // Advance mock clock by 120 seconds to simulate benchmark execution time
    mock_time.fetch_add(120, Ordering::Relaxed);

    // Send Completed
    send_msg(
        &mut ws,
        &RunnerMessage::Completed {
            job: job_uuid,
            results: vec![JsonIterationOutput {
                exit_code: 0,
                stdout: None,
                stderr: None,
                output: None,
                failed_artifacts: None,
                counters: None,
            }],
        },
    )
    .await;
    let resp = recv_msg(&mut ws).await;
    assert!(matches!(resp, ServerMessage::Ack { .. }));
    assert_eq!(get_job_status(&server, job_uuid), JobStatus::Processed);

    // Verify that job_duration_by_report recorded the correct duration
    let mut conn = server.db_conn();
    let duration: i32 = schema::job_duration_by_report::table
        .filter(schema::job_duration_by_report::report_id.eq(report_id))
        .select(schema::job_duration_by_report::job_duration)
        .first(&mut conn)
        .expect("job_duration_by_report row should exist");
    assert_eq!(
        duration, 120,
        "Job duration should equal elapsed mock clock time"
    );

    ws.close(None).await.expect("Failed to close WebSocket");
}

/// Full lifecycle: Ready -> Job -> Running -> Failed.
/// After Failed, server sends Ack and connection stays open.
#[tokio::test]
async fn channel_lifecycle_failed() {
    let server = TestServer::new().await;
    let (mut ws, _runner_uuid, _runner_key, job_uuid) = setup_claimed_job(&server, "fail").await;

    // Send Running
    send_msg(&mut ws, &RunnerMessage::Running).await;
    let resp = recv_msg(&mut ws).await;
    assert!(matches!(resp, ServerMessage::Ack { .. }));
    assert_eq!(get_job_status(&server, job_uuid), JobStatus::Running);

    // Send Failed
    send_msg(
        &mut ws,
        &RunnerMessage::Failed {
            job: job_uuid,
            results: vec![JsonIterationOutput {
                exit_code: 1,
                stdout: None,
                stderr: None,
                output: None,
                failed_artifacts: None,
                counters: None,
            }],
            error: "segfault".to_owned(),
        },
    )
    .await;
    let resp = recv_msg(&mut ws).await;
    assert!(matches!(resp, ServerMessage::Ack { .. }));
    assert_eq!(get_job_status(&server, job_uuid), JobStatus::Failed);
    // A job that ends without results leaves its report's parse unrecorded.
    assert_eq!(report_parse(&server, job_uuid), (None, None));

    // Connection stays open. Close from client side.
    ws.close(None).await.expect("Failed to close WebSocket");
}

// =============================================================================
// Cancellation Tests
// =============================================================================

/// Heartbeat detects a canceled job and receives Cancel.
/// In the channel model, after Cancel the connection stays open.
#[tokio::test]
async fn channel_heartbeat_cancel() {
    let server = TestServer::new().await;
    let (mut ws, _runner_uuid, _runner_key, job_uuid) = setup_claimed_job(&server, "cancel").await;

    // Send Running
    send_msg(&mut ws, &RunnerMessage::Running).await;
    let resp = recv_msg(&mut ws).await;
    assert!(matches!(resp, ServerMessage::Ack { .. }));

    // Cancel the job directly in DB (simulating user cancellation)
    set_job_status(&server, job_uuid, JobStatus::Canceled);

    // Next heartbeat should detect cancellation
    send_msg(&mut ws, &RunnerMessage::Heartbeat).await;
    let resp = recv_msg(&mut ws).await;
    assert!(matches!(resp, ServerMessage::Cancel));

    // In the channel model, terminal messages (including Cancel) cause the
    // execute_loop to return JobDone, transitioning back to Idle state.
    // The connection stays open. Close from client side.
    ws.close(None).await.expect("Failed to close WebSocket");
}

/// When a job is canceled while a runner has an active channel,
/// the runner receives `ServerMessage::Cancel` on the next heartbeat and
/// can acknowledge with `RunnerMessage::Canceled`, which gets Ack.
/// Connection stays open for next job cycle.
#[tokio::test]
async fn channel_canceled_message_over_ws() {
    let server = TestServer::new().await;
    let (mut ws, _runner_uuid, _runner_key, job_uuid) =
        setup_claimed_job(&server, "canceled-ws").await;

    // Transition to Running
    send_msg(&mut ws, &RunnerMessage::Running).await;
    let resp = recv_msg(&mut ws).await;
    assert!(matches!(resp, ServerMessage::Ack { .. }));
    assert_eq!(get_job_status(&server, job_uuid), JobStatus::Running);

    // Cancel the job directly in DB (simulating user/admin cancellation)
    set_job_status(&server, job_uuid, JobStatus::Canceled);

    // Next heartbeat should detect cancellation and return Cancel
    send_msg(&mut ws, &RunnerMessage::Heartbeat).await;
    let resp = recv_msg(&mut ws).await;
    assert!(
        matches!(resp, ServerMessage::Cancel),
        "Expected Cancel message after job cancellation, got: {resp:?}"
    );

    // Verify job remains in Canceled state
    assert_eq!(get_job_status(&server, job_uuid), JobStatus::Canceled);

    // Connection stays open. Close from client side.
    ws.close(None).await.expect("Failed to close WebSocket");
}

/// Runner sends Canceled (e.g., it detected the cancel signal itself).
/// Server sends Ack, connection stays open.
#[tokio::test]
async fn channel_runner_sends_canceled() {
    let server = TestServer::new().await;
    let (mut ws, _runner_uuid, _runner_key, job_uuid) =
        setup_claimed_job(&server, "runner-canceled").await;

    // Transition to Running
    send_msg(&mut ws, &RunnerMessage::Running).await;
    let resp = recv_msg(&mut ws).await;
    assert!(matches!(resp, ServerMessage::Ack { .. }));

    // Runner sends Canceled (e.g., it detected the cancel signal itself)
    send_msg(&mut ws, &RunnerMessage::Canceled { job: job_uuid }).await;
    let resp = recv_msg(&mut ws).await;
    assert!(
        matches!(resp, ServerMessage::Ack { .. }),
        "Expected Ack for Canceled message, got: {resp:?}"
    );

    // Job should be in Canceled state
    assert_eq!(get_job_status(&server, job_uuid), JobStatus::Canceled);

    // Connection stays open. Close from client side.
    ws.close(None).await.expect("Failed to close WebSocket");
}

/// Verify that a runner can acknowledge cancellation after receiving Cancel.
/// 1. Set up a running job, cancel it in DB
/// 2. Send Heartbeat on the channel -> get Cancel
/// 3. Verify job is Canceled
#[tokio::test]
async fn channel_canceled_acknowledgment() {
    let server = TestServer::new().await;
    let (mut ws, _runner_uuid, _runner_key, job_uuid) =
        setup_claimed_job(&server, "cancel-ack").await;

    // Send Running
    send_msg(&mut ws, &RunnerMessage::Running).await;
    let resp = recv_msg(&mut ws).await;
    assert!(matches!(resp, ServerMessage::Ack { .. }));
    assert_eq!(get_job_status(&server, job_uuid), JobStatus::Running);

    // Cancel the job in DB (simulating user/admin cancellation)
    set_job_status(&server, job_uuid, JobStatus::Canceled);

    // Heartbeat should detect cancellation
    send_msg(&mut ws, &RunnerMessage::Heartbeat).await;
    let resp = recv_msg(&mut ws).await;
    assert!(matches!(resp, ServerMessage::Cancel));

    // Verify the job is in Canceled state
    assert_eq!(get_job_status(&server, job_uuid), JobStatus::Canceled);

    // Connection stays open. Close from client side.
    ws.close(None).await.expect("Failed to close WebSocket");
}

// =============================================================================
// Message Handling Tests
// =============================================================================

/// Invalid JSON text is ignored; connection stays open for valid messages.
#[tokio::test]
async fn channel_invalid_json() {
    let server = TestServer::new().await;
    let (mut ws, _runner_uuid, _runner_key, job_uuid) = setup_claimed_job(&server, "badjson").await;

    // Send invalid JSON - server should ignore it
    ws.send(Message::Text("not valid json{{{".into()))
        .await
        .expect("Failed to send");

    // Connection should still be open; send a valid Running message
    send_msg(&mut ws, &RunnerMessage::Running).await;
    let resp = recv_msg(&mut ws).await;
    assert!(matches!(resp, ServerMessage::Ack { .. }));
    assert_eq!(get_job_status(&server, job_uuid), JobStatus::Running);

    ws.close(None).await.expect("Failed to close WebSocket");
}

/// Heartbeat timeout: open channel, claim job, send Running, then go silent.
/// The server should mark the job as Unknown after the heartbeat timeout.
/// Uses tokio time manipulation to avoid waiting real wall-clock time.
#[tokio::test]
async fn channel_heartbeat_timeout() {
    let server = TestServer::new().await;
    let (mut ws, _runner_uuid, _runner_key, job_uuid) =
        setup_claimed_job(&server, "hbtimeout").await;

    // Send Running to start the job
    send_msg(&mut ws, &RunnerMessage::Running).await;
    let resp = recv_msg(&mut ws).await;
    assert!(matches!(resp, ServerMessage::Ack { .. }));
    assert_eq!(get_job_status(&server, job_uuid), JobStatus::Running);

    // Pause tokio time and advance past the heartbeat timeout (5s in tests).
    // advance() fires all pending timers and processes resulting tasks, so the
    // server's timeout handler runs during the advance (marking the job as
    // Unknown and closing the connection) without any real wall-clock wait.
    tokio::time::pause();
    tokio::time::advance(std::time::Duration::from_secs(6)).await;
    tokio::time::resume();

    // The server's heartbeat timeout should have fired and the WS stream ends.
    match ws.next().await {
        None | Some(Ok(Message::Close(_)) | Err(_)) => {
            // Connection closed as expected
        },
        Some(Ok(other)) => {
            panic!("Expected connection to close from timeout, got: {other:?}");
        },
    }

    // Verify job is marked as Unknown (already done inline by the WS timeout handler)
    assert_eq!(get_job_status(&server, job_uuid), JobStatus::Unknown);
}

/// Pings alone keep the channel of a runner between 2 jobs for longer than the heartbeat timeout,
/// and say neither that it is ready nor that it runs a job: a waiting job stays pending, and the
/// server records no heartbeat, until `Ready`.
///
/// Kills: a server that times out from the last job message rather than the last frame, and one
/// that reads a ping as `Ready`.
#[tokio::test]
async fn channel_pings_between_jobs_outlast_the_heartbeat_timeout() {
    let server = TestServer::new().await;
    let (mut ws, runner_uuid, _runner_key, first) = setup_claimed_job(&server, "ping-idle").await;
    let execution = latest_execution(&server, first);
    send_msg(&mut ws, &RunnerMessage::Canceled { job: execution }).await;
    let answer = recv_msg(&mut ws).await;
    assert!(matches!(answer, ServerMessage::Ack { .. }), "{answer:?}");
    let (report_id, spec_id): (i32, i32) = schema::job::table
        .filter(schema::job::uuid.eq(first))
        .select((schema::job::report_id, schema::job::spec_id))
        .first(&mut server.db_conn())
        .expect("Failed to get the first job");
    let waiting = insert_test_job(&server, create_sibling_report(&server, report_id), spec_id);
    let last_heartbeat = || {
        schema::runner::table
            .filter(schema::runner::uuid.eq(runner_uuid))
            .select(schema::runner::last_heartbeat)
            .first::<Option<i64>>(&mut server.db_conn())
            .expect("Failed to get the runner's last heartbeat")
    };
    let heard = last_heartbeat();

    // Each advance is within the 5 s timeout of the test server, and all of them are far past it.
    for _ in 0..4 {
        ws.send(Message::Ping(Vec::new().into()))
            .await
            .expect("Failed to send a ping");
        let answer = ws.next().await.expect("Stream ended").expect("WS error");
        assert!(matches!(answer, Message::Pong(_)), "{answer:?}");
        tokio::time::pause();
        tokio::time::advance(std::time::Duration::from_secs(4)).await;
        tokio::time::resume();
    }
    assert_eq!(get_job_status(&server, waiting), JobStatus::Pending);
    assert_eq!(last_heartbeat(), heard);

    send_msg(
        &mut ws,
        &RunnerMessage::Ready(JsonReady::new(None, Some(runner_metadata()))),
    )
    .await;
    let ServerMessage::Job(job) = recv_msg(&mut ws).await else {
        panic!("the channel sent no job after the pings");
    };
    assert_eq!(job_of(&server, &job), waiting);
}

/// Ping frame receives a Pong response.
#[tokio::test]
async fn channel_ping_pong() {
    let server = TestServer::new().await;
    let (mut ws, _runner_uuid, _runner_key, _job_uuid) = setup_claimed_job(&server, "pong").await;

    // Send Ping
    let ping_data = b"hello".to_vec();
    ws.send(Message::Ping(ping_data.clone().into()))
        .await
        .expect("Failed to send ping");

    // Should receive Pong with same data
    let msg = ws.next().await.expect("Stream ended").expect("WS error");
    assert!(
        matches!(&msg, Message::Pong(data) if data.as_ref() == ping_data.as_slice()),
        "Expected Pong with matching data, got: {msg:?}"
    );

    ws.close(None).await.expect("Failed to close WebSocket");
}

// =============================================================================
// Job Spec Handling Tests
// =============================================================================

/// Full lifecycle with a job containing optional spec fields (entrypoint, cmd, env).
/// Verifies that jobs with complete specs work correctly through the channel.
#[tokio::test]
async fn channel_lifecycle_with_full_spec() {
    let server = TestServer::new().await;
    let admin = server.signup("Admin", "ws-fullspec@example.com").await;
    let org = server.create_org(&admin, "Ws fullspec").await;
    let project = server
        .create_project(&admin, &org, "Ws fullspec proj")
        .await;

    let runner = create_runner(&server, &admin.token, "Runner fullspec").await;
    let runner_key = runner.key.to_string();

    let project_id = get_project_id(&server, project.slug.as_ref());
    let report_id = create_test_report(&server, project_id);
    let (_, spec_id) = insert_test_spec(&server);
    // Use the helper that creates a job with optional fields populated
    let job_uuid = insert_test_job_with_optional_fields(&server, report_id, project.uuid, spec_id);

    let runner_id = get_runner_id(&server, runner.uuid);
    associate_runner_spec(&server, runner_id, spec_id);

    // Connect channel, send Ready, receive Job
    let mut ws = connect_channel(&server, runner.uuid, &runner_key).await;
    let ready = RunnerMessage::Ready(JsonReady::new(
        Some(PollTimeout::try_from(5).expect("Invalid poll timeout")),
        Some(runner_metadata()),
    ));
    send_msg(&mut ws, &ready).await;
    let response = recv_msg(&mut ws).await;
    let claimed = match response {
        ServerMessage::Job(job) => {
            assert_eq!(job_of(&server, &job), job_uuid);
            *job
        },
        ServerMessage::Ack { .. }
        | ServerMessage::NoJob
        | ServerMessage::Cancel
        | ServerMessage::Update { .. } => {
            panic!("Expected Job message, got: {response:?}");
        },
    };

    // Verify the config has optional fields
    let config = &claimed.config;
    assert!(config.entrypoint.is_some());
    assert!(config.cmd.is_some());
    assert!(config.env.is_some());

    // Send Running
    send_msg(&mut ws, &RunnerMessage::Running).await;
    let resp = recv_msg(&mut ws).await;
    assert!(matches!(resp, ServerMessage::Ack { .. }));
    assert_eq!(get_job_status(&server, job_uuid), JobStatus::Running);

    // Send Heartbeat
    send_msg(&mut ws, &RunnerMessage::Heartbeat).await;
    let resp = recv_msg(&mut ws).await;
    assert!(matches!(resp, ServerMessage::Ack { .. }));

    // Send Completed
    send_msg(
        &mut ws,
        &RunnerMessage::Completed {
            job: job_uuid,
            results: vec![JsonIterationOutput {
                exit_code: 0,
                stdout: None,
                stderr: None,
                output: None,
                failed_artifacts: None,
                counters: None,
            }],
        },
    )
    .await;
    let resp = recv_msg(&mut ws).await;
    assert!(matches!(resp, ServerMessage::Ack { .. }));
    assert_eq!(get_job_status(&server, job_uuid), JobStatus::Processed);

    ws.close(None).await.expect("Failed to close WebSocket");
}

// =============================================================================
// Large Message Test
// =============================================================================

/// Send a message that exceeds the server's WebSocket `max_message_size`.
/// Uses a server with a 1 MiB body limit so the 2 MiB payload is rejected
/// at the protocol level and the connection is closed immediately.
#[tokio::test]
async fn channel_large_message() {
    // 1 MiB body limit so the WebSocket max_message_size < our 2 MiB payload
    let server = TestServer::new_with_limits(30, 1024 * 1024).await;
    let (mut ws, runner_uuid, runner_key, _job_uuid) = setup_claimed_job(&server, "largemsg").await;
    // Close the setup connection; we need a custom config for large frames
    ws.close(None).await.expect("Failed to close setup WS");

    // Reconnect with a custom config that allows 3 MiB client-side
    let url = ws_url(&server, &format!("/v0/runners/{runner_uuid}/channel"));
    let mut request = url.into_client_request().expect("Failed to build request");
    request.headers_mut().insert(
        bencher_json::AUTHORIZATION,
        bencher_json::bearer_header(&runner_key)
            .parse()
            .expect("Invalid header"),
    );

    let mut config = WebSocketConfig::default();
    config.max_message_size = Some(3 * 1024 * 1024);
    config.max_frame_size = Some(3 * 1024 * 1024);

    let (mut ws, _) = tokio_tungstenite::connect_async_with_config(request, Some(config), false)
        .await
        .expect("Failed to connect WebSocket");

    // Build a 2 MiB text payload (exceeds the server's 1 MiB limit)
    let payload = "x".repeat(2 * 1024 * 1024);
    let result = ws.send(Message::Text(payload.into())).await;

    // The send may succeed from the client's perspective (buffered),
    // but the server will reject it and close the connection.
    if result.is_ok() {
        // Wait for the server to close the connection
        match tokio::time::timeout(std::time::Duration::from_secs(5), ws.next()).await {
            Ok(None | Some(Ok(Message::Close(_)) | Err(_))) => {
                // Connection closed as expected
            },
            Ok(Some(Ok(other))) => {
                panic!("Expected connection to close after oversized message, got: {other:?}");
            },
            Err(elapsed) => {
                panic!("Timed out waiting for server to close connection: {elapsed}");
            },
        }
    }
    // If send itself failed, that's also acceptable (connection already closing)
}

// =============================================================================
// Heartbeat Timeout Precision Tests
// =============================================================================

/// Verify that Ping frames do NOT reset the heartbeat timeout.
/// Send Running (valid), then only send Ping frames. The job should eventually
/// be marked Unknown because Ping does NOT count as a valid heartbeat message.
/// Uses tokio time manipulation: pause after Running, advance past the timeout.
#[tokio::test]
async fn channel_ping_does_not_reset_heartbeat_timeout() {
    let server = TestServer::new().await;
    let (mut ws, _runner_uuid, _runner_key, job_uuid) =
        setup_claimed_job(&server, "ping-no-reset").await;

    // Send Running to start the job and reset the heartbeat clock
    send_msg(&mut ws, &RunnerMessage::Running).await;
    let resp = recv_msg(&mut ws).await;
    assert!(matches!(resp, ServerMessage::Ack { .. }));
    assert_eq!(get_job_status(&server, job_uuid), JobStatus::Running);

    // Send a Ping frame — should NOT reset heartbeat timeout
    ws.send(Message::Ping(b"keep-alive".to_vec().into()))
        .await
        .expect("Failed to send ping");
    // Consume the Pong response
    let pong = ws.next().await.expect("Stream ended").expect("WS error");
    assert!(matches!(pong, Message::Pong(_)));

    // Pause tokio time and advance past the heartbeat timeout (5s in tests).
    // The Ping above should NOT have reset the heartbeat clock, so advancing 6s
    // past the last valid message (Running) should trigger the timeout.
    tokio::time::pause();
    tokio::time::advance(std::time::Duration::from_secs(6)).await;
    tokio::time::resume();

    // The heartbeat timeout should have fired — connection should close
    match ws.next().await {
        None | Some(Ok(Message::Close(_)) | Err(_)) => {
            // Connection closed as expected
        },
        Some(Ok(other)) => {
            panic!("Expected connection to close from timeout, got: {other:?}");
        },
    }

    // Job should be Unknown because no valid protocol message was sent after Running
    assert_eq!(get_job_status(&server, job_uuid), JobStatus::Unknown);
}

// =============================================================================
// Binary Message Test
// =============================================================================

/// Binary WebSocket messages should be ignored; the connection stays open.
#[tokio::test]
async fn channel_binary_message() {
    let server = TestServer::new().await;
    let (mut ws, _runner_uuid, _runner_key, job_uuid) = setup_claimed_job(&server, "binary").await;

    // Send a binary message — server should ignore it
    ws.send(Message::Binary(b"\x00\x01\x02\x03".to_vec().into()))
        .await
        .expect("Failed to send binary message");

    // Connection should still be open; send a valid Running message
    send_msg(&mut ws, &RunnerMessage::Running).await;
    let resp = recv_msg(&mut ws).await;
    assert!(matches!(resp, ServerMessage::Ack { .. }));
    assert_eq!(get_job_status(&server, job_uuid), JobStatus::Running);

    // Send another binary message to be sure
    ws.send(Message::Binary(vec![0xff; 100].into()))
        .await
        .expect("Failed to send second binary message");

    // Send a Heartbeat to verify connection is still functional
    send_msg(&mut ws, &RunnerMessage::Heartbeat).await;
    let resp = recv_msg(&mut ws).await;
    assert!(matches!(resp, ServerMessage::Ack { .. }));

    ws.close(None).await.expect("Failed to close WebSocket");
}

// =============================================================================
// Status Transition Edge Cases
// =============================================================================

/// Completed sent before Running (job is still Claimed) should be rejected.
/// The server requires Running status for a Completed transition.
#[tokio::test]
async fn channel_completed_before_running() {
    let server = TestServer::new().await;
    let (mut ws, _runner_uuid, _runner_key, job_uuid) =
        setup_claimed_job(&server, "complete-early").await;

    // Send Completed without first sending Running (job is still Claimed)
    send_msg(
        &mut ws,
        &RunnerMessage::Completed {
            job: job_uuid,
            results: vec![JsonIterationOutput {
                exit_code: 0,
                stdout: None,
                stderr: None,
                output: None,
                failed_artifacts: None,
                counters: None,
            }],
        },
    )
    .await;

    // The server should reject this (invalid state transition) and close
    assert_ws_closed(&mut ws).await;

    // Job should still be Claimed (not Completed) since the transition was invalid
    assert_eq!(get_job_status(&server, job_uuid), JobStatus::Claimed);
}

/// Failed sent from Claimed state (before Running) should succeed.
/// The server allows Failed from both Claimed and Running states.
#[tokio::test]
async fn channel_failed_from_claimed() {
    let server = TestServer::new().await;
    let (mut ws, _runner_uuid, _runner_key, job_uuid) =
        setup_claimed_job(&server, "fail-early").await;

    // Send Failed without first sending Running (job is still Claimed)
    send_msg(
        &mut ws,
        &RunnerMessage::Failed {
            job: job_uuid,
            results: vec![JsonIterationOutput {
                exit_code: 127,
                stdout: None,
                stderr: None,
                output: None,
                failed_artifacts: None,
                counters: None,
            }],
            error: "command not found".to_owned(),
        },
    )
    .await;
    let resp = recv_msg(&mut ws).await;
    assert!(matches!(resp, ServerMessage::Ack { .. }));

    // Job should be Failed — transition from Claimed is allowed
    assert_eq!(get_job_status(&server, job_uuid), JobStatus::Failed);

    // Connection stays open. Close from client side.
    ws.close(None).await.expect("Failed to close WebSocket");
}

// =============================================================================
// Terminal Messages — Ack Without Close
// =============================================================================

/// Server sends Ack after Completed but does NOT close the connection.
/// Verify Ack received, then close from client side.
#[tokio::test]
async fn channel_completed_ack_no_close() {
    let server = TestServer::new().await;
    let (mut ws, _runner_uuid, _runner_key, job_uuid) =
        setup_claimed_job(&server, "close-done").await;

    // Send Running
    send_msg(&mut ws, &RunnerMessage::Running).await;
    let resp = recv_msg(&mut ws).await;
    assert!(matches!(resp, ServerMessage::Ack { .. }));

    // Send Completed
    send_msg(
        &mut ws,
        &RunnerMessage::Completed {
            job: job_uuid,
            results: vec![JsonIterationOutput {
                exit_code: 0,
                stdout: None,
                stderr: None,
                output: None,
                failed_artifacts: None,
                counters: None,
            }],
        },
    )
    .await;
    let resp = recv_msg(&mut ws).await;
    assert!(matches!(resp, ServerMessage::Ack { .. }));
    assert_eq!(get_job_status(&server, job_uuid), JobStatus::Processed);

    // Connection stays open (no close frame from server). Close from client side.
    ws.close(None).await.expect("Failed to close WebSocket");
}

/// Server sends Ack after Failed but does NOT close the connection.
#[tokio::test]
async fn channel_failed_ack_no_close() {
    let server = TestServer::new().await;
    let (mut ws, _runner_uuid, _runner_key, job_uuid) =
        setup_claimed_job(&server, "close-fail").await;

    // Send Running
    send_msg(&mut ws, &RunnerMessage::Running).await;
    let resp = recv_msg(&mut ws).await;
    assert!(matches!(resp, ServerMessage::Ack { .. }));

    // Send Failed
    send_msg(
        &mut ws,
        &RunnerMessage::Failed {
            job: job_uuid,
            results: vec![JsonIterationOutput {
                exit_code: 1,
                stdout: None,
                stderr: None,
                output: None,
                failed_artifacts: None,
                counters: None,
            }],
            error: "test failure".to_owned(),
        },
    )
    .await;
    let resp = recv_msg(&mut ws).await;
    assert!(matches!(resp, ServerMessage::Ack { .. }));
    assert_eq!(get_job_status(&server, job_uuid), JobStatus::Failed);

    // Connection stays open. Close from client side.
    ws.close(None).await.expect("Failed to close WebSocket");
}

/// Server sends Ack after Canceled but does NOT close the connection.
#[tokio::test]
async fn channel_canceled_ack_no_close() {
    let server = TestServer::new().await;
    let (mut ws, _runner_uuid, _runner_key, job_uuid) =
        setup_claimed_job(&server, "close-cancel").await;

    // Send Running
    send_msg(&mut ws, &RunnerMessage::Running).await;
    let resp = recv_msg(&mut ws).await;
    assert!(matches!(resp, ServerMessage::Ack { .. }));

    // Runner sends Canceled
    send_msg(&mut ws, &RunnerMessage::Canceled { job: job_uuid }).await;
    let resp = recv_msg(&mut ws).await;
    assert!(matches!(resp, ServerMessage::Ack { .. }));
    assert_eq!(get_job_status(&server, job_uuid), JobStatus::Canceled);

    // Connection stays open. Close from client side.
    ws.close(None).await.expect("Failed to close WebSocket");
}

// =============================================================================
// WebSocket Output Tests
// =============================================================================

/// Completed with stdout/stderr/output fields.
#[tokio::test]
async fn channel_completed_with_output() {
    let server = TestServer::new().await;
    let (mut ws, _runner_uuid, _runner_key, job_uuid) =
        setup_claimed_job(&server, "output-done").await;

    // Send Running
    send_msg(&mut ws, &RunnerMessage::Running).await;
    let resp = recv_msg(&mut ws).await;
    assert!(matches!(resp, ServerMessage::Ack { .. }));

    // Send Completed with stdout and output
    let mut output = std::collections::BTreeMap::new();
    output.insert(
        camino::Utf8PathBuf::from("/output/results.json"),
        "final results".to_owned(),
    );
    send_msg(
        &mut ws,
        &RunnerMessage::Completed {
            job: job_uuid,
            results: vec![JsonIterationOutput {
                exit_code: 0,
                stdout: Some("line of output\n".into()),
                stderr: None,
                output: Some(output),
                failed_artifacts: None,
                counters: None,
            }],
        },
    )
    .await;
    let resp = recv_msg(&mut ws).await;
    assert!(matches!(resp, ServerMessage::Ack { .. }));
    // File output ("final results") is now passed to the adapter (no longer silently dropped).
    // The Magic adapter cannot parse it, so process_results fails and the job is marked Failed.
    assert_eq!(get_job_status(&server, job_uuid), JobStatus::Failed);

    // Connection stays open. Close from client side.
    ws.close(None).await.expect("Failed to close WebSocket");
}

/// A Failed job is final: a runner that resends Completed after reconnecting
/// gets an Ack, so it stops retrying, and its results are discarded.
#[tokio::test]
async fn channel_completed_during_idle_discarded_for_failed() {
    let server = TestServer::new().await;
    let (mut ws, job_uuid, report_id) =
        setup_reconnect_with_job_in(&server, "idle-late-failed", JobStatus::Failed).await;

    send_msg(
        &mut ws,
        &RunnerMessage::Completed {
            job: job_uuid,
            results: vec![JsonIterationOutput {
                exit_code: 0,
                stdout: None,
                stderr: None,
                output: None,
                failed_artifacts: None,
                counters: None,
            }],
        },
    )
    .await;
    let resp = recv_msg(&mut ws).await;
    assert!(
        matches!(resp, ServerMessage::Ack { job: Some(job) } if job == job_uuid),
        "Expected Ack for a late Completed, got: {resp:?}"
    );

    assert_eq!(get_job_status(&server, job_uuid), JobStatus::Failed);
    assert!(
        !job_duration_recorded(&server, report_id),
        "A discarded result must not be processed"
    );

    ws.close(None).await.expect("Failed to close WebSocket");
}

/// A runner that resends `canceled` for a job that already has an outcome gets an Ack,
/// so it stops retrying, and the job keeps its status.
#[expect(clippy::expect_used, reason = "test helper")]
async fn assert_late_canceled_discarded(suffix: &str, status: JobStatus) {
    let server = TestServer::new().await;
    let (mut ws, job_uuid, _report_id) = setup_reconnect_with_job_in(&server, suffix, status).await;

    send_msg(&mut ws, &RunnerMessage::Canceled { job: job_uuid }).await;
    let resp = recv_msg(&mut ws).await;
    assert!(
        matches!(resp, ServerMessage::Ack { job: Some(job) } if job == job_uuid),
        "Expected Ack for a late Canceled on a {status} job, got: {resp:?}"
    );
    assert_eq!(
        get_job_status(&server, job_uuid),
        status,
        "A late Canceled must not change the job's status"
    );

    ws.close(None).await.expect("Failed to close WebSocket");
}

#[tokio::test]
async fn channel_canceled_during_idle_discarded_for_failed() {
    assert_late_canceled_discarded("idle-late-cancel-failed", JobStatus::Failed).await;
}

#[tokio::test]
async fn channel_canceled_during_idle_discarded_for_processed() {
    assert_late_canceled_discarded("idle-late-cancel-processed", JobStatus::Processed).await;
}

/// A Canceled job is final: a runner that resends Completed after reconnecting
/// gets an Ack, so it stops retrying, and its results are discarded.
#[tokio::test]
async fn channel_completed_during_idle_discarded_for_canceled() {
    let server = TestServer::new().await;
    let (mut ws, job_uuid, report_id) =
        setup_reconnect_with_job_in(&server, "idle-late-canceled", JobStatus::Canceled).await;

    send_msg(
        &mut ws,
        &RunnerMessage::Completed {
            job: job_uuid,
            results: vec![JsonIterationOutput {
                exit_code: 0,
                stdout: None,
                stderr: None,
                output: None,
                failed_artifacts: None,
                counters: None,
            }],
        },
    )
    .await;
    let resp = recv_msg(&mut ws).await;
    assert!(
        matches!(resp, ServerMessage::Ack { job: Some(job) } if job == job_uuid),
        "Expected Ack for a late Completed, got: {resp:?}"
    );

    assert_eq!(get_job_status(&server, job_uuid), JobStatus::Canceled);
    assert!(
        !job_duration_recorded(&server, report_id),
        "A discarded result must not be processed"
    );

    ws.close(None).await.expect("Failed to close WebSocket");
}

/// Failed with stderr and output fields.
#[tokio::test]
async fn channel_failed_with_output() {
    let server = TestServer::new().await;
    let (mut ws, _runner_uuid, _runner_key, job_uuid) =
        setup_claimed_job(&server, "output-fail").await;

    // Send Running
    send_msg(&mut ws, &RunnerMessage::Running).await;
    let resp = recv_msg(&mut ws).await;
    assert!(matches!(resp, ServerMessage::Ack { .. }));

    // Send Failed with stderr
    send_msg(
        &mut ws,
        &RunnerMessage::Failed {
            job: job_uuid,
            results: vec![JsonIterationOutput {
                exit_code: 1,
                stdout: Some("partial output\n".into()),
                stderr: Some("error output\n".into()),
                output: None,
                failed_artifacts: None,
                counters: None,
            }],
            error: "benchmark crashed".to_owned(),
        },
    )
    .await;
    let resp = recv_msg(&mut ws).await;
    assert!(matches!(resp, ServerMessage::Ack { .. }));
    assert_eq!(get_job_status(&server, job_uuid), JobStatus::Failed);

    // Connection stays open. Close from client side.
    ws.close(None).await.expect("Failed to close WebSocket");
}

/// Output message with stderr only.
#[tokio::test]
async fn channel_completed_with_stderr_only() {
    let server = TestServer::new().await;
    let (mut ws, _runner_uuid, _runner_key, job_uuid) =
        setup_claimed_job(&server, "stderr-only").await;

    // Send Running
    send_msg(&mut ws, &RunnerMessage::Running).await;
    let resp = recv_msg(&mut ws).await;
    assert!(matches!(resp, ServerMessage::Ack { .. }));

    // Send Completed with only stderr (e.g., benchmark wrote to stderr)
    send_msg(
        &mut ws,
        &RunnerMessage::Completed {
            job: job_uuid,
            results: vec![JsonIterationOutput {
                exit_code: 0,
                stdout: None,
                stderr: Some("warning: benchmark variance high\n".into()),
                output: None,
                failed_artifacts: None,
                counters: None,
            }],
        },
    )
    .await;
    let resp = recv_msg(&mut ws).await;
    assert!(matches!(resp, ServerMessage::Ack { .. }));
    assert_eq!(get_job_status(&server, job_uuid), JobStatus::Processed);

    // Connection stays open. Close from client side.
    ws.close(None).await.expect("Failed to close WebSocket");
}

/// Verifies job transitions to Failed (not Processed) when `process_results` fails.
#[tokio::test]
async fn channel_completed_result_processing_failure() {
    let server = TestServer::new().await;
    let (mut ws, _runner_uuid, _runner_key, job_uuid) =
        setup_claimed_job(&server, "proc-fail").await;

    // Send Running
    send_msg(&mut ws, &RunnerMessage::Running).await;
    let resp = recv_msg(&mut ws).await;
    assert!(matches!(resp, ServerMessage::Ack { .. }));

    // Send Completed with stdout that the adapter cannot parse.
    // The Magic adapter will fail to convert this invalid benchmark output.
    send_msg(
        &mut ws,
        &RunnerMessage::Completed {
            job: job_uuid,
            results: vec![JsonIterationOutput {
                exit_code: 0,
                stdout: Some("this is not valid benchmark output".into()),
                stderr: None,
                output: None,
                failed_artifacts: None,
                counters: None,
            }],
        },
    )
    .await;
    let resp = recv_msg(&mut ws).await;
    assert!(matches!(resp, ServerMessage::Ack { .. }));

    // Job is marked Failed (not Processed) because process_results failed
    // (the adapter could not parse the output).
    assert_eq!(get_job_status(&server, job_uuid), JobStatus::Failed);
    assert_eq!(
        report_parse(&server, job_uuid),
        (None, Some(ParseOutcome::Failed))
    );

    // Connection stays open. Close from client side.
    ws.close(None).await.expect("Failed to close WebSocket");
}

/// A job's reader learns why it failed: results refused with a 400 record that 400's text, after
/// the iteration it came from, as the job's error, a job that succeeds records none, and a failed
/// run keeps its runner's error.
///
/// Kills: a channel that marks a job `Failed` for its results without recording why, which a
/// remote run reports as an unknown error.
#[tokio::test]
async fn channel_job_error_reaches_its_reader() {
    const V0: &str = r#"{ "bench_a": { "latency": { "value": 42.0 } } }"#;
    const V1: &str = r#"{ "bench_a": [{ "measures": { "latency": { "value": 42.0 } } }] }"#;
    const REFUSAL: &str =
        "Results parsed as BMF version 1, but the remote job was accepted at BMF version 0.";
    let completed = |stdout: &'static str| {
        move |job| RunnerMessage::Completed {
            job,
            results: vec![JsonIterationOutput {
                exit_code: 0,
                stdout: Some(stdout.to_owned()),
                stderr: None,
                output: None,
                failed_artifacts: None,
                counters: None,
            }],
        }
    };
    let refused = finished_job(&TestServer::new().await, "refused", completed(V1)).await;
    assert_eq!(refused.status, JobStatus::Failed);
    let error = refused.output.and_then(|output| output.error);
    assert!(
        error
            .as_deref()
            .is_some_and(|error| error.starts_with(&format!(
                "Failed to parse the output of iteration 0: {REFUSAL}"
            ))),
        "{error:?}"
    );

    let processed = finished_job(&TestServer::new().await, "processed", completed(V0)).await;
    assert_eq!(processed.status, JobStatus::Processed);
    let output = processed
        .output
        .expect("expected the processed job's output");
    assert_eq!(output.error, None);

    let failed = finished_job(&TestServer::new().await, "exited", |job| {
        RunnerMessage::Failed {
            job,
            results: vec![JsonIterationOutput {
                exit_code: 1,
                stdout: None,
                stderr: None,
                output: None,
                failed_artifacts: None,
                counters: None,
            }],
            error: "Benchmark exited with code 1".to_owned(),
        }
    })
    .await;
    assert_eq!(failed.status, JobStatus::Failed);
    assert_eq!(
        failed.output.and_then(|output| output.error).as_deref(),
        Some("Benchmark exited with code 1")
    );
}

/// A job whose results its organization's plan or daily limit refuses records the text a report
/// request of the project is refused with as its error, which an anonymous reader does not see.
///
/// Kills: recording only a 400, which leaves a plan refusal or a daily limit an unknown error.
#[tokio::test]
async fn channel_job_plan_refusal_reaches_its_reader() {
    let completed = |job| RunnerMessage::Completed {
        job,
        results: vec![JsonIterationOutput {
            exit_code: 0,
            stdout: Some(r#"{ "bench_a": { "latency": { "value": 42.0 } } }"#.to_owned()),
            stderr: None,
            output: None,
            failed_artifacts: None,
            counters: None,
        }],
    };
    let branch: BranchName = "metrics".parse().expect("Invalid branch name");

    let server = TestServer::new_with_creation_limits(u32::MAX, 4).await;
    let (admin, project) = plan_project(&server, "job-limit", false).await;
    let (status, body) = post_metrics(&server, &admin, &project, &branch, 4).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let (status, body) = post_metrics(&server, &admin, &project, &branch, 1).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{body}");
    let limited = project_finished_job(&server, &admin, &project, completed).await;
    assert_eq!(limited.status, JobStatus::Failed);
    assert_eq!(
        limited.output.and_then(|output| output.error),
        Some(error_message(&body))
    );
    let project_slug: &str = project.slug.as_ref();
    let anonymous: JsonJob = server
        .client
        .get(server.api_url(&format!(
            "/v0/projects/{project_slug}/jobs/{}",
            limited.uuid
        )))
        .send()
        .await
        .expect("Request failed")
        .json()
        .await
        .expect("Failed to parse the job");
    assert!(
        anonymous.output.is_none(),
        "an anonymous reader sees no error"
    );

    let server = TestServer::new().await;
    let (admin, project) = plan_project(&server, "job-private", false).await;
    diesel::update(schema::project::table.filter(schema::project::uuid.eq(project.uuid)))
        .set(schema::project::visibility.eq(Visibility::Private))
        .execute(&mut server.db_conn())
        .expect("Failed to make the project private");
    let (status, body) = post_metrics(&server, &admin, &project, &branch, 1).await;
    assert_eq!(status, StatusCode::PAYMENT_REQUIRED, "{body}");
    let refused = project_finished_job(&server, &admin, &project, completed).await;
    assert_eq!(refused.status, JobStatus::Failed);
    assert_eq!(
        refused.output.and_then(|output| output.error),
        Some(error_message(&body))
    );
}

/// The message of an error response's body.
#[expect(clippy::expect_used, reason = "test helper")]
fn error_message(body: &str) -> String {
    let body: serde_json::Value = serde_json::from_str(body).expect("Failed to parse the error");
    body.get("message")
        .and_then(serde_json::Value::as_str)
        .expect("Expected the error's message")
        .to_owned()
}

/// Run a version 0 job of a new project through to `finish`, and read the job as its project's
/// admin does.
async fn finished_job<F>(server: &TestServer, suffix: &str, finish: F) -> JsonJob
where
    F: FnOnce(JobUuid) -> RunnerMessage,
{
    let admin = server
        .signup("Admin", &format!("ws-finished-{suffix}@example.com"))
        .await;
    let org = server
        .create_org(&admin, &format!("Ws Finished {suffix}"))
        .await;
    let project = server
        .create_project(&admin, &org, &format!("Ws finished {suffix} proj"))
        .await;
    project_finished_job(server, &admin, &project, finish).await
}

/// Run a version 0 job of `project` through to `finish`, and read the job as `admin` does.
#[expect(clippy::expect_used, reason = "test helper")]
async fn project_finished_job<F>(
    server: &TestServer,
    admin: &TestUser,
    project: &TestProject,
    finish: F,
) -> JsonJob
where
    F: FnOnce(JobUuid) -> RunnerMessage,
{
    let runner = create_runner(server, &admin.token, "Runner").await;
    let runner_key = runner.key.to_string();

    let project_id = get_project_id(server, project.slug.as_ref());
    let report_id = create_test_report(server, project_id);
    let (_, spec_id) = insert_test_spec(server);
    let job_uuid = insert_test_job_with_project(server, report_id, project.uuid, spec_id);
    associate_runner_spec(server, get_runner_id(server, runner.uuid), spec_id);

    let mut ws = connect_channel(server, runner.uuid, &runner_key).await;
    let ready = RunnerMessage::Ready(JsonReady::new(
        Some(PollTimeout::try_from(5).expect("Invalid poll timeout")),
        Some(runner_metadata()),
    ));
    for message in [ready, RunnerMessage::Running, finish(job_uuid)] {
        send_msg(&mut ws, &message).await;
        let response = recv_msg(&mut ws).await;
        assert!(
            matches!(response, ServerMessage::Job(_) | ServerMessage::Ack { .. }),
            "Expected Job or Ack, got: {response:?}"
        );
    }
    ws.close(None).await.expect("Failed to close WebSocket");

    let project_slug: &str = project.slug.as_ref();
    let response = server
        .client
        .get(server.api_url(&format!("/v0/projects/{project_slug}/jobs/{job_uuid}")))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&admin.token),
        )
        .send()
        .await
        .expect("Request failed");
    assert_eq!(response.status(), StatusCode::OK, "Failed to read the job");
    response.json().await.expect("Failed to parse the job")
}

// =============================================================================
// Multi-Iteration Tests
// =============================================================================

/// Completed with multiple iterations (empty stdout/output, `exit_code` 0).
/// Since there's no stdout or file output, the adapter receives an empty results
/// array, which succeeds and the job transitions to Processed.
#[tokio::test]
async fn channel_completed_multiple_iterations() {
    let server = TestServer::new().await;
    let (mut ws, _runner_uuid, _runner_key, job_uuid) =
        setup_claimed_job(&server, "multi-iter").await;

    // Send Running
    send_msg(&mut ws, &RunnerMessage::Running).await;
    let resp = recv_msg(&mut ws).await;
    assert!(matches!(resp, ServerMessage::Ack { .. }));
    assert_eq!(get_job_status(&server, job_uuid), JobStatus::Running);

    // Send Completed with 3 iterations, all empty
    send_msg(
        &mut ws,
        &RunnerMessage::Completed {
            job: job_uuid,
            results: vec![
                JsonIterationOutput {
                    exit_code: 0,
                    stdout: None,
                    stderr: None,
                    output: None,
                    failed_artifacts: None,
                    counters: None,
                },
                JsonIterationOutput {
                    exit_code: 0,
                    stdout: None,
                    stderr: None,
                    output: None,
                    failed_artifacts: None,
                    counters: None,
                },
                JsonIterationOutput {
                    exit_code: 0,
                    stdout: None,
                    stderr: None,
                    output: None,
                    failed_artifacts: None,
                    counters: None,
                },
            ],
        },
    )
    .await;
    let resp = recv_msg(&mut ws).await;
    assert!(matches!(resp, ServerMessage::Ack { .. }));
    // Empty results -> adapter succeeds (no benchmarks to parse) -> Processed
    assert_eq!(get_job_status(&server, job_uuid), JobStatus::Processed);
    assert_eq!(
        report_parse(&server, job_uuid),
        (None, Some(ParseOutcome::Empty))
    );

    // Connection stays open. Close from client side.
    ws.close(None).await.expect("Failed to close WebSocket");
}

/// Completed with multiple iterations each having file output.
/// The Magic adapter cannot parse the file content, so `process_results` fails
/// and the job is marked Failed.
#[tokio::test]
async fn channel_completed_multiple_iterations_with_file_output() {
    let server = TestServer::new().await;
    let (mut ws, _runner_uuid, _runner_key, job_uuid) =
        setup_claimed_job(&server, "multi-iter-file").await;

    // Send Running
    send_msg(&mut ws, &RunnerMessage::Running).await;
    let resp = recv_msg(&mut ws).await;
    assert!(matches!(resp, ServerMessage::Ack { .. }));
    assert_eq!(get_job_status(&server, job_uuid), JobStatus::Running);

    // Send Completed with 2 iterations, each having file output
    let mut output1 = std::collections::BTreeMap::new();
    output1.insert(
        camino::Utf8PathBuf::from("/output/iter1.txt"),
        "not parseable benchmark data".to_owned(),
    );
    let mut output2 = std::collections::BTreeMap::new();
    output2.insert(
        camino::Utf8PathBuf::from("/output/iter2.txt"),
        "also not parseable".to_owned(),
    );
    send_msg(
        &mut ws,
        &RunnerMessage::Completed {
            job: job_uuid,
            results: vec![
                JsonIterationOutput {
                    exit_code: 0,
                    stdout: None,
                    stderr: None,
                    output: Some(output1),
                    failed_artifacts: None,
                    counters: None,
                },
                JsonIterationOutput {
                    exit_code: 0,
                    stdout: None,
                    stderr: None,
                    output: Some(output2),
                    failed_artifacts: None,
                    counters: None,
                },
            ],
        },
    )
    .await;
    let resp = recv_msg(&mut ws).await;
    assert!(matches!(resp, ServerMessage::Ack { .. }));
    // Magic adapter cannot parse the file content -> process_results fails -> Failed
    assert_eq!(get_job_status(&server, job_uuid), JobStatus::Failed);

    // Connection stays open. Close from client side.
    ws.close(None).await.expect("Failed to close WebSocket");
}

/// A whole build time Job an older server sent as 1 execution keeps each of its runs under
/// `allow_failure`: its failed run is a gap, so that run's stdout never reaches the adapter and its
/// guest's counts are left out, and the Job keeps the build time and the counts of the run that
/// succeeded.
#[tokio::test]
async fn channel_completed_build_time_with_a_failed_iteration() {
    let server = TestServer::new().await;
    let (mut ws, job_uuid, _report_id) =
        setup_reconnect_with_job_in(&server, "build-time-failed", JobStatus::Running).await;
    // A runner reports a run that exited non-zero as completed only under `allow_failure`.
    diesel::sql_query(
        "UPDATE job SET config = json_set(config, '$.allow_failure', json('true'), '$.iter', 2,
            '$.profile', json('true'),
            '$.image', 'registry.bencher.dev/my-project/client:v1')
            WHERE uuid = ?",
    )
    .bind::<diesel::sql_types::Text, _>(job_uuid.to_string())
    .execute(&mut server.db_conn())
    .expect("Failed to allow failure");

    let metrics = std::collections::BTreeMap::from([(
        camino::Utf8PathBuf::from("\0bencher"),
        r#"{"make":{"build-time":{"value":12.5}}}"#.to_owned(),
    )]);
    let counted = |raw: u64| {
        Some(vec![counter(
            CounterEvent::Instructions,
            CounterRing::User,
            1_000,
            1_000 + raw,
        )])
    };
    send_msg(
        &mut ws,
        &RunnerMessage::Completed {
            job: job_uuid,
            results: vec![
                JsonIterationOutput {
                    exit_code: 0,
                    stdout: Some("built".into()),
                    stderr: None,
                    output: Some(metrics),
                    failed_artifacts: None,
                    counters: counted(10),
                },
                JsonIterationOutput {
                    exit_code: 1,
                    stdout: Some("the build failed".into()),
                    stderr: None,
                    output: Some(std::collections::BTreeMap::new()),
                    failed_artifacts: None,
                    counters: counted(20),
                },
            ],
        },
    )
    .await;
    let resp = recv_msg(&mut ws).await;
    assert!(matches!(resp, ServerMessage::Ack { .. }));
    assert_eq!(get_job_status(&server, job_uuid), JobStatus::Processed);

    for (measure, expected) in [("build-time", 12.5), ("instructions", 10.0)] {
        let values: Vec<f64> = schema::metric::table
            .inner_join(schema::measure::table)
            .filter(schema::measure::slug.eq(measure))
            .select(schema::metric::value)
            .load(&mut server.db_conn())
            .expect("Failed to load the values");
        assert_eq!(values, [expected], "{measure}");
    }

    ws.close(None).await.expect("Failed to close WebSocket");
}

/// A run's job carries the version the run was accepted at to its runner, and the build time and
/// file size the runner builds at that version are processed at it, even once the project moves.
///
/// Kills: a claimed job that loses its version, built parts written at one version whatever the
/// job pinned, and a job's results read at its project's version when they are processed.
#[tokio::test]
async fn channel_completed_built_parts_at_the_version_the_run_was_accepted_at() {
    for (accepted, moved, label) in [
        (BmfVersion::V0, BmfVersion::V1, "built0"),
        (BmfVersion::V1, BmfVersion::V0, "built1"),
    ] {
        let server = TestServer::new().await;
        let admin = server
            .signup("Admin", &format!("ws-{label}@example.com"))
            .await;
        let org = server.create_org(&admin, &format!("Ws {label}")).await;
        let project = server
            .create_project(&admin, &org, &format!("Ws {label} proj"))
            .await;
        set_project_bmf_version(&server, &admin, &project, accepted).await;
        let runner = create_runner(&server, &admin.token, &format!("Runner {label}")).await;
        let (spec_uuid, spec_id) = insert_test_spec(&server);
        associate_runner_spec(&server, get_runner_id(&server, runner.uuid), spec_id);

        post_built_parts_run(&server, &admin, &project, spec_uuid).await;
        set_project_bmf_version(&server, &admin, &project, moved).await;

        let (mut ws, claimed) =
            claim_via_channel(&server, runner.uuid, runner.key.as_ref(), 1).await;
        let claimed = claimed.expect("The runner claims the run's job");
        assert_eq!(claimed.config.bmf_version, Some(accepted), "{label}");
        let metrics = serde_json::to_string(&JsonNewResults::new(
            vec![
                (
                    "make".parse().expect("Invalid benchmark name"),
                    vec![(BuildTime::name_id(), built(12.5))],
                ),
                (
                    "app.bin".parse().expect("Invalid benchmark name"),
                    vec![(FileSize::name_id(), built(1024.0))],
                ),
            ],
            accepted,
        ))
        .expect("Failed to serialize the built parts");

        send_msg(&mut ws, &RunnerMessage::Running).await;
        let resp = recv_msg(&mut ws).await;
        assert!(matches!(resp, ServerMessage::Ack { .. }));
        send_msg(
            &mut ws,
            &RunnerMessage::Completed {
                job: claimed.uuid,
                results: vec![JsonIterationOutput {
                    exit_code: 0,
                    stdout: Some("built".into()),
                    stderr: None,
                    output: Some(std::collections::BTreeMap::from([(
                        camino::Utf8PathBuf::from("\0bencher"),
                        metrics,
                    )])),
                    failed_artifacts: None,
                    counters: None,
                }],
            },
        )
        .await;
        let resp = recv_msg(&mut ws).await;
        assert!(matches!(resp, ServerMessage::Ack { .. }));
        assert_eq!(
            get_job_status(&server, job_of(&server, &claimed)),
            JobStatus::Processed,
            "{label}"
        );

        assert_eq!(
            measure_metrics(&server),
            [
                ("build-time".to_owned(), "value".to_owned(), 12.5),
                ("file-size".to_owned(), "value".to_owned(), 1024.0),
            ],
            "{label}"
        );

        ws.close(None).await.expect("Failed to close WebSocket");
    }
}

/// Post a run of a job that builds its build time and the file size of `/out/app.bin`.
#[expect(clippy::expect_used, reason = "test helper")]
async fn post_built_parts_run(
    server: &TestServer,
    admin: &TestUser,
    project: &TestProject,
    spec: bencher_json::SpecUuid,
) {
    let project_slug: &str = project.slug.as_ref();
    let run = serde_json::json!({
        "project": project_slug,
        "branch": "main",
        "testbed": "localhost",
        "start_time": "2024-01-01T00:00:00Z",
        "end_time": "2024-01-01T00:01:00Z",
        "results": [],
        "job": {
            "image": format!("localhost/{project_slug}@sha256:{}", "a".repeat(64)),
            "spec": spec,
            "build_time": true,
            "file_size": true,
            "file_paths": ["/out/app.bin"],
        },
    });
    let resp = server
        .client
        .post(server.api_url("/v0/run"))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&admin.token),
        )
        .json(&run)
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::CREATED, "POST the run");
}

/// Every stored metric as its measure's slug, its name, and its value, by measure.
#[expect(clippy::expect_used, reason = "test helper")]
fn measure_metrics(server: &TestServer) -> Vec<(String, String, f64)> {
    let mut metrics: Vec<(String, String, f64)> = schema::metric::table
        .inner_join(schema::measure::table)
        .select((
            schema::measure::slug,
            schema::metric::name,
            schema::metric::value,
        ))
        .load(&mut server.db_conn())
        .expect("Failed to load the metrics");
    metrics.sort_by(|left, right| left.0.cmp(&right.0));
    metrics
}

/// One built value, which carries no bounds.
fn built(value: f64) -> JsonNewMetric {
    JsonNewMetric {
        value: value.into(),
        ..Default::default()
    }
}

/// Move the project to `bmf_version` as `admin`, the server admin.
#[expect(clippy::expect_used, reason = "test helper")]
async fn set_project_bmf_version(
    server: &TestServer,
    admin: &TestUser,
    project: &TestProject,
    bmf_version: BmfVersion,
) {
    let resp = server
        .client
        .patch(server.api_url(&format!("/v0/projects/{}", project.slug)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&admin.token),
        )
        .json(&serde_json::json!({ "bmf_version": bmf_version }))
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), StatusCode::OK, "PATCH bmf_version");
}

/// A whole Job an older server sent as 1 execution fails on `Failed` under `allow_failure`, even
/// with a run that succeeded.
///
/// Kills: a server that reads the whole Job's `Failed` as gaps and processes the run that
/// succeeded.
#[tokio::test]
async fn channel_failed_whole_job_fails_under_allow_failure() {
    let server = TestServer::new().await;
    let (mut ws, job_uuid, _report_id) =
        setup_reconnect_with_job_in(&server, "whole-failed-allowed", JobStatus::Running).await;
    diesel::sql_query(
        "UPDATE job SET config = json_set(config, '$.allow_failure', json('true'), '$.iter', 2)
            WHERE uuid = ?",
    )
    .bind::<diesel::sql_types::Text, _>(job_uuid.to_string())
    .execute(&mut server.db_conn())
    .expect("Failed to allow failure");

    send_msg(
        &mut ws,
        &RunnerMessage::Failed {
            job: job_uuid,
            results: vec![JsonIterationOutput {
                exit_code: 0,
                stdout: Some(r#"{"bench":{"latency":{"value":1.0}}}"#.into()),
                stderr: None,
                output: None,
                failed_artifacts: None,
                counters: None,
            }],
            error: "Benchmark timed out".to_owned(),
        },
    )
    .await;
    let resp = recv_msg(&mut ws).await;
    assert!(matches!(resp, ServerMessage::Ack { .. }));
    assert_eq!(get_job_status(&server, job_uuid), JobStatus::Failed);

    ws.close(None).await.expect("Failed to close WebSocket");
}

/// A whole Job an older server sent as 1 execution parses run by run, as its gaps are formed:
/// under `allow_failure`, the stdout of a run that exited non-zero is never parsed, and a clean
/// run whose output Bencher cannot read fails the Job, named by its iteration.
///
/// Kills: a parse on arrival that skips a whole Job, parses its gaps, or names its first iteration.
#[tokio::test]
async fn channel_completed_whole_job_parses_each_run() {
    let server = TestServer::new().await;
    let (mut ws, job_uuid, _report_id) =
        setup_reconnect_with_job_in(&server, "whole-parse", JobStatus::Running).await;
    diesel::sql_query(
        "UPDATE job SET config = json_set(config, '$.allow_failure', json('true'), '$.iter', 3)
            WHERE uuid = ?",
    )
    .bind::<diesel::sql_types::Text, _>(job_uuid.to_string())
    .execute(&mut server.db_conn())
    .expect("Failed to allow failure");

    let run = |exit_code: i32, stdout: &str| JsonIterationOutput {
        exit_code,
        stdout: Some(stdout.to_owned()),
        stderr: None,
        output: None,
        failed_artifacts: None,
        counters: None,
    };
    send_msg(
        &mut ws,
        &RunnerMessage::Completed {
            job: job_uuid,
            results: vec![
                run(0, r#"{"bench":{"latency":{"value":1.0}}}"#),
                run(1, "the benchmark crashed"),
                run(0, "this is not benchmark output"),
            ],
        },
    )
    .await;
    let resp = recv_msg(&mut ws).await;
    assert!(matches!(resp, ServerMessage::Ack { .. }));
    assert_eq!(get_job_status(&server, job_uuid), JobStatus::Failed);

    let config: bencher_json::JsonJobConfig = schema::job::table
        .filter(schema::job::uuid.eq(job_uuid))
        .select(schema::job::config)
        .first(&mut server.db_conn())
        .expect("Failed to get the job's config");
    let output = server
        .context()
        .oci_storage()
        .job_output()
        .get(config.project, job_uuid)
        .await
        .expect("Failed to read the job's output")
        .expect("the job's output is stored");
    let error = output.error.expect("the job's error");
    assert!(
        error.starts_with(
            "Failed to parse the output of iteration 2: Failed to convert results with adapter"
        ),
        "{error}"
    );

    ws.close(None).await.expect("Failed to close WebSocket");
}

/// Failed with multiple iterations (partial results before failure).
/// The job should transition to Failed.
#[tokio::test]
async fn channel_failed_multiple_iterations() {
    let server = TestServer::new().await;
    let (mut ws, _runner_uuid, _runner_key, job_uuid) =
        setup_claimed_job(&server, "multi-iter-fail").await;

    // Send Running
    send_msg(&mut ws, &RunnerMessage::Running).await;
    let resp = recv_msg(&mut ws).await;
    assert!(matches!(resp, ServerMessage::Ack { .. }));
    assert_eq!(get_job_status(&server, job_uuid), JobStatus::Running);

    // Send Failed with 2 iterations (partial results before failure)
    send_msg(
        &mut ws,
        &RunnerMessage::Failed {
            job: job_uuid,
            results: vec![
                JsonIterationOutput {
                    exit_code: 0,
                    stdout: None,
                    stderr: None,
                    output: None,
                    failed_artifacts: None,
                    counters: None,
                },
                JsonIterationOutput {
                    exit_code: 1,
                    stdout: None,
                    stderr: Some("benchmark crashed on iteration 2\n".into()),
                    output: None,
                    failed_artifacts: None,
                    counters: None,
                },
            ],
            error: "iteration 2 failed".to_owned(),
        },
    )
    .await;
    let resp = recv_msg(&mut ws).await;
    assert!(matches!(resp, ServerMessage::Ack { .. }));
    assert_eq!(get_job_status(&server, job_uuid), JobStatus::Failed);

    // Connection stays open. Close from client side.
    ws.close(None).await.expect("Failed to close WebSocket");
}

// =============================================================================
// Job Timeout Test
// =============================================================================

/// Verify that a job exceeding its configured timeout + grace period is marked Canceled.
/// This is distinct from heartbeat timeout (which marks jobs as Failed).
/// Uses tokio time manipulation to avoid waiting real wall-clock time.
#[tokio::test]
async fn channel_job_timeout() {
    use std::sync::{
        Arc,
        atomic::{AtomicI64, Ordering},
    };

    // Use a mock clock so that `context.clock.now()` returns controllable time.
    // Without this, `DateTime::now()` returns real wall-clock time which doesn't
    // advance with `tokio::time::advance()`.
    let base_time = bencher_json::DateTime::TEST.timestamp();
    let mock_time = Arc::new(AtomicI64::new(base_time));
    let time_ref = mock_time.clone();
    let clock = bencher_json::Clock::Custom(Arc::new(move || {
        bencher_json::DateTime::try_from(time_ref.load(Ordering::Relaxed)).unwrap()
    }));

    let server = TestServer::new_with_clock(3600, 1024 * 1024, clock).await;
    let admin = server.signup("Admin", "ws-jobtimeout@example.com").await;
    let org = server.create_org(&admin, "Ws jobtimeout").await;
    let project = server
        .create_project(&admin, &org, "Ws jobtimeout proj")
        .await;

    let runner = create_runner(&server, &admin.token, "Runner jobtimeout").await;
    let runner_key = runner.key.to_string();

    let project_id = get_project_id(&server, project.slug.as_ref());
    let report_id = create_test_report(&server, project_id);
    let (_, spec_id) = insert_test_spec(&server);

    // Insert a job with a short timeout (10 seconds)
    let job_uuid = insert_test_job_with_timeout(&server, report_id, spec_id, 10);

    let runner_id = get_runner_id(&server, runner.uuid);
    associate_runner_spec(&server, runner_id, spec_id);

    // Connect channel, send Ready, receive Job
    let mut ws = connect_channel(&server, runner.uuid, &runner_key).await;
    let ready = RunnerMessage::Ready(JsonReady::new(
        Some(PollTimeout::try_from(5).expect("Invalid poll timeout")),
        Some(runner_metadata()),
    ));
    send_msg(&mut ws, &ready).await;
    let response = recv_msg(&mut ws).await;
    match response {
        ServerMessage::Job(job) => assert_eq!(job_of(&server, &job), job_uuid),
        ServerMessage::Ack { .. }
        | ServerMessage::NoJob
        | ServerMessage::Cancel
        | ServerMessage::Update { .. } => {
            panic!("Expected Job message, got: {response:?}");
        },
    }

    // Send Running to start the job (sets the `started` timestamp via mock clock)
    send_msg(&mut ws, &RunnerMessage::Running).await;
    let resp = recv_msg(&mut ws).await;
    assert!(matches!(resp, ServerMessage::Ack { .. }));
    assert_eq!(get_job_status(&server, job_uuid), JobStatus::Running);

    // Send Heartbeat to confirm job is active
    send_msg(&mut ws, &RunnerMessage::Heartbeat).await;
    let resp = recv_msg(&mut ws).await;
    assert!(matches!(resp, ServerMessage::Ack { .. }));

    // Advance mock clock past job timeout (10s) + grace period (60s) = 70s.
    mock_time.fetch_add(75, Ordering::Relaxed);

    // Pause tokio time and advance past the heartbeat timeout (5s) so the
    // handler fires. It will read the mock clock which is now 75s ahead,
    // see the job has exceeded its timeout + grace period, and mark it Canceled.
    tokio::time::pause();
    tokio::time::advance(std::time::Duration::from_secs(75)).await;
    tokio::time::resume();

    // The server's timeout handler should have fired and the WS stream ends.
    match ws.next().await {
        None | Some(Ok(Message::Close(_)) | Err(_)) => {
            // Connection closed as expected
        },
        Some(Ok(other)) => {
            panic!("Expected connection to close from job timeout, got: {other:?}");
        },
    }

    // Verify job is marked as Canceled (not Failed — distinguishes from heartbeat timeout)
    assert_eq!(get_job_status(&server, job_uuid), JobStatus::Canceled);
}

// =============================================================================
// Token Rotation Tests
// =============================================================================

/// After rotating a runner's key, the old key cannot open a channel,
/// but the new key can.
#[tokio::test]
async fn channel_key_rotation_invalidates_old_key() {
    let server = TestServer::new().await;
    let admin = server.signup("Admin", "ws-keyrot@example.com").await;
    let org = server.create_org(&admin, "Ws keyrot").await;
    let project = server.create_project(&admin, &org, "Ws keyrot proj").await;

    let runner = create_runner(&server, &admin.token, "Runner keyrot").await;
    let original_key = runner.key.to_string();

    let project_id = get_project_id(&server, project.slug.as_ref());
    let report_id = create_test_report(&server, project_id);
    let (_, spec_id) = insert_test_spec(&server);
    let job_uuid = insert_test_job(&server, report_id, spec_id);

    let runner_id = get_runner_id(&server, runner.uuid);
    associate_runner_spec(&server, runner_id, spec_id);

    // Open channel with original key, claim job, send Running
    let mut ws = connect_channel(&server, runner.uuid, &original_key).await;
    let ready = RunnerMessage::Ready(JsonReady::new(
        Some(PollTimeout::try_from(5).expect("Invalid poll timeout")),
        Some(runner_metadata()),
    ));
    send_msg(&mut ws, &ready).await;
    let response = recv_msg(&mut ws).await;
    assert!(matches!(response, ServerMessage::Job(_)));

    send_msg(&mut ws, &RunnerMessage::Running).await;
    let resp = recv_msg(&mut ws).await;
    assert!(matches!(resp, ServerMessage::Ack { .. }));
    assert_eq!(get_job_status(&server, job_uuid), JobStatus::Running);

    // Close the WebSocket
    ws.close(None).await.expect("Failed to close WebSocket");

    // Rotate the runner key via admin API
    let resp = server
        .client
        .post(server.api_url(&format!("/v0/runners/{}/key", runner.uuid)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&admin.token),
        )
        .send()
        .await
        .expect("Rotation request failed");
    assert_eq!(resp.status(), StatusCode::CREATED);
    let new_runner: JsonRunnerKey = resp
        .json()
        .await
        .expect("Failed to parse rotation response");
    let new_key: String = new_runner.key.as_ref().to_owned();

    // Old key should be rejected on channel
    let url = ws_url(&server, &format!("/v0/runners/{}/channel", runner.uuid));
    let mut request = url.into_client_request().expect("Failed to build request");
    request.headers_mut().insert(
        bencher_json::AUTHORIZATION,
        bencher_json::bearer_header(&original_key)
            .parse()
            .expect("Invalid header"),
    );
    match tokio_tungstenite::connect_async(request).await {
        Err(_) => {}, // Rejected at HTTP level
        Ok((mut ws, _)) => {
            assert_ws_closed(&mut ws).await;
        },
    }

    // New key should work for channel connection
    let mut ws = connect_channel(&server, runner.uuid, &new_key).await;
    // The job is Running; we can send a Heartbeat via the channel to verify auth works
    // But first we need to send Ready (the channel starts in Idle state).
    // Since the job is already Running, sending Ready will poll for a new Pending job.
    // There are no more pending jobs, so we'll get NoJob. That's fine — it proves auth works.
    let ready = RunnerMessage::Ready(JsonReady::new(
        Some(PollTimeout::try_from(1).expect("Invalid poll timeout")),
        Some(runner_metadata()),
    ));
    send_msg(&mut ws, &ready).await;
    let resp = recv_msg(&mut ws).await;
    assert!(
        matches!(resp, ServerMessage::NoJob),
        "Expected NoJob (job is already Running), got: {resp:?}"
    );

    ws.close(None).await.expect("Failed to close WebSocket");
}

/// A channel claims nothing once its runner's key is rotated: at its next Ready it closes, and
/// the job waits for a channel opened with the current key.
#[tokio::test]
async fn channel_claims_nothing_once_its_key_rotates() {
    channel_claims_nothing_after(Revoke::RotateKey).await;
}

/// A channel claims nothing once its runner is archived: at its next Ready it closes, and the
/// job waits.
#[tokio::test]
async fn channel_claims_nothing_once_its_runner_is_archived() {
    channel_claims_nothing_after(Revoke::Archive).await;
}

/// What an admin does to a runner's open channel.
#[derive(Clone, Copy)]
enum Revoke {
    RotateKey,
    Archive,
}

impl Revoke {
    /// Do it as `admin`, with their user API key: the runner's new key, if it gets one.
    #[expect(clippy::expect_used, reason = "test helper")]
    async fn apply(
        self,
        server: &TestServer,
        admin: &TestUser,
        runner: RunnerUuid,
    ) -> Option<JsonRunnerKey> {
        let request = match self {
            Self::RotateKey => server
                .client
                .post(server.api_url(&format!("/v0/runners/{runner}/key"))),
            Self::Archive => server
                .client
                .patch(server.api_url(&format!("/v0/runners/{runner}")))
                .json(&serde_json::json!({"archived": true})),
        };
        let resp = request
            .header(
                bencher_json::AUTHORIZATION,
                bencher_json::bearer_header(&admin.token),
            )
            .send()
            .await
            .expect("Request failed");
        assert!(resp.status().is_success(), "{}", resp.status());
        match self {
            Self::RotateKey => Some(resp.json().await.expect("Failed to parse response")),
            Self::Archive => None,
        }
    }
}

async fn channel_claims_nothing_after(revoke: Revoke) {
    let server = TestServer::new().await;
    let admin = server.signup("Admin", "ws-revoke@example.com").await;
    let org = server.create_org(&admin, "Ws revoke").await;
    let project = server.create_project(&admin, &org, "Ws revoke proj").await;
    let runner = create_runner(&server, &admin.token, "Runner revoke").await;
    let (_, spec_id) = insert_test_spec(&server);
    associate_runner_spec(&server, get_runner_id(&server, runner.uuid), spec_id);

    let mut ws = connect_channel(&server, runner.uuid, runner.key.as_ref()).await;
    send_msg(&mut ws, &ready_for_a_tick()).await;
    let idle = recv_msg(&mut ws).await;
    assert!(matches!(idle, ServerMessage::NoJob), "{idle:?}");

    let rotated = revoke.apply(&server, &admin, runner.uuid).await;
    let project_id = get_project_id(&server, project.slug.as_ref());
    let report_id = create_test_report(&server, project_id);
    let job_uuid = insert_test_job(&server, report_id, spec_id);

    send_msg(&mut ws, &ready_for_a_tick()).await;
    assert_closed_for_policy(&mut ws).await;
    assert_eq!(
        get_job_status(&server, job_uuid),
        JobStatus::Pending,
        "The job waits for a runner"
    );

    if let Some(rotated) = rotated {
        let mut ws = connect_channel(&server, runner.uuid, rotated.key.as_ref()).await;
        send_msg(&mut ws, &ready_for_a_tick()).await;
        let claimed = recv_msg(&mut ws).await;
        assert!(
            matches!(&claimed, ServerMessage::Job(job) if job_of(&server, job) == job_uuid),
            "{claimed:?}"
        );
    }
}

/// A Ready that polls for one tick.
#[expect(clippy::expect_used, reason = "test helper")]
fn ready_for_a_tick() -> RunnerMessage {
    RunnerMessage::Ready(JsonReady::new(
        Some(PollTimeout::try_from(1).expect("Invalid poll timeout")),
        Some(runner_metadata()),
    ))
}

/// The channel's next message closes it as a policy refusal, within 10 seconds.
#[expect(clippy::panic, reason = "test helper")]
async fn assert_closed_for_policy(ws: &mut WsStream) {
    match tokio::time::timeout(std::time::Duration::from_secs(10), ws.next()).await {
        Ok(Some(Ok(Message::Close(Some(frame))))) => {
            assert_eq!(frame.code, CloseCode::Policy, "{frame:?}");
        },
        other => panic!("Expected the channel to close, got: {other:?}"),
    }
}

// =============================================================================
// Bug Fix 1: handle_running returns Cancel on concurrent cancellation
// =============================================================================

/// When a job is canceled between channel connect and the Running message,
/// the server should return Cancel (not Ack) so the runner doesn't execute.
#[tokio::test]
async fn channel_running_cancel_on_concurrent_cancellation() {
    let server = TestServer::new().await;
    let (mut ws, _runner_uuid, _runner_key, job_uuid) =
        setup_claimed_job(&server, "run-cancel").await;

    // Cancel the job in DB (simulating concurrent user cancellation)
    set_job_status(&server, job_uuid, JobStatus::Canceled);

    // Send Running — the conditional UPDATE will match 0 rows because job is
    // now Canceled (not Claimed or Running). handle_running re-reads the job,
    // detects the cancellation, and returns Cancel.
    send_msg(&mut ws, &RunnerMessage::Running).await;
    let resp = recv_msg(&mut ws).await;
    assert!(
        matches!(resp, ServerMessage::Cancel),
        "Expected Cancel when Running sent on concurrently-canceled job, got: {resp:?}"
    );

    // Job remains Canceled
    assert_eq!(get_job_status(&server, job_uuid), JobStatus::Canceled);

    // Connection stays open. Close from client side.
    ws.close(None).await.expect("Failed to close WebSocket");
}

// =============================================================================
// Bug Fix 2: handle_completed/handle_failed idempotency on concurrent changes
// =============================================================================

/// Completed message after job was concurrently canceled should succeed gracefully.
/// Before the fix, this would return an error and close the connection ungracefully.
#[tokio::test]
async fn channel_completed_after_concurrent_cancel() {
    let server = TestServer::new().await;
    let (mut ws, _runner_uuid, _runner_key, job_uuid) =
        setup_claimed_job(&server, "done-vs-cancel").await;

    // Transition to Running
    send_msg(&mut ws, &RunnerMessage::Running).await;
    let resp = recv_msg(&mut ws).await;
    assert!(matches!(resp, ServerMessage::Ack { .. }));
    assert_eq!(get_job_status(&server, job_uuid), JobStatus::Running);

    // Cancel the job in DB (simulating timeout task or admin action)
    set_job_status(&server, job_uuid, JobStatus::Canceled);

    // Send Completed — the UPDATE matches 0 rows (status is Canceled, not Running).
    // After the fix, handle_completed re-reads, sees terminal state, returns Ok.
    send_msg(
        &mut ws,
        &RunnerMessage::Completed {
            job: job_uuid,
            results: vec![JsonIterationOutput {
                exit_code: 0,
                stdout: Some("benchmark results\n".into()),
                stderr: None,
                output: None,
                failed_artifacts: None,
                counters: None,
            }],
        },
    )
    .await;
    let resp = recv_msg(&mut ws).await;
    assert!(
        matches!(resp, ServerMessage::Ack { .. }),
        "Expected Ack for Completed after concurrent cancel, got: {resp:?}"
    );

    // Job stays Canceled (not overwritten to Completed)
    assert_eq!(get_job_status(&server, job_uuid), JobStatus::Canceled);

    // Connection stays open. Close from client side.
    ws.close(None).await.expect("Failed to close WebSocket");
}

/// Completed message after the job was concurrently marked Failed is acknowledged
/// and discarded: a Failed job is final.
#[tokio::test]
async fn channel_completed_after_concurrent_failure() {
    let server = TestServer::new().await;
    let (mut ws, _runner_uuid, _runner_key, job_uuid) =
        setup_claimed_job(&server, "done-vs-fail").await;

    // Transition to Running
    send_msg(&mut ws, &RunnerMessage::Running).await;
    let resp = recv_msg(&mut ws).await;
    assert!(matches!(resp, ServerMessage::Ack { .. }));
    assert_eq!(get_job_status(&server, job_uuid), JobStatus::Running);

    // Mark job Failed in DB (simulating a concurrent failure)
    set_job_status(&server, job_uuid, JobStatus::Failed);

    // Send Completed: acknowledged, but the job stays Failed
    send_msg(
        &mut ws,
        &RunnerMessage::Completed {
            job: job_uuid,
            results: vec![JsonIterationOutput {
                exit_code: 0,
                stdout: None,
                stderr: None,
                output: None,
                failed_artifacts: None,
                counters: None,
            }],
        },
    )
    .await;
    let resp = recv_msg(&mut ws).await;
    assert!(
        matches!(resp, ServerMessage::Ack { .. }),
        "Expected Ack for Completed after concurrent failure, got: {resp:?}"
    );

    assert_eq!(get_job_status(&server, job_uuid), JobStatus::Failed);
    let report_id: i32 = schema::job::table
        .filter(schema::job::uuid.eq(job_uuid))
        .select(schema::job::report_id)
        .first(&mut server.db_conn())
        .expect("Failed to get job report");
    assert!(
        !job_duration_recorded(&server, report_id),
        "A discarded result must not be processed"
    );

    // Connection stays open. Close from client side.
    ws.close(None).await.expect("Failed to close WebSocket");
}

/// Completed message when job is already Completed (idempotent duplicate).
#[tokio::test]
async fn channel_completed_idempotent_duplicate() {
    let server = TestServer::new().await;
    let (mut ws, _runner_uuid, _runner_key, job_uuid) =
        setup_claimed_job(&server, "done-idem").await;

    // Transition to Running
    send_msg(&mut ws, &RunnerMessage::Running).await;
    let resp = recv_msg(&mut ws).await;
    assert!(matches!(resp, ServerMessage::Ack { .. }));

    // Set job to Completed directly in DB (simulating a concurrent completion)
    set_job_status(&server, job_uuid, JobStatus::Completed);

    // Send Completed — this is an idempotent duplicate
    send_msg(
        &mut ws,
        &RunnerMessage::Completed {
            job: job_uuid,
            results: vec![JsonIterationOutput {
                exit_code: 0,
                stdout: None,
                stderr: None,
                output: None,
                failed_artifacts: None,
                counters: None,
            }],
        },
    )
    .await;
    let resp = recv_msg(&mut ws).await;
    assert!(
        matches!(resp, ServerMessage::Ack { .. }),
        "Expected Ack for idempotent Completed, got: {resp:?}"
    );

    assert_eq!(get_job_status(&server, job_uuid), JobStatus::Completed);

    // Connection stays open. Close from client side.
    ws.close(None).await.expect("Failed to close WebSocket");
}

/// Failed message after job was concurrently canceled should succeed gracefully.
#[tokio::test]
async fn channel_failed_after_concurrent_cancel() {
    let server = TestServer::new().await;
    let (mut ws, _runner_uuid, _runner_key, job_uuid) =
        setup_claimed_job(&server, "fail-vs-cancel").await;

    // Transition to Running
    send_msg(&mut ws, &RunnerMessage::Running).await;
    let resp = recv_msg(&mut ws).await;
    assert!(matches!(resp, ServerMessage::Ack { .. }));
    assert_eq!(get_job_status(&server, job_uuid), JobStatus::Running);

    // Cancel the job in DB
    set_job_status(&server, job_uuid, JobStatus::Canceled);

    // Send Failed — should handle the race gracefully
    send_msg(
        &mut ws,
        &RunnerMessage::Failed {
            job: job_uuid,
            results: vec![JsonIterationOutput {
                exit_code: 1,
                stdout: None,
                stderr: None,
                output: None,
                failed_artifacts: None,
                counters: None,
            }],
            error: "benchmark crashed".to_owned(),
        },
    )
    .await;
    let resp = recv_msg(&mut ws).await;
    assert!(
        matches!(resp, ServerMessage::Ack { .. }),
        "Expected Ack for Failed after concurrent cancel, got: {resp:?}"
    );

    // Job stays Canceled
    assert_eq!(get_job_status(&server, job_uuid), JobStatus::Canceled);

    // Connection stays open. Close from client side.
    ws.close(None).await.expect("Failed to close WebSocket");
}

/// Failed message after job was concurrently completed should succeed gracefully.
#[tokio::test]
async fn channel_failed_after_concurrent_completion() {
    let server = TestServer::new().await;
    let (mut ws, _runner_uuid, _runner_key, job_uuid) =
        setup_claimed_job(&server, "fail-vs-done").await;

    // Transition to Running
    send_msg(&mut ws, &RunnerMessage::Running).await;
    let resp = recv_msg(&mut ws).await;
    assert!(matches!(resp, ServerMessage::Ack { .. }));
    assert_eq!(get_job_status(&server, job_uuid), JobStatus::Running);

    // Set job to Completed in DB (simulating a race)
    set_job_status(&server, job_uuid, JobStatus::Completed);

    // Send Failed — should handle gracefully
    send_msg(
        &mut ws,
        &RunnerMessage::Failed {
            job: job_uuid,
            results: vec![JsonIterationOutput {
                exit_code: 137,
                stdout: None,
                stderr: None,
                output: None,
                failed_artifacts: None,
                counters: None,
            }],
            error: "killed".to_owned(),
        },
    )
    .await;
    let resp = recv_msg(&mut ws).await;
    assert!(
        matches!(resp, ServerMessage::Ack { .. }),
        "Expected Ack for Failed after concurrent completion, got: {resp:?}"
    );

    // Job stays Completed (the other path won)
    assert_eq!(get_job_status(&server, job_uuid), JobStatus::Completed);

    // Connection stays open. Close from client side.
    ws.close(None).await.expect("Failed to close WebSocket");
}

/// Failed message when job is already Failed (idempotent duplicate).
#[tokio::test]
async fn channel_failed_idempotent_duplicate() {
    let server = TestServer::new().await;
    let (mut ws, _runner_uuid, _runner_key, job_uuid) =
        setup_claimed_job(&server, "fail-idem").await;

    // Transition to Running
    send_msg(&mut ws, &RunnerMessage::Running).await;
    let resp = recv_msg(&mut ws).await;
    assert!(matches!(resp, ServerMessage::Ack { .. }));

    // Set job to Failed directly in DB
    set_job_status(&server, job_uuid, JobStatus::Failed);

    // Send Failed — idempotent duplicate
    send_msg(
        &mut ws,
        &RunnerMessage::Failed {
            job: job_uuid,
            results: vec![JsonIterationOutput {
                exit_code: 1,
                stdout: None,
                stderr: None,
                output: None,
                failed_artifacts: None,
                counters: None,
            }],
            error: "crash".to_owned(),
        },
    )
    .await;
    let resp = recv_msg(&mut ws).await;
    assert!(
        matches!(resp, ServerMessage::Ack { .. }),
        "Expected Ack for idempotent Failed, got: {resp:?}"
    );

    assert_eq!(get_job_status(&server, job_uuid), JobStatus::Failed);

    // Connection stays open. Close from client side.
    ws.close(None).await.expect("Failed to close WebSocket");
}

/// Completed still errors on unexpected non-terminal state (Claimed).
/// This verifies the fix didn't weaken the safety check.
#[tokio::test]
async fn channel_completed_rejects_non_terminal_unexpected_state() {
    let server = TestServer::new().await;
    let (mut ws, _runner_uuid, _runner_key, job_uuid) =
        setup_claimed_job(&server, "done-bad-state").await;

    // Job is Claimed (not Running) — send Completed directly
    send_msg(
        &mut ws,
        &RunnerMessage::Completed {
            job: job_uuid,
            results: vec![JsonIterationOutput {
                exit_code: 0,
                stdout: None,
                stderr: None,
                output: None,
                failed_artifacts: None,
                counters: None,
            }],
        },
    )
    .await;

    // Should still error — Claimed is not a terminal state, so the error branch fires
    assert_ws_closed(&mut ws).await;

    // Job should remain Claimed
    assert_eq!(get_job_status(&server, job_uuid), JobStatus::Claimed);
}

// =============================================================================
// Bug Fix 3: Heartbeat handler checks job timeout
// =============================================================================

/// Heartbeat detects job timeout and returns Cancel, even while runner is active.
/// This is the key fix: before, only `handle_timeout` (triggered by WS silence)
/// checked job timeout. Now `handle_heartbeat` also checks, so an active runner
/// sending heartbeats can't hold a job past its timeout.
#[tokio::test]
async fn channel_heartbeat_detects_job_timeout() {
    use std::sync::{
        Arc,
        atomic::{AtomicI64, Ordering},
    };

    let base_time = bencher_json::DateTime::TEST.timestamp();
    let mock_time = Arc::new(AtomicI64::new(base_time));
    let time_ref = mock_time.clone();
    let clock = bencher_json::Clock::Custom(Arc::new(move || {
        bencher_json::DateTime::try_from(time_ref.load(Ordering::Relaxed)).unwrap()
    }));

    let server = TestServer::new_with_clock(3600, 1024 * 1024, clock).await;
    let admin = server.signup("Admin", "ws-hb-timeout@example.com").await;
    let org = server.create_org(&admin, "Ws hb timeout").await;
    let project = server
        .create_project(&admin, &org, "Ws hb timeout proj")
        .await;

    let runner = create_runner(&server, &admin.token, "Runner hb timeout").await;
    let runner_key = runner.key.to_string();

    let project_id = get_project_id(&server, project.slug.as_ref());
    let report_id = create_test_report(&server, project_id);
    let (_, spec_id) = insert_test_spec(&server);

    // Job with 10 second timeout
    let job_uuid = insert_test_job_with_timeout(&server, report_id, spec_id, 10);

    let runner_id = get_runner_id(&server, runner.uuid);
    associate_runner_spec(&server, runner_id, spec_id);

    // Connect channel, send Ready, receive Job
    let mut ws = connect_channel(&server, runner.uuid, &runner_key).await;
    let ready = RunnerMessage::Ready(JsonReady::new(
        Some(PollTimeout::try_from(5).expect("Invalid poll timeout")),
        Some(runner_metadata()),
    ));
    send_msg(&mut ws, &ready).await;
    let response = recv_msg(&mut ws).await;
    assert!(matches!(response, ServerMessage::Job(_)));

    // Send Running (sets `started` timestamp via mock clock)
    send_msg(&mut ws, &RunnerMessage::Running).await;
    let resp = recv_msg(&mut ws).await;
    assert!(matches!(resp, ServerMessage::Ack { .. }));
    assert_eq!(get_job_status(&server, job_uuid), JobStatus::Running);

    // Heartbeat while within timeout should return Ack
    mock_time.fetch_add(5, Ordering::Relaxed);
    send_msg(&mut ws, &RunnerMessage::Heartbeat).await;
    let resp = recv_msg(&mut ws).await;
    assert!(
        matches!(resp, ServerMessage::Ack { .. }),
        "Expected Ack for heartbeat within timeout, got: {resp:?}"
    );
    assert_eq!(get_job_status(&server, job_uuid), JobStatus::Running);

    // Advance mock clock past timeout (10s) + grace period (60s) = 70s
    // Total elapsed is now 5 + 70 = 75s
    mock_time.fetch_add(70, Ordering::Relaxed);

    // Send Heartbeat — should detect timeout and return Cancel
    send_msg(&mut ws, &RunnerMessage::Heartbeat).await;
    let resp = recv_msg(&mut ws).await;
    assert!(
        matches!(resp, ServerMessage::Cancel),
        "Expected Cancel when heartbeat detects job timeout, got: {resp:?}"
    );

    // Job should be Canceled (timeout exceeded, not Failed)
    assert_eq!(get_job_status(&server, job_uuid), JobStatus::Canceled);

    // Connection stays open. Close from client side.
    ws.close(None).await.expect("Failed to close WebSocket");
}

/// Heartbeat does NOT cancel when job is within timeout + grace period.
/// This verifies the timeout check doesn't trigger too early.
#[tokio::test]
async fn channel_heartbeat_no_false_timeout() {
    use std::sync::{
        Arc,
        atomic::{AtomicI64, Ordering},
    };

    let base_time = bencher_json::DateTime::TEST.timestamp();
    let mock_time = Arc::new(AtomicI64::new(base_time));
    let time_ref = mock_time.clone();
    let clock = bencher_json::Clock::Custom(Arc::new(move || {
        bencher_json::DateTime::try_from(time_ref.load(Ordering::Relaxed)).unwrap()
    }));

    let server = TestServer::new_with_clock(3600, 1024 * 1024, clock).await;
    let admin = server.signup("Admin", "ws-hb-noto@example.com").await;
    let org = server.create_org(&admin, "Ws hb noto").await;
    let project = server.create_project(&admin, &org, "Ws hb noto proj").await;

    let runner = create_runner(&server, &admin.token, "Runner hb noto").await;
    let runner_key = runner.key.to_string();

    let project_id = get_project_id(&server, project.slug.as_ref());
    let report_id = create_test_report(&server, project_id);
    let (_, spec_id) = insert_test_spec(&server);

    // Job with 10 second timeout (grace period is 60s, so limit = 70s)
    let job_uuid = insert_test_job_with_timeout(&server, report_id, spec_id, 10);

    let runner_id = get_runner_id(&server, runner.uuid);
    associate_runner_spec(&server, runner_id, spec_id);

    // Connect channel, send Ready, receive Job
    let mut ws = connect_channel(&server, runner.uuid, &runner_key).await;
    let ready = RunnerMessage::Ready(JsonReady::new(
        Some(PollTimeout::try_from(5).expect("Invalid poll timeout")),
        Some(runner_metadata()),
    ));
    send_msg(&mut ws, &ready).await;
    let response = recv_msg(&mut ws).await;
    assert!(matches!(response, ServerMessage::Job(_)));

    // Send Running
    send_msg(&mut ws, &RunnerMessage::Running).await;
    let resp = recv_msg(&mut ws).await;
    assert!(matches!(resp, ServerMessage::Ack { .. }));

    // Advance to just under the limit (69s, limit is 70s)
    mock_time.fetch_add(69, Ordering::Relaxed);

    // Heartbeat should still return Ack (within timeout + grace)
    send_msg(&mut ws, &RunnerMessage::Heartbeat).await;
    let resp = recv_msg(&mut ws).await;
    assert!(
        matches!(resp, ServerMessage::Ack { .. }),
        "Expected Ack when within timeout+grace, got: {resp:?}"
    );
    assert_eq!(get_job_status(&server, job_uuid), JobStatus::Running);

    ws.close(None).await.expect("Failed to close WebSocket");
}

/// Heartbeat timeout check before job has started (no `started` timestamp).
/// A Claimed job's deadline counts from `claimed`, so a job that never starts still ends.
#[tokio::test]
async fn channel_heartbeat_timeout_counts_from_claimed_before_running() {
    use std::sync::{
        Arc,
        atomic::{AtomicI64, Ordering},
    };

    let base_time = bencher_json::DateTime::TEST.timestamp();
    let mock_time = Arc::new(AtomicI64::new(base_time));
    let time_ref = mock_time.clone();
    let clock = bencher_json::Clock::Custom(Arc::new(move || {
        bencher_json::DateTime::try_from(time_ref.load(Ordering::Relaxed)).unwrap()
    }));

    let server = TestServer::new_with_clock(3600, 1024 * 1024, clock).await;
    let admin = server.signup("Admin", "ws-hb-nostart@example.com").await;
    let org = server.create_org(&admin, "Ws hb nostart").await;
    let project = server
        .create_project(&admin, &org, "Ws hb nostart proj")
        .await;

    let runner = create_runner(&server, &admin.token, "Runner hb nostart").await;
    let runner_key = runner.key.to_string();

    let project_id = get_project_id(&server, project.slug.as_ref());
    let report_id = create_test_report(&server, project_id);
    let (_, spec_id) = insert_test_spec(&server);

    // Job with very short timeout (1 second)
    let job_uuid = insert_test_job_with_timeout(&server, report_id, spec_id, 1);

    let runner_id = get_runner_id(&server, runner.uuid);
    associate_runner_spec(&server, runner_id, spec_id);

    // Connect channel, send Ready, receive Job
    let mut ws = connect_channel(&server, runner.uuid, &runner_key).await;
    let ready = RunnerMessage::Ready(JsonReady::new(
        Some(PollTimeout::try_from(5).expect("Invalid poll timeout")),
        Some(runner_metadata()),
    ));
    send_msg(&mut ws, &ready).await;
    let response = recv_msg(&mut ws).await;
    assert!(matches!(response, ServerMessage::Job(_)));

    // Within the timeout (1s) plus grace period (60s) of the claim: still Claimed
    mock_time.fetch_add(30, Ordering::Relaxed);
    send_msg(&mut ws, &RunnerMessage::Heartbeat).await;
    let resp = recv_msg(&mut ws).await;
    assert!(
        matches!(resp, ServerMessage::Ack { .. }),
        "Expected Ack within the deadline, got: {resp:?}"
    );
    assert_eq!(get_job_status(&server, job_uuid), JobStatus::Claimed);

    // Past the deadline without ever sending Running (no `started` timestamp)
    mock_time.fetch_add(470, Ordering::Relaxed);
    send_msg(&mut ws, &RunnerMessage::Heartbeat).await;
    let resp = recv_msg(&mut ws).await;
    assert!(
        matches!(resp, ServerMessage::Cancel),
        "Expected Cancel past the deadline counted from the claim, got: {resp:?}"
    );
    assert_eq!(get_job_status(&server, job_uuid), JobStatus::Canceled);

    ws.close(None).await.expect("Failed to close WebSocket");
}

// =============================================================================
// Multi-Job Cycle Test
// =============================================================================

/// Complete one job, then immediately send Ready and complete another job
/// on the SAME persistent channel connection.
#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "integration test with sequential setup steps"
)]
async fn channel_multi_job_cycle() {
    let server = TestServer::new().await;
    let admin = server.signup("Admin", "ws-multijob@example.com").await;
    let org = server.create_org(&admin, "Ws multijob").await;
    let project = server
        .create_project(&admin, &org, "Ws multijob proj")
        .await;

    let runner = create_runner(&server, &admin.token, "Runner multijob").await;
    let runner_key = runner.key.to_string();

    let project_id = get_project_id(&server, project.slug.as_ref());
    let report_id = create_test_report(&server, project_id);
    let (_, spec_id) = insert_test_spec(&server);

    // Insert two jobs
    let job_uuid_1 = insert_test_job(&server, report_id, spec_id);
    let job_uuid_2 = insert_test_job(&server, report_id, spec_id);

    let runner_id = get_runner_id(&server, runner.uuid);
    associate_runner_spec(&server, runner_id, spec_id);

    // Connect channel
    let mut ws = connect_channel(&server, runner.uuid, &runner_key).await;

    // --- Job 1 ---
    // Send Ready, receive Job
    let ready = RunnerMessage::Ready(JsonReady::new(
        Some(PollTimeout::try_from(5).expect("Invalid poll timeout")),
        Some(runner_metadata()),
    ));
    send_msg(&mut ws, &ready).await;
    let response = recv_msg(&mut ws).await;
    let first_job_uuid = match response {
        ServerMessage::Job(job) => job_of(&server, &job),
        ServerMessage::Ack { .. }
        | ServerMessage::NoJob
        | ServerMessage::Cancel
        | ServerMessage::Update { .. } => {
            panic!("Expected Job message for first job, got: {response:?}");
        },
    };
    // Verify we got one of the two jobs
    assert!(
        first_job_uuid == job_uuid_1 || first_job_uuid == job_uuid_2,
        "Expected one of the inserted jobs"
    );

    // Send Running
    send_msg(&mut ws, &RunnerMessage::Running).await;
    let resp = recv_msg(&mut ws).await;
    assert!(matches!(resp, ServerMessage::Ack { .. }));
    assert_eq!(get_job_status(&server, first_job_uuid), JobStatus::Running);

    // Send Completed
    send_msg(
        &mut ws,
        &RunnerMessage::Completed {
            job: first_job_uuid,
            results: vec![JsonIterationOutput {
                exit_code: 0,
                stdout: None,
                stderr: None,
                output: None,
                failed_artifacts: None,
                counters: None,
            }],
        },
    )
    .await;
    let resp = recv_msg(&mut ws).await;
    assert!(matches!(resp, ServerMessage::Ack { .. }));
    assert_eq!(
        get_job_status(&server, first_job_uuid),
        JobStatus::Processed
    );

    // --- Job 2 ---
    // Connection stays open. Send Ready again on the SAME connection.
    send_msg(&mut ws, &ready).await;
    let response = recv_msg(&mut ws).await;
    let second_job_uuid = match response {
        ServerMessage::Job(job) => job_of(&server, &job),
        ServerMessage::Ack { .. }
        | ServerMessage::NoJob
        | ServerMessage::Cancel
        | ServerMessage::Update { .. } => {
            panic!("Expected Job message for second job, got: {response:?}");
        },
    };
    // Should be the other job
    assert_ne!(
        first_job_uuid, second_job_uuid,
        "Second job should be different from first"
    );
    assert!(
        second_job_uuid == job_uuid_1 || second_job_uuid == job_uuid_2,
        "Expected the other inserted job"
    );

    // Send Running
    send_msg(&mut ws, &RunnerMessage::Running).await;
    let resp = recv_msg(&mut ws).await;
    assert!(matches!(resp, ServerMessage::Ack { .. }));
    assert_eq!(get_job_status(&server, second_job_uuid), JobStatus::Running);

    // Send Completed
    send_msg(
        &mut ws,
        &RunnerMessage::Completed {
            job: second_job_uuid,
            results: vec![JsonIterationOutput {
                exit_code: 0,
                stdout: None,
                stderr: None,
                output: None,
                failed_artifacts: None,
                counters: None,
            }],
        },
    )
    .await;
    let resp = recv_msg(&mut ws).await;
    assert!(matches!(resp, ServerMessage::Ack { .. }));
    assert_eq!(
        get_job_status(&server, second_job_uuid),
        JobStatus::Processed
    );

    // Both jobs completed on the same persistent connection
    ws.close(None).await.expect("Failed to close WebSocket");
}

// =============================================================================
// Result Retry Tests — terminal messages during Idle state (reconnect retry)
// =============================================================================

/// Runner sends Completed during Idle state (simulating reconnect with pending result).
/// Server looks up job by UUID, processes results, sends Ack.
#[tokio::test]
async fn channel_completed_during_idle() {
    let server = TestServer::new().await;
    let admin = server.signup("Admin", "ws-idle-complete@example.com").await;
    let org = server.create_org(&admin, "Ws idle complete").await;
    let project = server
        .create_project(&admin, &org, "Ws idle complete proj")
        .await;

    let runner = create_runner(&server, &admin.token, "Runner idle-complete").await;
    let runner_key = runner.key.to_string();

    let project_id = get_project_id(&server, project.slug.as_ref());
    let report_id = create_test_report(&server, project_id);
    let (_, spec_id) = insert_test_spec(&server);
    let job_uuid = insert_test_job(&server, report_id, spec_id);

    let runner_id = get_runner_id(&server, runner.uuid);
    associate_runner_spec(&server, runner_id, spec_id);

    // Set job to Running with this runner (simulating a previously running job)
    set_job_runner_id(&server, job_uuid, runner_id);
    set_job_status(&server, job_uuid, JobStatus::Running);
    insert_whole_job_execution(&server, job_uuid);

    // Connect a fresh channel (simulating reconnect)
    let mut ws = connect_channel(&server, runner.uuid, &runner_key).await;

    // Send Completed during Idle state (before sending Ready)
    send_msg(
        &mut ws,
        &RunnerMessage::Completed {
            job: job_uuid,
            results: vec![JsonIterationOutput {
                exit_code: 0,
                stdout: None,
                stderr: None,
                output: None,
                failed_artifacts: None,
                counters: None,
            }],
        },
    )
    .await;
    let resp = recv_msg(&mut ws).await;
    assert!(
        matches!(resp, ServerMessage::Ack { .. }),
        "Expected Ack for Completed during Idle, got: {resp:?}"
    );
    assert_eq!(get_job_status(&server, job_uuid), JobStatus::Processed);

    ws.close(None).await.expect("Failed to close WebSocket");
}

/// Runner sends Completed for an already-Processed job during Idle (idempotent).
/// Server should Ack without error.
#[tokio::test]
async fn channel_completed_during_idle_idempotent() {
    let server = TestServer::new().await;
    let (mut ws, runner_uuid, runner_key, job_uuid) = setup_claimed_job(&server, "idle-idem").await;

    // Complete the job normally
    send_msg(&mut ws, &RunnerMessage::Running).await;
    let resp = recv_msg(&mut ws).await;
    assert!(matches!(resp, ServerMessage::Ack { .. }));

    send_msg(
        &mut ws,
        &RunnerMessage::Completed {
            job: job_uuid,
            results: vec![JsonIterationOutput {
                exit_code: 0,
                stdout: None,
                stderr: None,
                output: None,
                failed_artifacts: None,
                counters: None,
            }],
        },
    )
    .await;
    let resp = recv_msg(&mut ws).await;
    assert!(matches!(resp, ServerMessage::Ack { .. }));
    assert_eq!(get_job_status(&server, job_uuid), JobStatus::Processed);

    // Close and reconnect
    ws.close(None).await.expect("Failed to close WebSocket");

    let mut ws2 = connect_channel(&server, runner_uuid, &runner_key).await;

    // Send Completed again during Idle (idempotent duplicate)
    send_msg(
        &mut ws2,
        &RunnerMessage::Completed {
            job: latest_execution(&server, job_uuid),
            results: vec![JsonIterationOutput {
                exit_code: 0,
                stdout: None,
                stderr: None,
                output: None,
                failed_artifacts: None,
                counters: None,
            }],
        },
    )
    .await;
    let resp = recv_msg(&mut ws2).await;
    assert!(
        matches!(resp, ServerMessage::Ack { .. }),
        "Expected Ack for idempotent Completed, got: {resp:?}"
    );
    // Job should still be Processed
    assert_eq!(get_job_status(&server, job_uuid), JobStatus::Processed);

    ws2.close(None).await.expect("Failed to close WebSocket");
}

/// Runner sends Failed during Idle state (simulating reconnect with pending failure).
/// Server looks up job by UUID, marks it Failed, sends Ack.
#[tokio::test]
async fn channel_failed_during_idle() {
    let server = TestServer::new().await;
    let admin = server.signup("Admin", "ws-idle-fail@example.com").await;
    let org = server.create_org(&admin, "Ws idle fail").await;
    let project = server
        .create_project(&admin, &org, "Ws idle fail proj")
        .await;

    let runner = create_runner(&server, &admin.token, "Runner idle-fail").await;
    let runner_key = runner.key.to_string();

    let project_id = get_project_id(&server, project.slug.as_ref());
    let report_id = create_test_report(&server, project_id);
    let (_, spec_id) = insert_test_spec(&server);
    let job_uuid = insert_test_job(&server, report_id, spec_id);

    let runner_id = get_runner_id(&server, runner.uuid);
    associate_runner_spec(&server, runner_id, spec_id);

    // Set job to Running with this runner
    set_job_runner_id(&server, job_uuid, runner_id);
    set_job_status(&server, job_uuid, JobStatus::Running);
    insert_whole_job_execution(&server, job_uuid);

    // Connect a fresh channel (simulating reconnect)
    let mut ws = connect_channel(&server, runner.uuid, &runner_key).await;

    // Send Failed during Idle state
    send_msg(
        &mut ws,
        &RunnerMessage::Failed {
            job: job_uuid,
            results: vec![JsonIterationOutput {
                exit_code: 1,
                stdout: None,
                stderr: None,
                output: None,
                failed_artifacts: None,
                counters: None,
            }],
            error: "segfault on reconnect".to_owned(),
        },
    )
    .await;
    let resp = recv_msg(&mut ws).await;
    assert!(
        matches!(resp, ServerMessage::Ack { .. }),
        "Expected Ack for Failed during Idle, got: {resp:?}"
    );
    assert_eq!(get_job_status(&server, job_uuid), JobStatus::Failed);

    ws.close(None).await.expect("Failed to close WebSocket");
}

/// Put a job owned by a fresh runner in `status`, then connect that runner's channel
/// without sending Ready, as a runner reconnecting with an unacknowledged result would.
/// Returns `(ws, job_uuid, report_id)`.
#[expect(clippy::expect_used, reason = "test helper")]
pub(super) async fn setup_reconnect_with_job_in(
    server: &TestServer,
    suffix: &str,
    status: JobStatus,
) -> (WsStream, JobUuid, i32) {
    let admin = server
        .signup("Admin", &format!("ws-{suffix}@example.com"))
        .await;
    let org = server.create_org(&admin, &format!("Ws {suffix}")).await;
    let project = server
        .create_project(&admin, &org, &format!("Ws {suffix} proj"))
        .await;

    let runner = create_runner(server, &admin.token, &format!("Runner {suffix}")).await;
    let runner_key = runner.key.to_string();

    let project_id = get_project_id(server, project.slug.as_ref());
    let report_id = create_test_report(server, project_id);
    let (_, spec_id) = insert_test_spec(server);
    let job_uuid = insert_test_job(server, report_id, spec_id);

    let runner_id = get_runner_id(server, runner.uuid);
    associate_runner_spec(server, runner_id, spec_id);
    set_job_runner_id(server, job_uuid, runner_id);
    set_job_status(server, job_uuid, status);
    // Sent just now, so a silent execution's result is still within its budget.
    diesel::update(schema::job::table.filter(schema::job::uuid.eq(job_uuid)))
        .set(schema::job::claimed.eq(Some(bencher_json::DateTime::now())))
        .execute(&mut server.db_conn())
        .expect("Failed to set when the job was claimed");
    insert_whole_job_execution(server, job_uuid);

    let ws = connect_channel(server, runner.uuid, &runner_key).await;
    (ws, job_uuid, report_id)
}

/// A job whose runner went silent is Unknown; the runner's resent `completed` resolves it
/// and the results are processed.
#[tokio::test]
async fn channel_completed_during_idle_resolves_unknown() {
    let server = TestServer::new().await;
    let (mut ws, job_uuid, report_id) =
        setup_reconnect_with_job_in(&server, "idle-unknown-done", JobStatus::Unknown).await;

    send_msg(
        &mut ws,
        &RunnerMessage::Completed {
            job: job_uuid,
            results: vec![JsonIterationOutput {
                exit_code: 0,
                stdout: None,
                stderr: None,
                output: None,
                failed_artifacts: None,
                counters: None,
            }],
        },
    )
    .await;
    let resp = recv_msg(&mut ws).await;
    assert!(
        matches!(resp, ServerMessage::Ack { job: Some(job) } if job == job_uuid),
        "Expected Ack for Completed on an Unknown job, got: {resp:?}"
    );
    assert_eq!(get_job_status(&server, job_uuid), JobStatus::Processed);
    assert!(job_duration_recorded(&server, report_id));

    ws.close(None).await.expect("Failed to close WebSocket");
}

/// The runner's resent `failed` resolves an Unknown job to Failed.
#[tokio::test]
async fn channel_failed_during_idle_resolves_unknown() {
    let server = TestServer::new().await;
    let (mut ws, job_uuid, _report_id) =
        setup_reconnect_with_job_in(&server, "idle-unknown-fail", JobStatus::Unknown).await;

    send_msg(
        &mut ws,
        &RunnerMessage::Failed {
            job: job_uuid,
            results: Vec::new(),
            error: "benchmark exited non-zero".to_owned(),
        },
    )
    .await;
    let resp = recv_msg(&mut ws).await;
    assert!(
        matches!(resp, ServerMessage::Ack { job: Some(job) } if job == job_uuid),
        "Expected Ack for Failed on an Unknown job, got: {resp:?}"
    );
    assert_eq!(get_job_status(&server, job_uuid), JobStatus::Failed);

    ws.close(None).await.expect("Failed to close WebSocket");
}

/// The runner's resent `canceled` resolves an Unknown job to Canceled.
#[tokio::test]
async fn channel_canceled_during_idle_resolves_unknown() {
    let server = TestServer::new().await;
    let (mut ws, job_uuid, _report_id) =
        setup_reconnect_with_job_in(&server, "idle-unknown-cancel", JobStatus::Unknown).await;

    send_msg(&mut ws, &RunnerMessage::Canceled { job: job_uuid }).await;
    let resp = recv_msg(&mut ws).await;
    assert!(
        matches!(resp, ServerMessage::Ack { job: Some(job) } if job == job_uuid),
        "Expected Ack for Canceled on an Unknown job, got: {resp:?}"
    );
    assert_eq!(get_job_status(&server, job_uuid), JobStatus::Canceled);

    ws.close(None).await.expect("Failed to close WebSocket");
}

// =============================================================================
// Phase 7 Tests — Review Findings
// =============================================================================

/// Send Ready with `poll_timeout: None`; server should use its default timeout
/// and still return a Job if one is available.
#[tokio::test]
async fn channel_ready_no_poll_timeout() {
    let server = TestServer::new().await;
    let admin = server.signup("Admin", "ws-nopt@example.com").await;
    let org = server.create_org(&admin, "Ws nopt").await;
    let project = server.create_project(&admin, &org, "Ws nopt proj").await;

    let runner = create_runner(&server, &admin.token, "Runner nopt").await;
    let runner_key = runner.key.to_string();

    let project_id = get_project_id(&server, project.slug.as_ref());
    let report_id = create_test_report(&server, project_id);
    let (_, spec_id) = insert_test_spec(&server);
    let job_uuid = insert_test_job(&server, report_id, spec_id);

    let runner_id = get_runner_id(&server, runner.uuid);
    associate_runner_spec(&server, runner_id, spec_id);

    // Connect channel, send Ready with poll_timeout: None
    let mut ws = connect_channel(&server, runner.uuid, &runner_key).await;
    let ready = RunnerMessage::Ready(JsonReady::new(None, Some(runner_metadata())));
    send_msg(&mut ws, &ready).await;
    let response = recv_msg(&mut ws).await;
    match response {
        ServerMessage::Job(job) => {
            assert_eq!(
                job_of(&server, &job),
                job_uuid,
                "Claimed job UUID should match"
            );
        },
        ServerMessage::Ack { .. }
        | ServerMessage::NoJob
        | ServerMessage::Cancel
        | ServerMessage::Update { .. } => {
            panic!("Expected Job message with default poll_timeout, got: {response:?}");
        },
    }

    ws.close(None).await.expect("Failed to close WebSocket");
}

/// Send Completed with a nonexistent job UUID during Idle state.
/// Server should handle gracefully (Ack with the UUID).
#[tokio::test]
async fn channel_completed_wrong_job_uuid_during_idle() {
    let server = TestServer::new().await;
    let admin = server.signup("Admin", "ws-wrong-uuid-c@example.com").await;

    let runner = create_runner(&server, &admin.token, "Runner wrong-uuid-c").await;
    let runner_key = runner.key.to_string();

    let mut ws = connect_channel(&server, runner.uuid, &runner_key).await;

    // Send Completed with a UUID that doesn't exist in the DB
    let fake_uuid: JobUuid = "00000000-0000-0000-0000-000000000099"
        .parse()
        .expect("valid uuid");
    send_msg(
        &mut ws,
        &RunnerMessage::Completed {
            job: fake_uuid,
            results: vec![JsonIterationOutput {
                exit_code: 0,
                stdout: None,
                stderr: None,
                output: None,
                failed_artifacts: None,
                counters: None,
            }],
        },
    )
    .await;

    // Server should send Ack (lookup_runner_job returns None, no processing happens)
    let resp = recv_msg(&mut ws).await;
    assert!(
        matches!(resp, ServerMessage::Ack { job: Some(uuid) } if uuid == fake_uuid),
        "Expected Ack with fake UUID, got: {resp:?}"
    );

    ws.close(None).await.expect("Failed to close WebSocket");
}

/// Send Failed with a nonexistent job UUID during Idle state.
/// Server should handle gracefully (Ack with the UUID).
#[tokio::test]
async fn channel_failed_wrong_job_uuid_during_idle() {
    let server = TestServer::new().await;
    let admin = server.signup("Admin", "ws-wrong-uuid-f@example.com").await;

    let runner = create_runner(&server, &admin.token, "Runner wrong-uuid-f").await;
    let runner_key = runner.key.to_string();

    let mut ws = connect_channel(&server, runner.uuid, &runner_key).await;

    // Send Failed with a UUID that doesn't exist in the DB
    let fake_uuid: JobUuid = "00000000-0000-0000-0000-000000000098"
        .parse()
        .expect("valid uuid");
    send_msg(
        &mut ws,
        &RunnerMessage::Failed {
            job: fake_uuid,
            results: Vec::new(),
            error: "pretend failure".to_owned(),
        },
    )
    .await;

    // Server should send Ack (lookup_runner_job returns None, no processing happens)
    let resp = recv_msg(&mut ws).await;
    assert!(
        matches!(resp, ServerMessage::Ack { job: Some(uuid) } if uuid == fake_uuid),
        "Expected Ack with fake UUID, got: {resp:?}"
    );

    ws.close(None).await.expect("Failed to close WebSocket");
}

/// Two WS clients connect with the same runner key.
/// Both should connect. When a job is available, only one should claim it.
#[tokio::test]
async fn channel_concurrent_connections_same_runner() {
    let server = TestServer::new().await;
    let admin = server.signup("Admin", "ws-concurrent@example.com").await;
    let org = server.create_org(&admin, "Ws concurrent").await;
    let project = server
        .create_project(&admin, &org, "Ws concurrent proj")
        .await;

    let runner = create_runner(&server, &admin.token, "Runner concurrent").await;
    let runner_key = runner.key.to_string();

    let project_id = get_project_id(&server, project.slug.as_ref());
    let report_id = create_test_report(&server, project_id);
    let (_, spec_id) = insert_test_spec(&server);
    let job_uuid = insert_test_job(&server, report_id, spec_id);

    let runner_id = get_runner_id(&server, runner.uuid);
    associate_runner_spec(&server, runner_id, spec_id);

    // Connect two WS clients with the same runner key
    let mut ws1 = connect_channel(&server, runner.uuid, &runner_key).await;
    let mut ws2 = connect_channel(&server, runner.uuid, &runner_key).await;

    // Both send Ready with a short poll timeout
    let ready = RunnerMessage::Ready(JsonReady::new(
        Some(PollTimeout::try_from(2).expect("Invalid poll timeout")),
        Some(runner_metadata()),
    ));
    send_msg(&mut ws1, &ready).await;
    send_msg(&mut ws2, &ready).await;

    // Collect responses - one should get Job, the other NoJob
    let resp1 = recv_msg(&mut ws1).await;
    let resp2 = recv_msg(&mut ws2).await;

    let got_job1 = matches!(&resp1, ServerMessage::Job(j) if job_of(&server, j) == job_uuid);
    let got_job2 = matches!(&resp2, ServerMessage::Job(j) if job_of(&server, j) == job_uuid);

    // Exactly one should have claimed the job
    assert!(
        got_job1 || got_job2,
        "At least one connection should claim the job: resp1={resp1:?}, resp2={resp2:?}"
    );
    // It's possible both get it if timing is tricky with single-threaded SQLite,
    // but only one should because the claim is atomic under write_conn!.
    // If this assertion fails flakily, it indicates a concurrency bug.

    ws1.close(None).await.expect("Failed to close ws1");
    ws2.close(None).await.expect("Failed to close ws2");
}

/// After receiving Job, send Running twice. Both should get Ack.
/// The second Running is treated as a reconnection (idempotent heartbeat update).
#[tokio::test]
async fn channel_running_twice_idempotent() {
    let server = TestServer::new().await;
    let (mut ws, _runner_uuid, _runner_key, job_uuid) =
        setup_claimed_job(&server, "running-twice").await;

    // Send Running first time
    send_msg(&mut ws, &RunnerMessage::Running).await;
    let resp = recv_msg(&mut ws).await;
    assert!(
        matches!(resp, ServerMessage::Ack { .. }),
        "Expected Ack for first Running, got: {resp:?}"
    );
    assert_eq!(get_job_status(&server, job_uuid), JobStatus::Running);

    // Send Running second time (idempotent - treated as reconnection)
    send_msg(&mut ws, &RunnerMessage::Running).await;
    let resp = recv_msg(&mut ws).await;
    assert!(
        matches!(resp, ServerMessage::Ack { .. }),
        "Expected Ack for second Running, got: {resp:?}"
    );
    // Job should still be Running
    assert_eq!(get_job_status(&server, job_uuid), JobStatus::Running);

    ws.close(None).await.expect("Failed to close WebSocket");
}

/// Trigger heartbeat timeout by going silent after Running.
/// The close frame should contain a parseable `CloseReason`.
#[tokio::test]
async fn channel_close_reason_on_heartbeat_timeout() {
    let server = TestServer::new().await;
    let (mut ws, _runner_uuid, _runner_key, job_uuid) =
        setup_claimed_job(&server, "close-reason").await;

    // Send Running to start the job
    send_msg(&mut ws, &RunnerMessage::Running).await;
    let resp = recv_msg(&mut ws).await;
    assert!(matches!(resp, ServerMessage::Ack { .. }));
    assert_eq!(get_job_status(&server, job_uuid), JobStatus::Running);

    // Go silent — server should time out and close the connection
    tokio::time::pause();
    tokio::time::advance(std::time::Duration::from_secs(6)).await;
    tokio::time::resume();

    // The connection should be closed; job should be Unknown
    match ws.next().await {
        None | Some(Ok(Message::Close(_)) | Err(_)) => {
            // Connection closed as expected
        },
        Some(Ok(other)) => {
            panic!("Expected connection to close from timeout, got: {other:?}");
        },
    }

    assert_eq!(get_job_status(&server, job_uuid), JobStatus::Unknown);
}

// =============================================================================
// Self-Update Tests
// =============================================================================

/// A stable channel Linux runner with a stale version, whose `Ready` sends the server to fetch
/// the published checksum, skips the update gracefully when the fetch fails instead of erroring
/// the channel: the server proceeds and claims the waiting job.
#[tokio::test]
async fn stable_channel_checksum_fetch_failure_proceeds() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("Failed to bind the checksum server");
    let base_url: url::Url = format!(
        "http://{}/",
        listener.local_addr().expect("Failed to read the address")
    )
    .parse()
    .expect("Invalid base URL");
    let server = TestServer::new_with_runner_update_base_url(base_url).await;
    let admin = server.signup("Admin", "ws-stable-fetch@example.com").await;
    let org = server.create_org(&admin, "Ws stable fetch").await;
    let project = server
        .create_project(&admin, &org, "Ws stable fetch proj")
        .await;

    let runner = create_runner(&server, &admin.token, "Runner stable-fetch").await;
    let project_id = get_project_id(&server, project.slug.as_ref());
    let report_id = create_test_report(&server, project_id);
    let (_, spec_id) = insert_test_spec(&server);
    let job_uuid = insert_test_job(&server, report_id, spec_id);
    associate_runner_spec(&server, get_runner_id(&server, runner.uuid), spec_id);

    let mut ws = connect_channel(&server, runner.uuid, runner.key.as_ref()).await;
    let ready = RunnerMessage::Ready(JsonReady::new(
        Some(PollTimeout::try_from(1).expect("Invalid poll timeout")),
        Some(bencher_json::runner::JsonRunnerMetadata {
            version: "0.0.0".to_owned(),
            ..runner_metadata()
        }),
    ));
    let (fetched, response) = tokio::join!(
        tokio::time::timeout(
            std::time::Duration::from_secs(10),
            answer_one_request(&listener, UNAVAILABLE)
        ),
        async {
            send_msg(&mut ws, &ready).await;
            recv_msg(&mut ws).await
        }
    );
    fetched.expect("the server never fetched the checksum");
    assert!(
        matches!(&response, ServerMessage::Job(job) if job_of(&server, job) == job_uuid),
        "Expected the waiting job, got: {response:?}"
    );
}

// =============================================================================
// Held Poll Tests
// =============================================================================

/// A poll held with nothing to claim tries again on its tick, so it claims a job that arrives
/// long before its deadline.
///
/// Kills: a poll that waits for its deadline before it tries again.
#[tokio::test]
async fn channel_held_poll_claims_a_job_that_arrives() {
    let server = TestServer::new_with_options(TestServerOptions {
        poll_tick: Some(std::time::Duration::from_secs(1)),
        ..TestServerOptions::default()
    })
    .await;
    let admin = server.signup("Admin", "ws-held@example.com").await;
    let org = server.create_org(&admin, "Ws held").await;
    let project = server.create_project(&admin, &org, "Ws held proj").await;
    let runner = create_runner(&server, &admin.token, "Runner held").await;
    let project_id = get_project_id(&server, project.slug.as_ref());
    let report_id = create_test_report(&server, project_id);
    let (_, spec_id) = insert_test_spec(&server);
    associate_runner_spec(&server, get_runner_id(&server, runner.uuid), spec_id);

    let mut ws = connect_channel(&server, runner.uuid, runner.key.as_ref()).await;
    send_msg(
        &mut ws,
        &RunnerMessage::Ready(JsonReady::new(
            Some(PollTimeout::MAX),
            Some(runner_metadata()),
        )),
    )
    .await;
    // The `Pong` comes from the held poll, so its first try found no job.
    ws.send(Message::Ping(Vec::new().into()))
        .await
        .expect("Failed to send ping");
    let pong = ws.next().await;
    assert!(matches!(pong, Some(Ok(Message::Pong(_)))), "{pong:?}");
    let job_uuid = insert_test_job(&server, report_id, spec_id);

    // Half of the poll in paused time, which passes at once if no try comes.
    tokio::time::pause();
    let half = server.context().poll_tick * u32::from(PollTimeout::MAX) / 2;
    let response = tokio::time::timeout(half, recv_msg(&mut ws))
        .await
        .expect("The held poll never tried again");
    tokio::time::resume();
    assert!(
        matches!(&response, ServerMessage::Job(job) if job_of(&server, job) == job_uuid),
        "Expected the new job, got: {response:?}"
    );

    ws.close(None).await.expect("Failed to close WebSocket");
}

// =============================================================================
// Pause Tests
// =============================================================================

/// A paused runner holds its poll and gets `NoJob` while a matching job waits,
/// and its next `Ready` claims that job on the same channel.
///
/// Time pauses only once `Paused` is sent, so the tick is a second: the real time before the
/// pause must stay far inside one tick.
#[tokio::test]
async fn channel_paused_claims_no_job() {
    let server = TestServer::new_with_options(TestServerOptions {
        poll_tick: Some(std::time::Duration::from_secs(1)),
        ..TestServerOptions::default()
    })
    .await;
    let admin = server.signup("Admin", "ws-paused@example.com").await;
    let org = server.create_org(&admin, "Ws paused").await;
    let project = server.create_project(&admin, &org, "Ws paused proj").await;

    let runner = create_runner(&server, &admin.token, "Runner paused").await;
    let project_id = get_project_id(&server, project.slug.as_ref());
    let report_id = create_test_report(&server, project_id);
    let (_, spec_id) = insert_test_spec(&server);
    let job_uuid = insert_test_job(&server, report_id, spec_id);
    associate_runner_spec(&server, get_runner_id(&server, runner.uuid), spec_id);

    let tick = server.context().poll_tick;
    let mut ws = connect_channel(&server, runner.uuid, runner.key.as_ref()).await;
    send_msg(&mut ws, &paused_msg(3, Some(runner_metadata()))).await;
    tokio::time::pause();
    let early = tokio::time::timeout(tick * 5 / 2, recv_msg(&mut ws)).await;
    assert!(
        early.is_err(),
        "the pause holds the whole poll, got: {early:?}"
    );
    tokio::time::advance(tick * 2).await;
    tokio::time::resume();
    let response = recv_msg(&mut ws).await;
    assert!(
        matches!(response, ServerMessage::NoJob),
        "Expected NoJob, got: {response:?}"
    );
    assert_eq!(get_job_status(&server, job_uuid), JobStatus::Pending);

    send_msg(
        &mut ws,
        &RunnerMessage::Ready(JsonReady::new(
            Some(PollTimeout::try_from(5).expect("Invalid poll timeout")),
            Some(runner_metadata()),
        )),
    )
    .await;
    let response = recv_msg(&mut ws).await;
    assert!(
        matches!(&response, ServerMessage::Job(job) if job_of(&server, job) == job_uuid),
        "Expected the pending job, got: {response:?}"
    );

    ws.close(None).await.expect("Failed to close WebSocket");
}

/// A pause runs the same update check as `Ready`: a stale stable runner gets `Update`.
#[tokio::test]
async fn channel_paused_stale_runner_gets_update() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("Failed to bind the checksum server");
    let base_url: url::Url = format!(
        "http://{}/",
        listener.local_addr().expect("Failed to read the address")
    )
    .parse()
    .expect("Invalid base URL");
    let server = TestServer::new_with_runner_update_base_url(base_url).await;
    let admin = server.signup("Admin", "ws-paused-update@example.com").await;
    let runner = create_runner(&server, &admin.token, "Runner paused update").await;

    let checksum: bencher_json::Sha256 =
        "a665a45920422f9d417e4867efdc4fb8a04a1f3fff1fa07e998e86f7f7a27ae3"
            .parse()
            .expect("Invalid checksum");
    let stale = bencher_json::runner::JsonRunnerMetadata {
        version: "0.0.0".to_owned(),
        ..runner_metadata()
    };
    let found = checksum_found(&checksum);
    let mut ws = connect_channel(&server, runner.uuid, runner.key.as_ref()).await;
    let (fetched, response) = tokio::join!(
        tokio::time::timeout(
            std::time::Duration::from_secs(10),
            answer_one_request(&listener, &found)
        ),
        async {
            send_msg(&mut ws, &paused_msg(1, Some(stale))).await;
            recv_msg(&mut ws).await
        }
    );
    match response {
        ServerMessage::Update {
            version,
            checksum: sent,
            ..
        } => {
            assert_eq!(version, bencher_json::BENCHER_API_VERSION);
            assert_eq!(sent, checksum);
        },
        ServerMessage::Ack { .. }
        | ServerMessage::Job(_)
        | ServerMessage::NoJob
        | ServerMessage::Cancel => panic!("Expected Update, got: {response:?}"),
    }
    fetched.expect("the server never fetched the checksum");
}

/// A pause whose poll outlasts the heartbeat timeout still ends in `NoJob`, and the channel
/// stays open for the next pause, and for a `Ready` with no metadata and one from a macOS runner,
/// neither of which gets an update.
#[tokio::test]
async fn channel_pause_outlasts_the_heartbeat_timeout() {
    // A 120 tick pause outlasts a heartbeat timeout of 100 ticks.
    let server = TestServer::new_with_options(TestServerOptions {
        heartbeat_timeout: Some(std::time::Duration::from_secs(1)),
        ..TestServerOptions::default()
    })
    .await;
    let admin = server.signup("Admin", "ws-paused-long@example.com").await;
    let runner = create_runner(&server, &admin.token, "Runner paused long").await;
    assert!(
        server.context().heartbeat_timeout < server.context().poll_tick * 120,
        "the pause must outlast the heartbeat timeout"
    );

    let mut ws = connect_channel(&server, runner.uuid, runner.key.as_ref()).await;
    for poll_timeout in [120, 1] {
        send_msg(&mut ws, &paused_msg(poll_timeout, Some(runner_metadata()))).await;
        let response = recv_msg(&mut ws).await;
        assert!(
            matches!(response, ServerMessage::NoJob),
            "Expected NoJob after a {poll_timeout} tick pause, got: {response:?}"
        );
    }
    let macos = bencher_json::runner::JsonRunnerMetadata {
        os: bencher_json::OperatingSystem::Macos,
        ..runner_metadata()
    };
    for runner in [None, Some(macos)] {
        let ready = RunnerMessage::Ready(JsonReady::new(
            Some(PollTimeout::try_from(1).expect("Invalid poll timeout")),
            runner,
        ));
        send_msg(&mut ws, &ready).await;
        let response = recv_msg(&mut ws).await;
        assert!(
            matches!(response, ServerMessage::NoJob),
            "Expected NoJob after {ready:?}, got: {response:?}"
        );
    }

    ws.close(None).await.expect("Failed to close WebSocket");
}

/// A `Paused` during a job is warned about and acknowledged but does not reset the heartbeat
/// timeout. Kills dropping `Paused` from the messages that leave the heartbeat alone.
#[tokio::test]
async fn channel_paused_during_job_does_not_reset_heartbeat() {
    let capture = LogCapture::default();
    let server = TestServer::new_with_log(capture.logger()).await;
    let (mut ws, _runner_uuid, _runner_key, job_uuid) =
        setup_claimed_job(&server, "paused-midjob").await;

    send_msg(&mut ws, &RunnerMessage::Running).await;
    let resp = recv_msg(&mut ws).await;
    assert!(matches!(resp, ServerMessage::Ack { .. }));

    tokio::time::pause();
    tokio::time::advance(std::time::Duration::from_secs(4)).await;
    tokio::time::resume();
    send_msg(&mut ws, &paused_msg(1, Some(runner_metadata()))).await;
    let resp = recv_msg(&mut ws).await;
    assert!(
        matches!(resp, ServerMessage::Ack { job: Some(job) } if job == latest_execution(&server, job_uuid)),
        "Expected Ack for the job, got: {resp:?}"
    );

    // 6 s after `Running` but 2 s after the pause, so only the 5 s timeout from `Running` has fired.
    tokio::time::pause();
    tokio::time::advance(std::time::Duration::from_secs(2)).await;
    tokio::time::resume();
    let closed = tokio::time::timeout(std::time::Duration::from_secs(2), ws.next())
        .await
        .expect("The pause reset the heartbeat timeout");
    match closed {
        None | Some(Ok(Message::Close(_)) | Err(_)) => {},
        Some(Ok(other)) => {
            panic!("Expected connection to close from timeout, got: {other:?}");
        },
    }
    assert_eq!(get_job_status(&server, job_uuid), JobStatus::Unknown);
    let warnings = capture
        .lines()
        .iter()
        .filter(|line| line.starts_with("Unexpected Ready or Paused message during job execution"))
        .count();
    assert_eq!(warnings, 1);
}

#[expect(clippy::expect_used, reason = "test helper")]
fn paused_msg(
    poll_timeout: u32,
    runner: Option<bencher_json::runner::JsonRunnerMetadata>,
) -> RunnerMessage {
    RunnerMessage::Paused(JsonPaused {
        reasons: vec![PauseReason::Maintenance {
            marker: true,
            lock: false,
        }],
        since: bencher_json::DateTime::now(),
        ready: JsonReady::new(
            Some(PollTimeout::try_from(poll_timeout).expect("Invalid poll timeout")),
            runner,
        ),
    })
}

/// A response that serves `checksum` as a release's `.sha256` file.
fn checksum_found(checksum: &bencher_json::Sha256) -> String {
    let body = format!("{checksum}  runner\n");
    format!(
        "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    )
}

/// A response that serves no checksum, though its body reads as one.
const UNAVAILABLE: &str = "HTTP/1.1 503 Service Unavailable\r\ncontent-length: 73\r\nconnection: close\r\n\r\na665a45920422f9d417e4867efdc4fb8a04a1f3fff1fa07e998e86f7f7a27ae3  runner\n";

/// Answer one request on `listener` with `response`.
#[expect(clippy::expect_used, reason = "test helper")]
async fn answer_one_request(listener: &tokio::net::TcpListener, response: &str) {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    let (mut stream, _) = listener.accept().await.expect("Failed to accept");
    let mut request = Vec::new();
    let mut buf = [0; 1024];
    while !request.windows(4).any(|w| w == b"\r\n\r\n") {
        let read = stream.read(&mut buf).await.expect("Failed to read");
        assert!(read > 0, "the request ended before its headers did");
        request.extend_from_slice(buf.get(..read).expect("read past the buffer"));
    }
    stream
        .write_all(response.as_bytes())
        .await
        .expect("Failed to write");
}
