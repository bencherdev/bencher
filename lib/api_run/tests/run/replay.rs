#![cfg(feature = "plus")]
#![expect(
    clippy::expect_used,
    clippy::tests_outside_test_module,
    reason = "integration test file"
)]
//! A run that is sent again with its idempotency key, as the CLI sends it when it got no answer or
//! a server error.

use std::{
    iter::repeat_with,
    sync::{
        Arc, Mutex,
        atomic::{AtomicI64, Ordering},
    },
    time::Duration,
};

use bencher_api_tests::{
    TestProject, TestServer, TestServerOptions, TestUser,
    helpers::{assert_no_open_transaction, at_the_nth, base_timestamp, panic_at_the_nth},
};
use bencher_json::{
    BmfVersion, Clock, DateTime, JobStatus, JsonReport, ReportUuid,
    project::report::{Adapter, ParseOutcome, ReportIdempotencyKey},
    system::config::JsonRateLimiting,
};
use bencher_schema::{
    context::{RateLimiting, RunClaim},
    model::project::{
        branch::version::VersionId,
        report::{QueryReport, ReportId, report_benchmark::ReportBenchmarkId},
    },
    schema,
};
use diesel::{
    ExpressionMethods as _, OptionalExtension as _, QueryDsl as _, RunQueryDsl as _,
    connection::SimpleConnection as _,
};
use http::{StatusCode, header::RETRY_AFTER};
use serde_json::{Value, json};
use tokio::{
    sync::oneshot,
    task::{JoinSet, block_in_place},
};

/// Far longer than an attempt takes to find that another one is in process.
const WAIT: Duration = Duration::from_secs(20);

// A stored run with a part of its results, or none, reads as a run without a regression.
#[tokio::test]
async fn a_run_that_failed_half_way_is_whole_once_it_is_sent_again() {
    let sender = Sender::new(TestServer::new().await).await;
    let (_, whole) = sender.stored(&sender.run("whole")).await;
    assert_eq!(whole["alerts"], 1, "{whole}");

    let mut answers = Vec::new();
    for (failed, write) in [
        (
            "first-iteration",
            "INSERT ON report_benchmark WHEN NEW.iteration = 0",
        ),
        (
            "second-iteration",
            "INSERT ON report_benchmark WHEN NEW.iteration = 1",
        ),
        ("parse", "UPDATE OF parse_outcome ON report"),
    ] {
        let run = sender.run(failed);
        // A repeat can fail as the first attempt did.
        for _ in 0..2 {
            sender.fail_once(&run, write).await;
        }

        let (_, again) = sender.stored(&run).await;
        answers.push((failed, again));
    }

    let expected = answers
        .iter()
        .map(|(failed, _)| (*failed, whole.clone()))
        .collect::<Vec<_>>();
    assert_eq!(answers, expected);
}

// The first attempt goes on after its connection broke, and the second one meets it.
#[tokio::test]
async fn a_run_sent_again_during_its_first_attempt_is_not_answered_in_part() {
    let sender = Sender::new(TestServer::new().await).await;
    let (_, whole) = sender.stored(&sender.run("main")).await;

    let run = sender.run("main");
    let first = sender.stored_beside_a_repeat(&run).await;

    assert_eq!(first, whole);
    let (_, again) = sender.stored(&run).await;
    assert_eq!(again, whole);
}

// Kills a repeat that lets the claim go before it clears and processes the results again.
#[tokio::test]
async fn a_run_sent_again_during_its_repeat_is_not_answered_in_part() {
    let sender = Sender::new(TestServer::new().await).await;
    let (_, whole) = sender.stored(&sender.run("main")).await;

    let run = sender.run("main");
    sender
        .fail_once(&run, "INSERT ON report_benchmark WHEN NEW.iteration = 1")
        .await;
    let first = sender.stored_beside_a_repeat(&run).await;

    assert_eq!(first, whole);
    let (_, again) = sender.stored(&run).await;
    assert_eq!(again, whole);
}

// Kills a repeat that takes the claim before it looks for a whole report.
#[tokio::test]
async fn a_whole_report_is_answered_also_while_another_attempt_holds_the_claim() {
    let sender = Sender::new(TestServer::new().await).await;
    let run = sender.run("main");
    let whole = sender.stored(&run).await;
    let _claim = sender.claim(&run);

    let again = sender.stored(&run).await;

    assert_eq!(again, whole);
}

// Kills a repeat that goes by what it read before it had the claim. It is stopped after that read,
// while another repeat makes the report whole.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_report_that_became_whole_before_the_claim_is_not_processed_again() {
    let sender = Sender::new(TestServer::new().await).await;
    let run = sender.run("main");
    sender
        .fail_once(&run, "INSERT ON report_benchmark WHEN NEW.iteration = 1")
        .await;
    let (stopped, stop) = oneshot::channel();
    let (go_on, wait) = oneshot::channel();
    sender.stop_the_first_read("EXISTS (SELECT `job`.`id`", move || {
        stopped.send(()).expect("The test is gone");
        block_in_place(|| wait.blocking_recv()).expect("The first repeat was not let go");
    });

    let first = tokio::spawn(sender.request(&run).send());
    tokio::time::timeout(WAIT, stop)
        .await
        .expect("The first repeat did not read the report")
        .expect("The server is gone");
    let (_, second) = sender.stored(&run).await;
    let results = sender.result_ids();
    go_on.send(()).expect("The first repeat is gone");
    let first = first
        .await
        .expect("The first repeat panicked")
        .expect("Request failed");

    assert_eq!(first.status(), StatusCode::CREATED);
    let first: JsonReport = first.json().await.expect("Failed to parse the report");
    assert_eq!(holds(&first), second);
    assert_eq!(sender.result_ids(), results);
}

// Kills a repeat that holds a connection for its reads while it waits for the writer: a restart
// sends more runs back at one time than there are connections.
#[tokio::test]
async fn more_runs_sent_again_at_once_than_connections_are_all_whole() {
    let sender = Sender::new(TestServer::new().await).await;
    let database = &sender.server.context().database;
    let connections = database.public_pool.max_size() + database.auth_pool.max_size();
    let mut requests = Vec::new();
    for n in 0..=connections {
        let run = sender.run(&format!("branch-{n}"));
        sender
            .fail_once(&run, "INSERT ON report_benchmark WHEN NEW.iteration = 1")
            .await;
        requests.push(sender.request(&run));
    }

    let answers = sender.server.send_behind_the_writer(vec![requests]).await;

    for (status, body) in answers {
        assert_eq!(status, StatusCode::CREATED, "{body}");
        let report: JsonReport = serde_json::from_str(&body).expect("Failed to parse the report");
        assert_eq!(holds(&report)["alerts"], 1, "{body}");
    }
}

// Kills a look for the key before a limit, which makes a key a way to free processing. The first
// limit is of a project's runs, and the second of its reports.
#[tokio::test]
async fn a_run_that_is_processed_again_counts_toward_the_limits() {
    for limits in [
        json!({ "project": { "runs": { "minute": 1 } } }),
        json!({ "claimed_limit": 1 }),
    ] {
        let rate_limiting: JsonRateLimiting =
            serde_json::from_value(limits.clone()).expect("Invalid limits");
        let server = TestServer::new_with_rate_limiting(RateLimiting::from(rate_limiting)).await;
        let sender = Sender::new(server).await;
        let run = sender.run("main");
        let mut does_not_parse = run.clone();
        does_not_parse["results"] = json!(["not JSON"]);

        let mut statuses = Vec::new();
        for attempt in [&does_not_parse, &does_not_parse, &run] {
            let (status, _) = sender.send(attempt).await;
            statuses.push(status);
        }

        assert_eq!(
            statuses,
            [
                StatusCode::BAD_REQUEST,
                StatusCode::TOO_MANY_REQUESTS,
                StatusCode::TOO_MANY_REQUESTS,
            ],
            "{limits}"
        );
    }
}

#[tokio::test]
async fn a_run_whose_results_do_not_parse_is_refused_again() {
    let sender = Sender::new(TestServer::new().await).await;
    let mut run = sender.run("main");
    run["results"] = json!(["not JSON"]);

    let mut statuses = Vec::new();
    for _ in 0..2 {
        let (status, _) = sender.send(&run).await;
        statuses.push(status);
    }

    assert_eq!(statuses, [StatusCode::BAD_REQUEST, StatusCode::BAD_REQUEST]);
}

// Each attempt looks for the key before the other has stored it.
#[tokio::test]
async fn two_attempts_of_a_run_side_by_side_do_not_conflict() {
    let sender = Sender::new(TestServer::new().await).await;
    let (_, whole) = sender.stored(&sender.run("main")).await;

    let run = sender.run("main");
    let mut writer = sender.server.hold_the_writer().await;
    let first = tokio::spawn(sender.request(&run).send());
    writer.until_queued(1).await;
    let mut waits = sender.server.context().database.writer_waits.subscribe();
    let queued = *waits.borrow();
    let second = sender.request(&run).send();
    let mut answer_or_wait = JoinSet::new();
    answer_or_wait.spawn(async move { Some(second.await.expect("Request failed").status()) });
    answer_or_wait.spawn(async move {
        waits
            .wait_for(|waits| *waits > queued)
            .await
            .expect("The server is gone");
        None
    });
    let mut answer = answer_or_wait.join_next().await;
    drop(writer);
    if let Some(Ok(None)) = answer {
        answer = answer_or_wait.join_next().await;
    }
    let second = answer
        .expect("The second attempt has no answer")
        .expect("The second attempt panicked")
        .expect("The second attempt still waits");
    let first = first
        .await
        .expect("The first attempt panicked")
        .expect("Request failed");

    assert_eq!(first.status(), StatusCode::CREATED);
    assert!(
        second == StatusCode::CREATED || second.is_server_error(),
        "{second}"
    );
    let (_, again) = sender.stored(&run).await;
    assert_eq!(again, whole);
}

// A stopped server writes no more than it had committed, as a request that panics does. Each stop
// is at the start of a statement of the writer, and the last is in the clear of what the attempt
// before it wrote.
#[tokio::test]
async fn a_run_that_a_stop_cut_short_is_whole_once_it_is_sent_again() {
    const REPORT: &str = "INSERT INTO `report` ";
    const ITERATION: &str = "INSERT INTO `report_benchmark` ";
    const END: &str = "UPDATE `report` SET";
    const CLEAR: &str = "DELETE FROM `metric_count_by_report`";

    let mut sender = Sender::new(TestServer::new().await).await;
    let control = sender.run("control");
    let (_, whole) = sender.stored(&control).await;
    assert_eq!(
        whole["warnings"],
        json!([
            { "resource": "fold", "action": "ignore", "count": 1 },
            { "resource": "significance", "action": "ignore", "count": 1 },
        ])
    );
    let written_whole = sender.written(&control);

    for (stop, statements, left) in [
        ("before the report", vec![(REPORT, 1)], None),
        ("after the report", vec![(ITERATION, 1)], Some((0, None))),
        (
            "between 2 iterations",
            vec![(ITERATION, 2)],
            Some((1, Some(1))),
        ),
        ("before the end", vec![(END, 1)], Some((2, Some(2)))),
        (
            "during the clear",
            vec![(END, 1), (CLEAR, 1)],
            Some((0, Some(2))),
        ),
    ] {
        let run = sender.run("main");
        for (statement, nth) in statements {
            sender.stop_at(&run, statement, nth).await;
            sender.server = sender.server.restart(TestServerOptions::default()).await;
        }
        let stopped = sender.report(&run);
        assert_eq!(
            stopped.as_ref().map(|_| sender.written(&run)),
            left.map(|(results, metrics)| (results, metrics, None)),
            "{stop}"
        );

        let (_, again) = sender.stored(&run).await;

        assert_eq!(again, whole, "{stop}");
        assert_eq!(sender.written(&run), written_whole, "{stop}");
        if let Some(stopped) = stopped {
            let report = sender.report(&run).expect("No report");
            assert_eq!(identity(&report), identity(&stopped), "{stop}");
        }
    }
}

// Kills a claim that outlives an attempt that panicked: the server was not started again.
#[tokio::test]
async fn an_attempt_that_panicked_holds_no_claim() {
    let sender = Sender::new(TestServer::new().await).await;
    let run = sender.run("main");
    sender
        .stop_at(&run, "INSERT INTO `report_benchmark` ", 2)
        .await;

    let (_, again) = sender.stored(&run).await;

    assert_eq!(again["alerts"], 1, "{again}");
}

// Without a key of its own for the reset, the one of the run holds. The second row is of a run
// whose report was stored before it failed.
#[tokio::test]
async fn a_run_sent_again_resets_its_branch_and_its_thresholds_once() {
    let sender = Sender::new(TestServer::new().await).await;
    sender.stored(&sender.run("main")).await;
    let mut limit = 10.0;
    for write in [
        "INSERT ON report",
        "INSERT ON report_benchmark WHEN NEW.iteration = 1",
    ] {
        let before = sender.heads_and_models();
        let mut run = sender.run("main");
        run["start_point"] = json!({ "reset": true });
        limit += 1.0;
        run["thresholds"]["models"][0]["model"]["upper_boundary"] = json!(limit);
        sender.fail_once(&run, write).await;

        let (_, again) = sender.stored(&run).await;

        assert_eq!(again["alerts"], 1, "{write}: {again}");
        let after = sender.heads_and_models();
        assert_eq!(after, before.map(|count| count + 1), "{write}");
    }
}

// Kills a repeat that is read at the version that the project has by then.
#[tokio::test]
async fn a_run_sent_again_is_read_at_the_version_of_its_report() {
    let sender = Sender::new(TestServer::new().await).await;
    let mut run = sender.run("main");
    if let Some(run) = run.as_object_mut() {
        run.remove("bmf_version");
    }
    sender
        .fail_once(&run, "INSERT ON report_benchmark WHEN NEW.iteration = 1")
        .await;
    diesel::update(schema::project::table)
        .set(schema::project::bmf_version.eq(BmfVersion::V0))
        .execute(&mut sender.server.db_conn())
        .expect("Failed to change the project's version");

    let (_, again) = sender.stored(&run).await;

    assert_eq!(again["alerts"], 1, "{again}");
}

// A digest that closed before the report was whole does not list the alerts, so they are dated when
// it became whole, an hour after its repeat began. The series stay active in the billing period in
// which the report was created.
#[tokio::test]
async fn the_alerts_of_a_run_sent_again_are_as_old_as_the_whole_report() {
    let now = Arc::new(AtomicI64::new(base_timestamp().timestamp()));
    let clock = Arc::clone(&now);
    let server = TestServer::new_with_options(TestServerOptions {
        clock: Some(Clock::Custom(Arc::new(move || {
            DateTime::try_from(clock.load(Ordering::Relaxed)).expect("Invalid time")
        }))),
        ..TestServerOptions::default()
    })
    .await;
    let sender = Sender::new(server).await;
    let run = sender.run("main");
    let created = now.load(Ordering::Relaxed);
    sender
        .fail_once(&run, "INSERT ON report_benchmark WHEN NEW.iteration = 1")
        .await;
    now.fetch_add(24 * 60 * 60, Ordering::Relaxed);
    let writer = Arc::clone(&sender.server.context().database.connection);
    let clock = Arc::clone(&now);
    at_the_nth(
        &mut *writer.lock().await,
        "INSERT INTO `report_benchmark` ",
        2,
        move || {
            clock.fetch_add(60 * 60, Ordering::Relaxed);
        },
    );

    sender.stored(&run).await;

    let report = sender.report(&run).expect("No report");
    assert_eq!(report.created.timestamp(), created);
    let mut conn = sender.server.db_conn();
    let alerts: Vec<DateTime> = schema::alert::table
        .select(schema::alert::created)
        .load(&mut conn)
        .expect("Failed to read the alerts");
    assert_eq!(timestamps(&alerts), [created + 25 * 60 * 60]);
    let series: Vec<DateTime> = schema::series_last_seen::table
        .select(schema::series_last_seen::last_seen)
        .load(&mut conn)
        .expect("Failed to read the series");
    assert_eq!(timestamps(&series), [created]);
}

// Kills a scan that counts the results of an attempt whose repeat then clears them, which leaves
// the changepoint one scan closer to its confirmation, and a report that no scan ever reads.
#[tokio::test]
async fn only_the_whole_report_of_a_run_waits_for_the_changepoint_task() {
    let server = TestServer::new_with_options(TestServerOptions {
        changepoints_held: true,
        ..TestServerOptions::default()
    })
    .await;
    let sender = Sender::new(server).await;
    let mut run = sender.run("main");
    run["thresholds"]["models"][0]["model"] = json!({
        "test": "changepoint",
        "max_sample_size": 50,
        "upper_boundary": 0.05,
        "significance": 0.001,
    });
    let queue = || {
        schema::changepoint_pending::table
            .select((
                schema::changepoint_pending::report_id,
                schema::changepoint_pending::stamp,
            ))
            .load::<(ReportId, i64)>(&mut sender.server.db_conn())
            .expect("Failed to read the queue")
    };
    sender
        .fail_once(&run, "INSERT ON report_benchmark WHEN NEW.iteration = 1")
        .await;
    assert_eq!(queue(), []);

    sender.stored(&run).await;

    let report = sender.report(&run).expect("No report");
    assert_eq!(queue(), [(report.id, 0)]);
}

// The job brings the results, so its report is the answer before it has any, and nothing of it is
// cleared. Another repeat that reads it at the same time is no reason to wait.
#[tokio::test]
async fn the_report_of_a_job_is_answered_at_every_state_of_the_job() {
    let sender = Sender::new(TestServer::new().await).await;
    sender.create_spec().await;
    let mut run = sender.run("main");
    run["results"] = json!([]);
    run["job"] = json!({
        "image": format!("localhost/{}@sha256:{}", sender.project.slug, "a".repeat(64)),
    });
    let (uuid, submitted) = sender.stored(&run).await;
    let report = sender.report(&run).expect("No report");
    let count = (
        schema::metric_count_by_report::report_id.eq(report.id),
        schema::metric_count_by_report::metric_count.eq(1),
    );
    diesel::insert_into(schema::metric_count_by_report::table)
        .values(count)
        .execute(&mut sender.server.db_conn())
        .expect("Failed to write a part of the results");
    let _claim = sender.claim(&run);

    for (status, outcome) in [
        (JobStatus::Pending, None),
        (JobStatus::Claimed, None),
        (JobStatus::Running, None),
        (JobStatus::Completed, None),
        (JobStatus::Failed, Some(ParseOutcome::Failed)),
        (JobStatus::Canceled, None),
        (JobStatus::Unknown, None),
    ] {
        let mut conn = sender.server.db_conn();
        diesel::update(schema::job::table)
            .set(schema::job::status.eq(status))
            .execute(&mut conn)
            .expect("Failed to move the job");
        diesel::update(schema::report::table)
            .set(schema::report::parse_outcome.eq(outcome))
            .execute(&mut conn)
            .expect("Failed to set the outcome");

        let (again, held) = sender.stored(&run).await;

        assert_eq!(again, uuid, "{status:?}");
        assert_eq!(held["warnings"], submitted["warnings"], "{status:?}");
        assert_eq!(sender.written(&run), (0, Some(1), outcome), "{status:?}");
    }
}

// A report from before the version and the outcome of its parse were stored has neither.
#[tokio::test]
async fn a_report_without_a_version_is_answered_as_it_is() {
    let sender = Sender::new(TestServer::new().await).await;
    let run = sender.run("main");
    let (uuid, _) = sender.stored(&run).await;
    let mut conn = sender.server.db_conn();
    diesel::update(schema::report::table)
        .set((
            schema::report::bmf_version.eq(None::<BmfVersion>),
            schema::report::resolved_adapter.eq(None::<Adapter>),
            schema::report::parse_outcome.eq(None::<ParseOutcome>),
        ))
        .execute(&mut conn)
        .expect("Failed to age the report");
    conn.batch_execute("DELETE FROM report_benchmark WHERE iteration = 1")
        .expect("Failed to delete an iteration");

    let (again, _) = sender.stored(&run).await;

    assert_eq!(again, uuid);
    assert_eq!(sender.written(&run), (1, Some(2), None));
}

// Kills a claim by the key alone, which refuses the run of the other project.
#[tokio::test]
async fn runs_of_2_projects_with_the_same_key_do_not_meet() {
    let sender = Sender::new(TestServer::new().await).await;
    let org = sender.server.create_org(&sender.user, "Other Org").await;
    let other = sender
        .server
        .create_project(&sender.user, &org, "Other Project")
        .await;
    let run = sender.run("main");
    let mut other_run = run.clone();
    other_run["project"] = json!(other.slug);

    let answers = sender
        .server
        .send_behind_the_writer(vec![
            vec![sender.request(&run)],
            vec![sender.request(&other_run)],
        ])
        .await;

    let uuids = answers
        .iter()
        .map(|(status, body)| {
            assert_eq!(*status, StatusCode::CREATED, "{body}");
            serde_json::from_str::<JsonReport>(body)
                .expect("Failed to parse the report")
                .uuid
        })
        .collect::<Vec<_>>();
    assert_ne!(uuids.first(), uuids.last());
}

struct Sender {
    server: TestServer,
    user: TestUser,
    project: TestProject,
}

impl Sender {
    async fn new(server: TestServer) -> Self {
        let user = server.signup("Replay User", "replay@example.com").await;
        let org = server.create_org(&user, "Replay Org").await;
        let project = server.create_project(&user, &org, "Replay Project").await;
        Self {
            server,
            user,
            project,
        }
    }

    /// A run with a new key: 2 iterations, of which the second raises an alert, a warning of the
    /// submit, for the significance, and one of the results, for the fold.
    fn run(&self, branch: &str) -> Value {
        let iteration = |latency: f64| json!({ "bench": [{ "measures": { "latency": { "value": latency } } }] });
        json!({
            "project": self.project.slug,
            "idempotency_key": uuid::Uuid::new_v4(),
            "branch": branch,
            "testbed": "localhost",
            "thresholds": { "models": [{
                "measure": "latency",
                "metric": "value",
                "model": { "test": "static", "upper_boundary": 10.0, "significance": 0.01 },
            }] },
            "start_time": "2024-01-01T00:00:00Z",
            "end_time": "2024-01-01T00:01:00Z",
            "results": [iteration(1.0).to_string(), iteration(20.0).to_string()],
            "bmf_version": 1,
            "settings": { "fold": "min" },
        })
    }

    fn request(&self, run: &Value) -> reqwest::RequestBuilder {
        self.server
            .client
            .post(self.server.api_url("/v0/run"))
            .header(
                bencher_json::AUTHORIZATION,
                bencher_json::bearer_header(&self.user.token),
            )
            .json(run)
    }

    /// Send a run that a busy database fails at `write`, and which then is no longer busy.
    async fn fail_once(&self, run: &Value, write: &str) {
        let mut conn = self.server.db_conn();
        conn.batch_execute(&format!(
            "CREATE TRIGGER busy BEFORE {write} \
             BEGIN SELECT RAISE(ABORT, 'database is locked'); END"
        ))
        .expect("Failed to create the trigger");
        let (status, body) = self.send(run).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{write}: {body}");
        conn.batch_execute("DROP TRIGGER busy")
            .expect("Failed to drop the trigger");
    }

    /// Send a run that panics as the server's writer starts the `nth` of its statements that hold
    /// `statement`.
    async fn stop_at(&self, run: &Value, statement: &'static str, nth: usize) {
        let writer = Arc::clone(&self.server.context().database.connection);
        panic_at_the_nth(&mut *writer.lock().await, statement, nth);
        let answer = self.request(run).send().await;
        assert!(
            answer
                .as_ref()
                .map_or(true, |answer| answer.status().is_server_error()),
            "{answer:?}"
        );
        assert_no_open_transaction(&mut *writer.lock().await);
    }

    /// Send a run, and send it again while that attempt is between its first write and its second:
    /// the report's row and its results, or 2 steps of the clear. The second attempt is refused.
    /// Returns what the answer to the first one [`holds`].
    async fn stored_beside_a_repeat(&self, run: &Value) -> Value {
        let mut before_the_write = self.server.hold_the_writer().await;
        let first = tokio::spawn(self.request(run).send());
        before_the_write.until_queued(1).await;
        // The writer is a FIFO lock, so this hold begins after the first write.
        let (after_the_write, ()) = tokio::join!(self.server.hold_the_writer(), async {
            drop(before_the_write);
        });
        // An attempt that writes waits for the hold, which ends only after it.
        let second = tokio::time::timeout(WAIT, self.request(run).send())
            .await
            .expect("The second attempt writes beside the first")
            .expect("Request failed");
        drop(after_the_write);
        let first = first
            .await
            .expect("The first attempt panicked")
            .expect("Request failed");

        let status = second.status();
        let retry_after = second.headers().contains_key(RETRY_AFTER);
        let body = second.text().await.expect("Failed to read the body");
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
        assert!(retry_after, "No Retry-After header: {body}");
        assert!(body.contains("server_busy"), "{body}");
        assert!(body.contains("still in process"), "{body}");
        assert_eq!(first.status(), StatusCode::CREATED, "the first attempt");
        holds(&first.json().await.expect("Failed to parse the report"))
    }

    /// Call `act` as the first of the server's reads that hold `statement` starts.
    fn stop_the_first_read<F>(&self, statement: &'static str, act: F)
    where
        F: FnOnce() + Send + 'static,
    {
        let act = Arc::new(Mutex::new(Some(act)));
        let database = &self.server.context().database;
        for pool in [&database.public_pool, &database.auth_pool] {
            let connections = usize::try_from(pool.max_size()).expect("Too many connections");
            let mut conns = repeat_with(|| pool.get().expect("Failed to get a connection"))
                .take(connections)
                .collect::<Vec<_>>();
            for conn in &mut conns {
                let act = Arc::clone(&act);
                at_the_nth(conn, statement, 1, move || {
                    let act = act.lock().expect("Another read panicked").take();
                    if let Some(act) = act {
                        act();
                    }
                });
            }
        }
    }

    /// Claim the run, as another attempt at it does.
    fn claim(&self, run: &Value) -> RunClaim {
        let report = self.report(run).expect("No report");
        self.server
            .context()
            .processing_runs
            .claim((report.project_id, idempotency_key(run)))
            .expect("The run is claimed")
    }

    /// The rows of all results that the server holds.
    fn result_ids(&self) -> Vec<ReportBenchmarkId> {
        schema::report_benchmark::table
            .order(schema::report_benchmark::id)
            .select(schema::report_benchmark::id)
            .load(&mut self.server.db_conn())
            .expect("Failed to read the results")
    }

    /// The report that holds the key of the run.
    fn report(&self, run: &Value) -> Option<QueryReport> {
        schema::report::table
            .filter(schema::report::idempotency_key.eq(idempotency_key(run)))
            .first(&mut self.server.db_conn())
            .optional()
            .expect("Failed to read the report")
    }

    /// How many results and metrics the run's report has, and how it says that they parsed.
    fn written(&self, run: &Value) -> (i64, Option<i32>, Option<ParseOutcome>) {
        let report = self.report(run).expect("No report");
        let mut conn = self.server.db_conn();
        let results = schema::report_benchmark::table
            .filter(schema::report_benchmark::report_id.eq(report.id))
            .count()
            .get_result(&mut conn)
            .expect("Failed to count the results");
        let metrics = schema::metric_count_by_report::table
            .filter(schema::metric_count_by_report::report_id.eq(report.id))
            .select(schema::metric_count_by_report::metric_count)
            .first(&mut conn)
            .optional()
            .expect("Failed to read the count of metrics");
        (results, metrics, report.parse_outcome)
    }

    /// How many heads and threshold models the server holds.
    fn heads_and_models(&self) -> [i64; 2] {
        let mut conn = self.server.db_conn();
        [
            schema::head::table.count().get_result(&mut conn),
            schema::model::table.count().get_result(&mut conn),
        ]
        .map(|count| count.expect("Failed to count"))
    }

    /// Create the spec that a job without one takes.
    async fn create_spec(&self) {
        let response = self
            .server
            .client
            .post(self.server.api_url("/v0/specs"))
            .header(
                bencher_json::AUTHORIZATION,
                bencher_json::bearer_header(&self.user.token),
            )
            .json(&json!({
                "name": "Replay Spec",
                "os": "linux",
                "architecture": "x86_64",
                "cpu": 2,
                "memory": 0x0001_0000_0000i64,
                "disk": 0x0002_8000_0000i64,
                "fallback": true,
            }))
            .send()
            .await
            .expect("Request failed");
        assert_eq!(response.status(), StatusCode::CREATED, "the spec");
    }

    async fn send(&self, run: &Value) -> (StatusCode, String) {
        let resp = self.request(run).send().await.expect("Request failed");
        let status = resp.status();
        (status, resp.text().await.expect("Failed to read the body"))
    }

    /// The report's UUID and what it [`holds`].
    async fn stored(&self, run: &Value) -> (ReportUuid, Value) {
        let (status, body) = self.send(run).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        let report: JsonReport = serde_json::from_str(&body).expect("Failed to parse the report");
        (report.uuid, holds(&report))
    }
}

fn idempotency_key(run: &Value) -> ReportIdempotencyKey {
    serde_json::from_value(run["idempotency_key"].clone()).expect("Invalid key")
}

/// What makes 2 reads of a report those of the same one.
fn identity(report: &QueryReport) -> (ReportId, ReportUuid, VersionId, i64) {
    let created = report.created.timestamp();
    (report.id, report.uuid, report.version_id, created)
}

fn timestamps(times: &[DateTime]) -> Vec<i64> {
    times.iter().map(DateTime::timestamp).collect()
}

/// What the report has of its run, without what differs between 2 reports of the same results.
fn holds(report: &JsonReport) -> Value {
    let results = report
        .results
        .iter()
        .flatten()
        .map(|iteration| {
            iteration
                .iter()
                .flat_map(|result| &result.measures)
                .flat_map(|measure| &measure.metrics)
                .map(|metric| metric.value)
                .collect::<Vec<_>>()
        })
        .collect::<Vec<_>>();
    json!({
        "results": results,
        "alerts": report.counts.alerts.total,
        "warnings": report.warnings,
        "parse_outcome": report.parse_outcome,
    })
}
