#![expect(
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "integration test file"
)]
//! A job's results reach the steps of its project's setup.

use bencher_api_tests::{
    TestClock, TestProject, TestServer, TestServerOptions, TestUser, helpers::setup_approval,
};
use bencher_json::{
    DateTime, JobStatus, JobUuid, JsonReport, JsonRunnerKey, SpecUuid,
    runner::{JsonIterationOutput, JsonJobOutput},
};
use bencher_schema::{
    model::{
        project::{project_setup::SetupProgress, report::ReportId},
        runner::reprocess_completed_jobs,
    },
    schema,
};
use diesel::{
    ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _, SelectableHelper as _,
    connection::SimpleConnection as _,
};
use http::StatusCode;

use super::{
    common::{
        associate_runner_spec, create_runner, get_runner_id, insert_test_spec, recv_server_msg,
        send_runner_msg, set_job_status, start_via_channel,
    },
    get_status,
};
use api_runners::{RunnerMessage, ServerMessage};

/// A project that its admin has set up now, and a runner that takes its jobs.
struct SetUp {
    server: TestServer,
    clock: TestClock,
    admin: TestUser,
    project: TestProject,
    spec: SpecUuid,
    runner: JsonRunnerKey,
}

impl SetUp {
    async fn new() -> Self {
        let clock = TestClock::new(DateTime::TEST);
        let server = TestServer::new_with_options(TestServerOptions {
            clock: Some(clock.clock()),
            ..TestServerOptions::default()
        })
        .await;
        let admin = server.signup("Admin", "ws-set-up@example.com").await;
        let org = server.create_org(&admin, "Ws Set Up").await;
        let project = server.create_project(&admin, &org, "Ws set up proj").await;
        let runner = create_runner(&server, &admin.token, "Runner").await;
        let (spec, spec_id) = insert_test_spec(&server);
        associate_runner_spec(&server, get_runner_id(&server, runner.uuid), spec_id);
        let set_up = Self {
            server,
            clock,
            admin,
            project,
            spec,
            runner,
        };
        setup_approval(&set_up.server, &set_up.project, &set_up.admin, None)
            .replace(&mut set_up.server.db_conn())
            .expect("Failed to write the setup");
        set_up
    }

    /// Submit a run of the base branch, or of a pull request that is compared with it, whose job a
    /// runner has not taken yet.
    async fn submit(&self, is_pull_request: bool) -> Submitted {
        let slug: &str = self.project.slug.as_ref();
        let mut run = serde_json::json!({
            "project": slug,
            "branch": "main",
            "testbed": "localhost",
            "start_time": "2024-01-01T00:00:00Z",
            "end_time": "2024-01-01T00:01:00Z",
            "results": [],
            "bmf_version": 1,
            "job": {
                "image": format!("localhost/{slug}@sha256:{}", "a".repeat(64)),
                "spec": self.spec,
            },
        });
        if is_pull_request {
            let pull_request = serde_json::json!({
                "branch": "feature",
                "start_point": { "branch": "main", "reset": true },
                "thresholds": { "models": [{
                    "measure": "latency",
                    "metric": "value",
                    "model": { "test": "percentage", "upper_boundary": 0.05 },
                }] },
                "context": { "bencher.dev/v0/ci/pull_request": "7" },
            });
            for (field, value) in pull_request.as_object().expect("An object") {
                run[field] = value.clone();
            }
        }
        let response = self
            .server
            .client
            .post(self.server.api_url("/v0/run"))
            .header(
                bencher_json::AUTHORIZATION,
                bencher_json::bearer_header(&self.admin.token),
            )
            .json(&run)
            .send()
            .await
            .expect("Request failed");
        assert_eq!(response.status(), StatusCode::CREATED, "POST the run");
        let report: JsonReport = response.json().await.expect("Invalid report");
        Submitted {
            report: schema::report::table
                .filter(schema::report::uuid.eq(report.uuid))
                .select(schema::report::id)
                .first(&mut self.server.db_conn())
                .expect("No report"),
            job: report.job.expect("No job"),
        }
    }

    /// Run the job of the only submitted run through the channel.
    async fn complete(&self, results: Vec<JsonIterationOutput>) {
        let (mut ws, claimed) =
            start_via_channel(&self.server, self.runner.uuid, self.runner.key.as_ref(), 1).await;
        let job = claimed.expect("No job").uuid;
        send_runner_msg(&mut ws, &RunnerMessage::Completed { job, results }).await;
        let answer = recv_server_msg(&mut ws).await;
        assert!(matches!(answer, ServerMessage::Ack { .. }), "{answer:?}");
        ws.close(None).await.expect("Failed to close WebSocket");
    }

    /// Start the server after a runner's results arrived and before they were processed.
    async fn restart_with(&self, job: JobUuid, results: Vec<JsonIterationOutput>) -> JobStatus {
        let output = JsonJobOutput {
            results,
            error: None,
            missing_profile: None,
            profile_exit_code: None,
        };
        self.server
            .context()
            .oci_storage()
            .job_output()
            .put(self.project.uuid, job, &output)
            .await
            .expect("Failed to store job output");
        set_job_status(&self.server, job, JobStatus::Completed);
        let log = slog::Logger::root(slog::Discard, slog::o!());
        reprocess_completed_jobs(&log, self.server.context())
            .await
            .expect("the recovery ends");
        get_status(&self.server, job)
    }

    /// When the baseline and Checked were reached, and by which reports.
    fn reached(&self) -> [Step; 2] {
        let progress = schema::project_setup::table
            .select(SetupProgress::as_select())
            .first(&mut self.server.db_conn())
            .expect("No setup");
        [
            progress.baseline.zip(progress.baseline_report_id),
            progress.checked.zip(progress.checked_report_id),
        ]
    }
}

type Step = Option<(DateTime, ReportId)>;

struct Submitted {
    report: ReportId,
    job: JobUuid,
}

/// An iteration for each value of the benchmark's latency.
fn latencies(values: &[f64]) -> Vec<JsonIterationOutput> {
    values
        .iter()
        .map(|value| JsonIterationOutput {
            exit_code: 0,
            stdout: Some(format!(
                r#"{{ "bench": [{{ "measures": {{ "latency": {{ "value": {value} }} }} }}] }}"#
            )),
            stderr: None,
            output: None,
            failed_artifacts: None,
            counters: None,
        })
        .collect()
}

// Kills: a job that reaches a step when it is submitted or claimed, one that never does, and one with
// no result that does.
#[tokio::test]
async fn a_job_reaches_the_steps_of_a_setup_with_its_results() {
    let set_up = SetUp::new().await;
    set_up.clock.advance(1);
    set_up.submit(false).await;
    set_up.complete(Vec::new()).await;
    assert_eq!(set_up.reached(), [None, None]);

    let base = set_up.submit(false).await;
    assert_eq!(set_up.reached(), [None, None]);
    set_up.clock.advance(1);
    set_up.complete(latencies(&[100.0])).await;
    let baseline = Some((set_up.clock.now(), base.report));
    assert_eq!(set_up.reached(), [baseline, None]);

    let pull_request = set_up.submit(true).await;
    assert_eq!(set_up.reached(), [baseline, None]);
    set_up.clock.advance(1);
    set_up.complete(latencies(&[101.0])).await;
    let checked = Some((set_up.clock.now(), pull_request.report));
    assert_eq!(set_up.reached(), [baseline, checked]);
}

// A job's report loses what it holds when a later iteration fails. Kills: a step that is reached by a
// report which then holds nothing.
#[tokio::test]
async fn a_job_in_part_reaches_nothing() {
    let set_up = SetUp::new().await;
    let fail_second = "CREATE TRIGGER fail_second BEFORE INSERT ON report_benchmark \
        WHEN NEW.iteration = 1 BEGIN SELECT RAISE(ABORT, 'injected'); END";
    let conn = &mut set_up.server.db_conn();
    let mut baseline = None;
    for is_pull_request in [false, true] {
        conn.batch_execute(fail_second)
            .expect("Failed to break the write");
        set_up.clock.advance(1);
        let run = set_up.submit(is_pull_request).await;
        let status = set_up
            .restart_with(run.job, latencies(&[100.0, 101.0]))
            .await;
        assert_eq!(status, JobStatus::Failed);
        assert_eq!(set_up.reached(), [baseline, None]);
        conn.batch_execute("DROP TRIGGER fail_second")
            .expect("Failed to mend the write");

        let run = set_up.submit(is_pull_request).await;
        let status = set_up
            .restart_with(run.job, latencies(&[100.0, 101.0]))
            .await;
        assert_eq!(status, JobStatus::Processed);
        let step = Some((set_up.clock.now(), run.report));
        if is_pull_request {
            assert_eq!(set_up.reached(), [baseline, step]);
        } else {
            baseline = step;
            assert_eq!(set_up.reached(), [baseline, None]);
        }
    }
}

// Kills: a step that moves when a restart finds its job not yet marked as processed.
#[tokio::test]
async fn a_job_that_a_restart_processes_again_reaches_a_step_once() {
    let set_up = SetUp::new().await;
    let mut expected = [None, None];
    for (index, is_pull_request) in [false, true].into_iter().enumerate() {
        set_up.clock.advance(1);
        let run = set_up.submit(is_pull_request).await;
        set_up.restart_with(run.job, latencies(&[100.0])).await;
        expected[index] = Some((set_up.clock.now(), run.report));
        assert_eq!(set_up.reached(), expected);
        set_up.clock.advance(1);
        let status = set_up.restart_with(run.job, latencies(&[100.0])).await;
        assert_eq!(status, JobStatus::Processed);
        assert_eq!(set_up.reached(), expected);
    }
}

// Kills: a job that fails, or loses its results, because its project's setup cannot be written.
#[tokio::test]
async fn a_setup_that_fails_costs_no_job_its_results() {
    for broken in [
        "CREATE TRIGGER fail_setup BEFORE UPDATE ON project_setup \
            BEGIN SELECT RAISE(ABORT, 'injected'); END",
        r#"UPDATE project_setup SET refusal = '{"request":"unknown","code":"rate_limited","at":0}'"#,
    ] {
        let set_up = SetUp::new().await;
        let conn = &mut set_up.server.db_conn();
        conn.batch_execute(broken)
            .expect("Failed to break the setup");
        set_up.clock.advance(1);
        let run = set_up.submit(false).await;
        let status = set_up.restart_with(run.job, latencies(&[100.0])).await;
        assert_eq!(status, JobStatus::Processed, "{broken}");
        let metrics: i64 = schema::metric::table
            .inner_join(schema::report_benchmark::table)
            .filter(schema::report_benchmark::report_id.eq(run.report))
            .count()
            .get_result(conn)
            .expect("Failed to count the metrics");
        assert_eq!(metrics, 1, "{broken}");
        let baseline: Option<DateTime> = schema::project_setup::table
            .select(schema::project_setup::baseline)
            .first(conn)
            .expect("No setup");
        assert_eq!(baseline, None, "{broken}");
    }
}
