//! A job's callback fires once, from every write that makes the job terminal.

use std::sync::{
    Arc,
    atomic::{AtomicI64, Ordering},
};

use api_runners::{RunnerMessage, ServerMessage};
use bencher_api_tests::{TestOrg, TestServer, TestUser};
use bencher_config::spawn_job_recovery;
use bencher_json::{
    DateTime, JobStatus, JobUuid, PollTimeout,
    runner::{JobCallbackState, JsonIterationOutput, JsonReady},
};
use bencher_schema::{
    context::HeartbeatTasks,
    model::runner::{JobTimeout, reprocess_completed_jobs},
    schema,
};
use diesel::{ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _};
use futures::StreamExt as _;
use tokio::sync::Mutex;
use tokio_tungstenite::tungstenite::Message;

use super::{
    at_offset,
    common::{
        CALLBACK_AUTHORIZATION, CALLBACK_URL, assert_no_callback, assert_one_callback,
        assert_one_report_callback, associate_runner_spec, base_timestamp, callback_body,
        callback_state, connect_channel_ws, create_runner, create_test_report, get_project_id,
        get_runner_id, insert_pending_callback, insert_pending_callback_with_body,
        insert_test_job_with_project, insert_test_job_with_timeout, insert_test_spec,
        insert_whole_job_execution, job_of, recv_server_msg as recv_msg, runner_metadata,
        send_runner_msg as send_msg, set_job_completed, set_job_status,
    },
    get_status, mock_clock, set_job_last_heartbeat, set_job_times,
    websocket::{setup_claimed_job, setup_reconnect_with_job_in},
};

fn completed(job: JobUuid, stdout: Option<&str>) -> RunnerMessage {
    RunnerMessage::Completed {
        job,
        results: vec![JsonIterationOutput {
            exit_code: 0,
            stdout: stdout.map(ToOwned::to_owned),
            stderr: None,
            output: None,
            failed_artifacts: None,
            counters: None,
        }],
    }
}

async fn ack(ws: &mut super::common::WsStream) {
    let resp = recv_msg(ws).await;
    assert!(matches!(resp, ServerMessage::Ack { .. }), "{resp:?}");
}

/// A job claimed through a runner with a short timeout, a pending callback, and a clock the test moves.
#[expect(clippy::expect_used, reason = "test helper")]
async fn setup_timed_job(
    suffix: &str,
) -> (TestServer, super::common::WsStream, JobUuid, Arc<AtomicI64>) {
    let mock_time = Arc::new(AtomicI64::new(DateTime::TEST.timestamp()));
    let time_ref = Arc::clone(&mock_time);
    let clock = bencher_json::Clock::Custom(Arc::new(move || {
        DateTime::try_from(time_ref.load(Ordering::Relaxed)).unwrap_or(DateTime::TEST)
    }));
    let server = TestServer::new_with_clock(3600, 1024 * 1024, clock).await;
    let admin = server
        .signup("Admin", &format!("cb-{suffix}@example.com"))
        .await;
    let org = server.create_org(&admin, &format!("Cb {suffix}")).await;
    let project = server
        .create_project(&admin, &org, &format!("Cb {suffix} proj"))
        .await;
    let runner = create_runner(&server, &admin.token, &format!("Runner {suffix}")).await;
    let project_id = get_project_id(&server, project.slug.as_ref());
    let report_id = create_test_report(&server, project_id);
    let (_, spec_id) = insert_test_spec(&server);
    // Deadline: started + 10 s timeout + 60 s grace period.
    let job_uuid = insert_test_job_with_timeout(&server, report_id, spec_id, 10);
    associate_runner_spec(&server, get_runner_id(&server, runner.uuid), spec_id);
    insert_pending_callback(&server, job_uuid);

    let mut ws = connect_channel_ws(&server, runner.uuid, runner.key.as_ref()).await;
    send_msg(
        &mut ws,
        &RunnerMessage::Ready(JsonReady::new(
            Some(PollTimeout::try_from(5).expect("Invalid poll timeout")),
            Some(runner_metadata()),
        )),
    )
    .await;
    assert!(
        matches!(recv_msg(&mut ws).await, ServerMessage::Job(_)),
        "the runner claims the job"
    );
    send_msg(&mut ws, &RunnerMessage::Running).await;
    ack(&mut ws).await;
    (server, ws, job_uuid, mock_time)
}

// Site: `handle_timeout`, silence past the job's deadline.
#[tokio::test]
async fn a_heartbeat_timeout_past_the_deadline_fires() {
    let (server, mut ws, job_uuid, mock_time) = setup_timed_job("timeout").await;

    mock_time.fetch_add(75, Ordering::Relaxed);
    tokio::time::pause();
    tokio::time::advance(std::time::Duration::from_secs(75)).await;
    tokio::time::resume();
    match ws.next().await {
        None | Some(Ok(Message::Close(_)) | Err(_)) => {},
        Some(Ok(other)) => panic!("Expected the channel to close, got: {other:?}"),
    }

    assert_eq!(get_status(&server, job_uuid), JobStatus::Canceled);
    assert_one_callback(&server, job_uuid, "canceled").await;
}

// Site: `handle_heartbeat`, a heartbeat past the job's deadline.
#[tokio::test]
async fn a_heartbeat_past_the_deadline_fires() {
    let (server, mut ws, job_uuid, mock_time) = setup_timed_job("heartbeat").await;

    mock_time.fetch_add(75, Ordering::Relaxed);
    send_msg(&mut ws, &RunnerMessage::Heartbeat).await;
    assert!(matches!(recv_msg(&mut ws).await, ServerMessage::Cancel));

    assert_eq!(get_status(&server, job_uuid), JobStatus::Canceled);
    assert_one_callback(&server, job_uuid, "canceled").await;
    ws.close(None).await.expect("Failed to close WebSocket");
}

// Site: `handle_completed`, Processed. Its Completed write before it fires nothing.
#[tokio::test]
async fn a_processed_result_fires_once() {
    let server = TestServer::new().await;
    let (mut ws, _, _, job_uuid) = setup_claimed_job(&server, "cb-processed").await;
    insert_pending_callback(&server, job_uuid);
    send_msg(&mut ws, &RunnerMessage::Running).await;
    ack(&mut ws).await;

    send_msg(&mut ws, &completed(job_uuid, None)).await;
    ack(&mut ws).await;
    // A duplicate result changes nothing, so it fires nothing.
    send_msg(&mut ws, &completed(job_uuid, None)).await;
    let _duplicate = recv_msg(&mut ws).await;

    assert_eq!(get_status(&server, job_uuid), JobStatus::Processed);
    assert_one_callback(&server, job_uuid, "processed").await;
    ws.close(None).await.expect("Failed to close WebSocket");
}

// Site: `handle_completed`, Failed when the results do not process.
#[tokio::test]
async fn a_result_that_does_not_process_fires_failed() {
    let server = TestServer::new().await;
    let (mut ws, _, _, job_uuid) = setup_claimed_job(&server, "cb-unprocessed").await;
    insert_pending_callback(&server, job_uuid);
    send_msg(&mut ws, &RunnerMessage::Running).await;
    ack(&mut ws).await;

    send_msg(
        &mut ws,
        &completed(job_uuid, Some("this is not valid benchmark output")),
    )
    .await;
    ack(&mut ws).await;

    assert_eq!(get_status(&server, job_uuid), JobStatus::Failed);
    assert_one_callback(&server, job_uuid, "failed").await;
    ws.close(None).await.expect("Failed to close WebSocket");
}

// Site: `handle_failed`.
#[tokio::test]
async fn a_failed_result_fires() {
    let server = TestServer::new().await;
    let (mut ws, _, _, job_uuid) = setup_claimed_job(&server, "cb-failed").await;
    insert_pending_callback(&server, job_uuid);
    send_msg(&mut ws, &RunnerMessage::Running).await;
    ack(&mut ws).await;

    send_msg(
        &mut ws,
        &RunnerMessage::Failed {
            job: job_uuid,
            results: Vec::new(),
            error: "benchmark exited non-zero".to_owned(),
            error_code: None,
        },
    )
    .await;
    ack(&mut ws).await;

    assert_eq!(get_status(&server, job_uuid), JobStatus::Failed);
    assert_one_callback(&server, job_uuid, "failed").await;
    ws.close(None).await.expect("Failed to close WebSocket");
}

// Site: `handle_canceled`.
#[tokio::test]
async fn a_canceled_result_fires() {
    let server = TestServer::new().await;
    let (mut ws, _, _, job_uuid) = setup_claimed_job(&server, "cb-canceled").await;
    insert_pending_callback(&server, job_uuid);
    send_msg(&mut ws, &RunnerMessage::Running).await;
    ack(&mut ws).await;

    send_msg(&mut ws, &RunnerMessage::Canceled { job: job_uuid }).await;
    ack(&mut ws).await;

    assert_eq!(get_status(&server, job_uuid), JobStatus::Canceled);
    assert_one_callback(&server, job_uuid, "canceled").await;
    ws.close(None).await.expect("Failed to close WebSocket");
}

/// A report in a project of its own.
async fn create_decoy_report(server: &TestServer, admin: &TestUser, org: &TestOrg, name: &str) {
    let project = server.create_project(admin, org, name).await;
    create_test_report(server, get_project_id(server, project.slug.as_ref()));
}

/// A job claimed through a runner, with a pending callback that has no body, and the admin
/// who can read the job's report.
#[expect(clippy::expect_used, reason = "test helper")]
async fn setup_report_callback(
    suffix: &str,
) -> (TestServer, TestUser, super::common::WsStream, JobUuid) {
    let server = TestServer::new().await;
    let admin = server
        .signup("Admin", &format!("cb-report-{suffix}@example.com"))
        .await;
    let org = server
        .create_org(&admin, &format!("Cb report {suffix}"))
        .await;
    let project = server
        .create_project(&admin, &org, &format!("Cb report {suffix} proj"))
        .await;
    let runner = create_runner(&server, &admin.token, &format!("Runner {suffix}")).await;
    // Reports on either side of the job's, so only the job's own report can match.
    create_decoy_report(
        &server,
        &admin,
        &org,
        &format!("Cb report {suffix} decoy before"),
    )
    .await;
    let project_id = get_project_id(&server, project.slug.as_ref());
    let report_id = create_test_report(&server, project_id);
    let (_, spec_id) = insert_test_spec(&server);
    let job_uuid = insert_test_job_with_project(&server, report_id, project.uuid, spec_id);
    create_decoy_report(
        &server,
        &admin,
        &org,
        &format!("Cb report {suffix} decoy after"),
    )
    .await;
    associate_runner_spec(&server, get_runner_id(&server, runner.uuid), spec_id);
    insert_pending_callback_with_body(&server, job_uuid, None);

    let mut ws = connect_channel_ws(&server, runner.uuid, runner.key.as_ref()).await;
    send_msg(
        &mut ws,
        &RunnerMessage::Ready(JsonReady::new(
            Some(PollTimeout::try_from(5).expect("Invalid poll timeout")),
            Some(runner_metadata()),
        )),
    )
    .await;
    assert!(
        matches!(recv_msg(&mut ws).await, ServerMessage::Job(_)),
        "the runner claims the job"
    );
    send_msg(&mut ws, &RunnerMessage::Running).await;
    ack(&mut ws).await;
    (server, admin, ws, job_uuid)
}

// Without a body, a processed job's callback sends its report, results and all.
#[tokio::test]
async fn a_callback_without_a_body_sends_the_processed_report() {
    let (server, admin, mut ws, job_uuid) = setup_report_callback("processed").await;
    let results = serde_json::json!({ "bench_a": { "latency": { "value": 42.0 } } });

    send_msg(&mut ws, &completed(job_uuid, Some(&results.to_string()))).await;
    ack(&mut ws).await;

    assert_eq!(get_status(&server, job_uuid), JobStatus::Processed);
    let report = assert_one_report_callback(&server, &admin, job_uuid).await;
    assert_eq!(report["job"], serde_json::json!(job_uuid));
    assert_eq!(
        report["results"][0][0]["benchmark"]["name"], "bench_a",
        "the report holds the job's results"
    );
    ws.close(None).await.expect("Failed to close WebSocket");
}

// Two terminal paths on one job: the first write fires, and every later one finds the job
// already terminal and changes nothing.
#[tokio::test]
async fn two_terminal_paths_deliver_once() {
    let (server, mut ws, job_uuid, mock_time) = setup_timed_job("race").await;

    mock_time.fetch_add(75, Ordering::Relaxed);
    send_msg(&mut ws, &RunnerMessage::Heartbeat).await;
    assert!(matches!(recv_msg(&mut ws).await, ServerMessage::Cancel));
    send_msg(&mut ws, &RunnerMessage::Canceled { job: job_uuid }).await;
    ack(&mut ws).await;
    send_msg(&mut ws, &completed(job_uuid, None)).await;
    let _late = recv_msg(&mut ws).await;

    assert_eq!(get_status(&server, job_uuid), JobStatus::Canceled);
    assert_one_callback(&server, job_uuid, "canceled").await;
    ws.close(None).await.expect("Failed to close WebSocket");
}

// A late result for a job that another path already made terminal fires nothing.
#[tokio::test]
async fn a_discarded_late_result_fires_nothing() {
    let server = TestServer::new().await;
    let (mut ws, job_uuid, _) =
        setup_reconnect_with_job_in(&server, "cb-late", JobStatus::Canceled).await;
    insert_pending_callback(&server, job_uuid);

    for message in [
        completed(job_uuid, None),
        RunnerMessage::Failed {
            job: job_uuid,
            results: Vec::new(),
            error: "late".to_owned(),
            error_code: None,
        },
        RunnerMessage::Canceled { job: job_uuid },
    ] {
        send_msg(&mut ws, &message).await;
        ack(&mut ws).await;
    }

    assert_no_callback(&server, job_uuid).await;
    ws.close(None).await.expect("Failed to close WebSocket");
}

// Site: `JobTimeout::spawn`, the heartbeat timeout task at an Unknown execution's deadline.
#[tokio::test]
async fn the_deadline_of_an_unknown_job_fires() {
    // Past the deadline of started + 10 s timeout + 60 s grace period.
    let (clock, _mock_time) = mock_clock(71);
    let server = TestServer::new_with_clock(3600, 1024 * 1024, clock.clone()).await;
    let admin = server.signup("Admin", "cb-deadline@example.com").await;
    let org = server.create_org(&admin, "Cb Deadline").await;
    let project = server
        .create_project(&admin, &org, "Cb Deadline proj")
        .await;
    let project_id = get_project_id(&server, project.slug.as_ref());
    let report_id = create_test_report(&server, project_id);
    let (_, spec_id) = insert_test_spec(&server);
    let job_uuid = insert_test_job_with_timeout(&server, report_id, spec_id, 10);
    set_job_status(&server, job_uuid, JobStatus::Unknown);
    set_job_times(
        &server,
        job_uuid,
        Some(base_timestamp()),
        Some(base_timestamp()),
    );
    set_job_last_heartbeat(&server, job_uuid, base_timestamp());
    let execution_id = insert_whole_job_execution(&server, job_uuid);
    insert_pending_callback(&server, job_uuid);

    tokio::time::pause();
    JobTimeout {
        heartbeat: std::time::Duration::from_secs(5),
        grace_period: std::time::Duration::from_mins(1),
    }
    .spawn(
        slog::Logger::root(slog::Discard, slog::o!()),
        Arc::new(Mutex::new(server.db_conn())),
        execution_id,
        &HeartbeatTasks::new(),
        clock,
        server.context().callbacks.clone(),
    );
    tokio::task::yield_now().await;
    tokio::time::advance(std::time::Duration::from_secs(6)).await;
    tokio::task::yield_now().await;
    tokio::time::resume();

    assert_eq!(get_status(&server, job_uuid), JobStatus::Canceled);
    assert_one_callback(&server, job_uuid, "canceled").await;
}

/// A Completed job, with its output stored when `stdout` is given, and a pending callback.
#[expect(clippy::expect_used, reason = "test helper")]
async fn setup_completed_job(suffix: &str, stdout: Option<&str>) -> (TestServer, JobUuid) {
    let server = TestServer::new_at(base_timestamp()).await;
    let admin = server
        .signup("Admin", &format!("cb-{suffix}@example.com"))
        .await;
    let org = server.create_org(&admin, &format!("Cb {suffix}")).await;
    let project = server
        .create_project(&admin, &org, &format!("Cb {suffix} proj"))
        .await;
    let project_id = get_project_id(&server, project.slug.as_ref());
    let report_id = create_test_report(&server, project_id);
    let (_, spec_id) = insert_test_spec(&server);
    let job_uuid = insert_test_job_with_project(&server, report_id, project.uuid, spec_id);
    set_job_status(&server, job_uuid, JobStatus::Completed);
    set_job_completed(&server, job_uuid, base_timestamp());
    if let Some(stdout) = stdout {
        let output = bencher_json::runner::JsonJobOutput {
            results: vec![JsonIterationOutput {
                exit_code: 0,
                stdout: (!stdout.is_empty()).then(|| stdout.to_owned()),
                stderr: None,
                output: None,
                failed_artifacts: None,
                counters: None,
            }],
            error: None,
            missing_profile: None,
            profile_exit_code: None,
        };
        server
            .context()
            .oci_storage()
            .job_output()
            .put(project.uuid, job_uuid, &output)
            .await
            .expect("Failed to store job output");
    }
    insert_pending_callback(&server, job_uuid);
    (server, job_uuid)
}

fn discard() -> slog::Logger {
    slog::Logger::root(slog::Discard, slog::o!())
}

// Site: `reprocess_single_completed_job`, Processed.
#[tokio::test]
async fn a_reprocessed_job_fires_processed() {
    let (server, job_uuid) = setup_completed_job("reprocessed", Some("")).await;

    reprocess_completed_jobs(&discard(), server.context())
        .await
        .expect("the recovery ends");

    assert_eq!(get_status(&server, job_uuid), JobStatus::Processed);
    assert_one_callback(&server, job_uuid, "processed").await;
}

// Site: `reprocess_single_completed_job`, Failed.
#[tokio::test]
async fn a_job_that_does_not_reprocess_fires_failed() {
    let (server, job_uuid) =
        setup_completed_job("unreprocessed", Some("this is not valid benchmark output")).await;

    reprocess_completed_jobs(&discard(), server.context())
        .await
        .expect("the recovery ends");

    assert_eq!(get_status(&server, job_uuid), JobStatus::Failed);
    assert_one_callback(&server, job_uuid, "failed").await;
}

// The end of a job is when its results came in, not when a later start processed them, so a
// callback that is a day late by then is not sent.
#[tokio::test]
async fn a_job_reprocessed_a_day_after_it_ended_sends_nothing() {
    let (server, job_uuid) = setup_completed_job("reprocessed-late", Some("")).await;
    set_job_completed(&server, job_uuid, at_offset(-24 * 60 * 60));

    reprocess_completed_jobs(&discard(), server.context())
        .await
        .expect("the recovery ends");

    assert_eq!(get_status(&server, job_uuid), JobStatus::Processed);
    server.drain_callbacks().await;
    assert_eq!(server.callback_requests().len(), 0);
    assert_eq!(callback_state(&server, job_uuid), JobCallbackState::Failed);
}

// Completed never fires: with no stored output the job goes back to Unknown, not terminal.
#[tokio::test]
async fn a_completed_job_that_stays_unfinished_fires_nothing() {
    let (server, job_uuid) = setup_completed_job("orphaned", None).await;

    reprocess_completed_jobs(&discard(), server.context())
        .await
        .expect("the recovery ends");
    server.context().callbacks.fire_pending(&discard()).await;

    assert_eq!(get_status(&server, job_uuid), JobStatus::Unknown);
    assert_no_callback(&server, job_uuid).await;
}

// The startup fire delivers a pending callback on a terminal job, and leaves one on a
// running job for its terminal write.
#[tokio::test]
async fn the_startup_fire_delivers_only_on_terminal_jobs() {
    let server = TestServer::new_at(base_timestamp()).await;
    let admin = server.signup("Admin", "cb-pending@example.com").await;
    let org = server.create_org(&admin, "Cb Pending").await;
    let project = server.create_project(&admin, &org, "Cb Pending proj").await;
    let project_id = get_project_id(&server, project.slug.as_ref());
    let report_id = create_test_report(&server, project_id);
    let (_, spec_id) = insert_test_spec(&server);
    let terminal = insert_test_job_with_project(&server, report_id, project.uuid, spec_id);
    set_job_status(&server, terminal, JobStatus::Failed);
    set_job_completed(&server, terminal, base_timestamp());
    insert_pending_callback(&server, terminal);
    let running = insert_test_job_with_project(&server, report_id, project.uuid, spec_id);
    set_job_status(&server, running, JobStatus::Running);
    insert_pending_callback(&server, running);

    spawn_job_recovery(&discard(), server.context())
        .await
        .expect("the recovery ends");

    assert_one_callback(&server, terminal, "failed").await;
    assert_eq!(callback_state(&server, running), JobCallbackState::Pending);
}

/// A run submitted through the API with a callback, on a job only the returned runner can claim.
struct Submitted {
    server: TestServer,
    runner: bencher_json::JsonRunnerKey,
    job: JobUuid,
}

#[expect(clippy::expect_used, reason = "test helper")]
async fn submit_with_callback(suffix: &str, licensed: bool) -> Submitted {
    let server = TestServer::new().await;
    let admin = server
        .signup("Admin", &format!("submit-{suffix}@example.com"))
        .await;
    let org = server.create_org(&admin, &format!("Submit {suffix}")).await;
    if licensed {
        server.license_org(&admin, &org).await;
    }
    let project = server
        .create_project(&admin, &org, &format!("Submit {suffix} proj"))
        .await;
    let runner = create_runner(&server, &admin.token, &format!("Runner {suffix}")).await;
    let (spec_uuid, spec_id) = insert_test_spec(&server);
    associate_runner_spec(&server, get_runner_id(&server, runner.uuid), spec_id);

    let project_slug: &str = project.slug.as_ref();
    let body = serde_json::json!({
        "project": project_slug,
        "branch": "main",
        "testbed": "localhost",
        "start_time": "2024-01-01T00:00:00Z",
        "end_time": "2024-01-01T00:01:00Z",
        "results": [],
        "job": {
            "image": format!("localhost/{project_slug}@sha256:{}", "a".repeat(64)),
            "spec": spec_uuid,
            "callback": {
                "url": CALLBACK_URL,
                "headers": { "Authorization": CALLBACK_AUTHORIZATION },
                "body": callback_body(),
            },
        },
    });
    let resp = server
        .client
        .post(server.api_url("/v0/run"))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&admin.token),
        )
        .json(&body)
        .send()
        .await
        .expect("Request failed");
    assert_eq!(resp.status(), http::StatusCode::CREATED, "submit the run");
    let report: bencher_json::JsonReport = resp.json().await.expect("Failed to parse the report");
    let job = schema::job::table
        .inner_join(schema::report::table)
        .filter(schema::report::uuid.eq(report.uuid))
        .select(schema::job::uuid)
        .first(&mut server.db_conn())
        .expect("Failed to get the run's job");
    Submitted {
        server,
        runner,
        job,
    }
}

/// The runner claims the submitted job, which never carries the callback, and runs it to Processed.
#[expect(clippy::expect_used, clippy::panic, reason = "test helper")]
async fn process_submitted(submitted: &Submitted) {
    let Submitted {
        server,
        runner,
        job,
    } = submitted;
    let mut ws = connect_channel_ws(server, runner.uuid, runner.key.as_ref()).await;
    send_msg(
        &mut ws,
        &RunnerMessage::Ready(JsonReady::new(
            Some(PollTimeout::try_from(5).expect("Invalid poll timeout")),
            Some(runner_metadata()),
        )),
    )
    .await;
    let claimed = match ws.next().await {
        Some(Ok(Message::Text(text))) => text.to_string(),
        other => panic!("Expected the claimed job, got: {other:?}"),
    };
    for marker in [CALLBACK_URL, CALLBACK_AUTHORIZATION] {
        assert!(!claimed.contains(marker), "the runner's job holds {marker}");
    }
    assert!(
        matches!(
            serde_json::from_str(&claimed).expect("Failed to parse the claimed job"),
            ServerMessage::Job(claimed) if job_of(server, &claimed) == *job
        ),
        "the runner claims the submitted job"
    );
    send_msg(&mut ws, &RunnerMessage::Running).await;
    ack(&mut ws).await;
    send_msg(&mut ws, &completed(*job, None)).await;
    ack(&mut ws).await;
    assert_eq!(
        get_status(server, *job),
        JobStatus::Processed,
        "the job is processed"
    );
    ws.close(None).await.expect("Failed to close WebSocket");
}

// A run submitted with a callback for a paid organization delivers it, rendered, when its job is processed.
#[tokio::test]
async fn a_submitted_callback_is_delivered_when_the_job_is_processed() {
    let submitted = submit_with_callback("paid", true).await;
    assert_eq!(
        callback_state(&submitted.server, submitted.job),
        JobCallbackState::Pending
    );

    process_submitted(&submitted).await;

    assert_one_callback(&submitted.server, submitted.job, "processed").await;
}

// A run submitted with a callback and no paid plan is accepted, and nothing is sent when its job is processed.
#[tokio::test]
async fn a_skipped_callback_sends_nothing_when_the_job_is_processed() {
    let submitted = submit_with_callback("free", false).await;

    process_submitted(&submitted).await;

    let Submitted { server, job, .. } = &submitted;
    server.drain_callbacks().await;
    assert_eq!(server.callback_requests().len(), 0, "no callback is sent");
    assert_eq!(callback_state(server, *job), JobCallbackState::Skipped);
}
