//! Each time a job's runner minutes are billed, its organization's ledger records them, whatever
//! becomes of the job, its report, and the post to Stripe.

use bencher_api_tests::{
    LogCapture,
    helpers::insert_metered_plan,
    license::stripe_cloud,
    stripe_stub::{self as stub, NOW, StripeStub, StubObjects, pro_item},
};
use bencher_json::organization::plan::RUNNER_MINUTES_METER_NAME;
use bencher_schema::{context::Messenger, model::runner::reprocess_completed_jobs};
use futures::FutureExt as _;

use super::*;

/// A job that completes, one that fails, and one that is canceled each record the minutes they
/// post to Stripe, at the time Stripe is given, and usage counts them while the job still runs.
///
/// Kills: minutes counted only once a job's results are processed, a row that holds the job's total
/// in place of what is new, a row for a heartbeat that bills nothing, and a post at another time
/// than its row's.
#[tokio::test]
async fn every_outcome_records_the_minutes_it_posts() {
    let (lab, stub) = cloud_lab("minutes-outcomes", Some("active")).await;
    let mut runner = lab.runner("Runner").await;
    let ends: [(JobStatus, End); 3] = [
        (JobStatus::Processed, |job| RunnerMessage::Completed {
            job,
            results: vec![bmf(1.0)],
        }),
        (JobStatus::Failed, |job| RunnerMessage::Failed {
            job,
            results: Vec::new(),
            error: "exited with 1".to_owned(),
            error_code: None,
        }),
        (JobStatus::Canceled, |job| RunnerMessage::Canceled { job }),
    ];

    let mut billed = Vec::new();
    for (status, end) in ends {
        let job = lab.job(Job::plus());
        let execution = runner.claim().await;
        runner.running().await;
        lab.advance(30);
        runner.send(RunnerMessage::Heartbeat).await;
        billed.push((1, lab.now()));
        lab.advance(10);
        runner.send(RunnerMessage::Heartbeat).await;
        assert_eq!(get_status(&lab.server, job), JobStatus::Running);
        assert_eq!(lab.recorded(), billed, "before it is {status}");
        assert_eq!(lab.minutes_used().await, total(&billed));

        lab.advance(90);
        runner.send(end(execution.uuid)).await;
        billed.push((2, lab.now()));
        assert_eq!(get_status(&lab.server, job), status);
        assert_eq!(lab.recorded(), billed, "once it is {status}");
        assert_eq!(lab.minutes_used().await, total(&billed));
        assert_eq!(posted(&stub), billed, "once it is {status}");
    }
}

/// A job's minutes stay in its organization's usage once its report, and the job with it, is
/// deleted.
#[tokio::test]
async fn a_deleted_report_keeps_its_minutes() {
    let (lab, _stub) = cloud_lab("minutes-deleted", Some("active")).await;
    let job = lab.job(Job::plus());
    let mut runner = lab.runner("Runner").await;
    let execution = runner.claim().await;
    runner.running().await;
    lab.advance(70);
    runner.complete(execution.uuid, 1.0).await;
    assert_eq!(lab.minutes_used().await, 2);

    lab.delete_report(job);
    assert_eq!(lab.minutes_used().await, 2);
}

/// A job's minutes are recorded with no plan to post them to: on Self-Hosted, on Bencher Cloud's
/// Free plan, and while a subscription is past due.
#[tokio::test]
async fn minutes_with_no_active_plan_are_recorded_and_not_posted() {
    let (free, free_stub) = cloud_lab("minutes-free", None).await;
    let (past_due, past_due_stub) = cloud_lab("minutes-past-due", Some("past_due")).await;
    for (lab, stub) in [
        (Lab::new("minutes-self-hosted").await, None),
        (free, Some(free_stub)),
        (past_due, Some(past_due_stub)),
    ] {
        lab.job(Job::free());
        let mut runner = lab.runner("Runner").await;
        let execution = runner.claim().await;
        runner.running().await;
        lab.advance(70);
        runner.complete(execution.uuid, 1.0).await;

        assert_eq!(lab.recorded(), vec![(2, lab.now())], "{}", lab.label);
        if let Some(stub) = stub {
            assert_eq!(posted(&stub), Vec::new(), "{}", lab.label);
        }
    }
}

/// A runner that disconnects partway through a minute has that minute recorded and posted, though
/// it sent no message to bill it on.
#[tokio::test]
async fn a_disconnect_bills_the_partial_minute() {
    let (lab, stub) = cloud_lab("minutes-disconnect", Some("active")).await;
    lab.job(Job::plus());
    let mut runner = lab.runner("Runner").await;
    runner.claim().await;
    runner.running().await;
    lab.advance(30);
    runner.send(RunnerMessage::Heartbeat).await;
    let mut billed = vec![(1, lab.now())];
    assert_eq!(posted(&stub), billed);

    lab.advance(40);
    runner.disconnect().await;
    billed.push((1, lab.now()));
    until("the partial minute is posted", || posted(&stub).len() > 1).await;
    assert_eq!(posted(&stub), billed);
    assert_eq!(lab.recorded(), billed);
}

/// A runner that is lost partway through a minute, whether its connection breaks or it says nothing
/// more, has that minute recorded and posted too.
#[tokio::test]
async fn a_lost_runner_bills_the_partial_minute() {
    for silent in [false, true] {
        let label = format!("minutes-lost-{silent}");
        let (lab, stub) = cloud_lab(&label, Some("active")).await;
        lab.job(Job::plus());
        let mut runner = lab.runner("Runner").await;
        runner.claim().await;
        runner.running().await;
        lab.advance(30);
        runner.send(RunnerMessage::Heartbeat).await;
        let mut billed = vec![(1, lab.now())];
        assert_eq!(posted(&stub), billed, "silent: {silent}");

        lab.advance(40);
        billed.push((1, lab.now()));
        if silent {
            runner.go_silent().await;
        } else {
            runner.reset();
            until("the partial minute is posted", || posted(&stub).len() > 1).await;
        }
        assert_eq!(posted(&stub), billed, "silent: {silent}");
        assert_eq!(lab.recorded(), billed, "silent: {silent}");
    }
}

/// The minutes of an iteration that could not be recorded at its end are claimed when its runner
/// sends the result again, though the job's next iteration is already out with another runner, which
/// then bills its own time.
///
/// Kills: a final bill that only the job's last execution may claim.
#[tokio::test]
async fn an_earlier_iteration_bills_while_a_later_one_is_out() {
    let (lab, stub) = cloud_lab("minutes-earlier", Some("active")).await;
    let job = lab.job(Job::plus().iterations(2));
    let mut first = lab.runner("First").await;
    let earlier = first.claim().await;
    first.running().await;
    lab.advance(70);
    lab.fail_inserts("runner_minute", true);
    first.complete(earlier.uuid, 1.0).await;
    lab.fail_inserts("runner_minute", false);
    assert_eq!(lab.recorded(), Vec::new());

    let mut second = lab.runner("Second").await;
    let later = second.claim().await;
    assert_eq!(lab.executions(job).len(), 2);
    lab.advance(100);
    first.resend(completed(earlier.uuid)).await;
    let mut billed = vec![(2, lab.now())];
    assert_eq!(lab.recorded(), billed);
    assert_eq!(posted(&stub), billed);

    second.running().await;
    lab.advance(60);
    second.complete(later.uuid, 2.0).await;
    billed.push((1, lab.now()));
    assert_eq!(lab.recorded(), billed);
    assert_eq!(posted(&stub), billed);
}

/// A claim of minutes that panics between its 2 writes is rolled back, and the job's result bills them.
///
/// Kills: a claim that leaves its transaction open on the writer connection, which every later write
/// joins and none commits.
#[tokio::test]
async fn a_claim_that_panics_is_rolled_back() {
    let (lab, stub) = cloud_lab("minutes-panic", Some("active")).await;
    let job = lab.job(Job::plus());
    let mut runner = lab.runner("Runner").await;
    let execution = runner.claim().await;
    runner.running().await;
    lab.advance(10);

    lab.panic_at_the_next("INSERT INTO `runner_minute`").await;
    runner.send_only(RunnerMessage::Heartbeat).await;
    runner.closed().await;
    lab.assert_rolled_back(job, JobStatus::Running).await;
    assert_eq!(lab.billed_minutes(job), None);
    assert_eq!(lab.recorded(), Vec::new());

    let mut runner = runner.reconnect(&lab).await;
    runner.resend(completed(execution.uuid)).await;
    let billed = vec![(1, lab.now())];
    assert_eq!(lab.recorded(), billed);
    assert_eq!(posted(&stub), billed);
}

/// When the ledger cannot be written, the job is not billed either, and it goes on: its heartbeat
/// moves, and the next one bills the same minute. Only the first failure is reported as one. At a
/// job's end the results still land. When the job cannot be written either, the channel closes.
///
/// Kills: a claim that commits without its row, a post of minutes that no row holds, a failed row
/// that ends the channel or the job, or leaves the job's heartbeat behind, a report for each
/// heartbeat, and a failed heartbeat that is acknowledged.
#[tokio::test]
async fn a_failed_record_leaves_the_minute_to_the_next_heartbeat() {
    let log = LogCapture::default();
    let (lab, stub) = cloud_lab_with_log("minutes-failed", Some("active"), Some(&log)).await;
    let job = lab.job(Job::plus());
    let mut runner = lab.runner("Runner").await;
    let execution = runner.claim().await;
    runner.running().await;

    lab.fail_inserts("runner_minute", true);
    for repeats in 0..2 {
        lab.advance(10);
        let ack = runner.send(RunnerMessage::Heartbeat).await;
        assert!(matches!(ack, ServerMessage::Ack { .. }), "{ack:?}");
        assert_eq!(lab.last_heartbeat(job), Some(lab.now()));
        assert_eq!(lab.billed_minutes(job), None);
        assert_eq!(lab.recorded(), Vec::new());
        assert_eq!(posted(&stub), Vec::new());
        assert_eq!(logged(&log, "Failed to claim runner minutes"), 1);
        assert_eq!(
            logged(&log, "Failed again to claim runner minutes"),
            repeats
        );
    }

    lab.advance(10);
    lab.fail_inserts("runner_minute", false);
    runner.send(RunnerMessage::Heartbeat).await;
    let billed = vec![(1, lab.now())];
    assert_eq!(lab.billed_minutes(job), Some(1));
    assert_eq!(lab.recorded(), billed);
    assert_eq!(posted(&stub), billed);

    lab.advance(60);
    lab.fail_inserts("runner_minute", true);
    runner.complete(execution.uuid, 1.0).await;
    assert_eq!(get_status(&lab.server, job), JobStatus::Processed);
    assert_eq!(lab.billed_minutes(job), Some(1));
    assert_eq!(lab.recorded(), billed);
    assert_eq!(posted(&stub), billed);

    lab.job(Job::plus());
    runner.claim().await;
    runner.running().await;
    lab.advance(10);
    lab.fail_job_heartbeats();
    runner.send_only(RunnerMessage::Heartbeat).await;
    runner.closed().await;
    assert_eq!(lab.recorded(), billed);
    assert_eq!(posted(&stub), billed);
}

/// Stripe is given the time of the row, however long the post takes to go out.
///
/// Kills: a post that reads the clock again, or leaves the time to Stripe.
#[tokio::test]
async fn a_late_post_carries_the_time_of_its_row() {
    let (lab, stub) = cloud_lab("minutes-late", Some("active")).await;
    lab.job(Job::plus());
    let mut runner = lab.runner("Runner").await;
    runner.claim().await;
    runner.running().await;
    lab.advance(10);
    let billed = vec![(1, lab.now())];

    // The first post waits for the subscription to be read, and the clock moves meanwhile.
    stub.hold();
    let before = stub.requests().len();
    runner.send_only(RunnerMessage::Heartbeat).await;
    until("the subscription is read", || {
        stub.requests().len() > before
    })
    .await;
    assert_eq!(posted(&stub), Vec::new(), "the subscription is read first");
    lab.advance(45);
    stub.release();
    runner.recv().await;

    assert_eq!(lab.recorded(), billed);
    assert_eq!(posted(&stub), billed);
}

/// A run whose `Running` the server never read is billed whole, from when it was sent, once its result
/// lands: 1 row and 1 post, with the same minutes and time. The result sent again bills nothing.
///
/// Kills: a run that is free, or billed from its result alone, because its `Running` was lost, and a
/// second bill for a result that its runner sends twice.
#[tokio::test]
async fn a_run_whose_running_was_lost_is_billed_whole_and_once() {
    for reconnects in [false, true] {
        let label = format!("minutes-unread-{reconnects}");
        let (lab, stub) = cloud_lab(&label, Some("active")).await;
        lab.job(Job::plus().iterations(2));
        let mut runner = lab.runner("Runner").await;
        let mut billed = Vec::new();
        // The 90 seconds of the first run are 2 minutes, and the 50 of the second make 3.
        for (value, seconds, minutes) in [(1.0, 90, 2), (2.0, 50, 1)] {
            let execution = runner.claim().await;
            if reconnects {
                runner = runner.reconnect(&lab).await;
            }
            lab.advance(seconds);
            let completed = RunnerMessage::Completed {
                job: execution.uuid,
                results: vec![bmf(value)],
            };
            runner.resend(completed.clone()).await;
            billed.push((minutes, lab.now()));
            assert_eq!(lab.recorded(), billed, "reconnects: {reconnects}");
            assert_eq!(posted(&stub), billed, "reconnects: {reconnects}");

            lab.advance(100);
            runner = runner.reconnect(&lab).await;
            runner.resend(completed).await;
            assert_eq!(lab.recorded(), billed, "sent again");
            assert_eq!(posted(&stub), billed, "sent again");
        }
    }
}

/// The processing of 2 jobs of 1 organization panics before the server bills their last minutes. A
/// look or a start then gives both jobs their outcome and bills nothing. Each runner had no answer,
/// so it sends its result again, which bills the minutes of its job, once.
///
/// Kills: a recovery that bills, minutes that nothing bills once the recovery has processed their
/// job, and a second bill for a result that its runner sends twice.
#[tokio::test]
async fn a_job_that_the_recovery_processed_is_billed_once() {
    for at_start in [false, true] {
        let label = format!("minutes-recovered-{at_start}");
        let (lab, stub) = cloud_lab(&label, Some("active")).await;
        let mut runs = Vec::new();
        for name in ["First", "Second"] {
            let job = lab.job(Job::plus());
            let mut runner = lab.runner(name).await;
            let execution = runner.claim().await.uuid;
            runner.running().await;
            runs.push((job, runner, execution));
        }
        lab.advance(90);
        for (job, runner, execution) in &mut runs {
            lab.panic_at_the_next(END_OF_JOB).await;
            runner.send_only(completed(*execution)).await;
            runner.closed().await;
            assert_eq!(lab.processing_tries(*job), 1, "at a start: {at_start}");
        }

        if at_start {
            lab.restart().await;
        } else {
            lab.settle().await;
        }
        for (job, ..) in &runs {
            let status = get_status(&lab.server, *job);
            assert_eq!(status, JobStatus::Processed, "at a start: {at_start}");
        }
        assert_eq!(lab.recorded(), Vec::new(), "at a start: {at_start}");

        let mut billed = Vec::new();
        for (_job, runner, execution) in runs {
            lab.advance(100);
            // The run took 90 seconds, however long the server took to come back.
            billed.push((2, lab.now()));
            for _ in 0..2 {
                let mut runner = runner.reconnect(&lab).await;
                runner.resend(completed(execution)).await;
                assert_eq!(lab.recorded(), billed, "at a start: {at_start}");
                assert_eq!(posted(&stub), billed, "at a start: {at_start}");
            }
        }
    }
}

/// A run that ends on 2 channels at once is billed once, for its time up to the first end. The runner
/// sends its result on the old channel, and on the new one the same result or that it was canceled.
///
/// The server has read the running execution for both messages before it writes for either, and the
/// clock moves between the 2 writes.
///
/// Kills: a result that ends an execution which has ended, and so bills the time since then.
#[tokio::test]
async fn a_run_that_ends_twice_at_once_is_billed_to_its_first_end() {
    let ends: [(JobStatus, End); 2] = [
        (JobStatus::Processed, completed),
        (JobStatus::Canceled, |job| RunnerMessage::Canceled { job }),
    ];
    for (status, end) in ends {
        let (lab, stub) = cloud_lab("minutes-ends-twice", Some("active")).await;
        let job = lab.job(Job::plus());
        let mut old = lab.runner("Runner").await;
        let execution = old.claim().await;
        old.running().await;
        let mut new = old.reconnect(&lab).await;
        new.ping().await;
        lab.advance(70);

        let mut hold = lab.server.hold_the_writer().await;
        new.send_only(end(execution.uuid)).await;
        hold.until_queued(1).await;
        // The writer goes to those who wait in turn, so this one gets it between the 2 messages.
        let mut between = std::pin::pin!(lab.server.hold_the_writer());
        assert!(between.as_mut().now_or_never().is_none(), "{status}");
        old.send_only(completed(execution.uuid)).await;
        hold.until_queued(1).await;
        drop(hold);
        let between = between.await;
        lab.advance(60);
        drop(between);
        for runner in [&mut new, &mut old] {
            let ack = runner.recv().await;
            assert!(matches!(ack, ServerMessage::Ack { .. }), "{ack:?}");
        }

        assert_eq!(get_status(&lab.server, job), status);
        let billed = lab.recorded();
        let minutes: Vec<i32> = billed.iter().map(|(minutes, _)| *minutes).collect();
        assert_eq!(minutes, [2], "{status}");
        assert_eq!(posted(&stub), billed, "{status}");
    }
}

/// An execution that goes back to the queue is free, however long its runner held it, whether it is
/// the job's first or comes after one that was billed. The runner that then runs it bills its own time.
///
/// Kills: a bill from when an execution was sent, for a runner that never ran it.
#[tokio::test]
async fn an_execution_that_went_back_bills_nothing() {
    for closes in [true, false] {
        let label = format!("minutes-back-{closes}");
        let (lab, stub) = cloud_lab(&label, Some("active")).await;
        let job = lab.job(Job::plus().iterations(2));
        let mut billed = Vec::new();
        // The 20 seconds of the first iteration are 1 minute, and the 50 of the second make 2.
        for (iteration, seconds) in [(0, 20), (1, 50)] {
            let case = format!("closes {closes}, iteration {iteration}");
            let mut holding = lab.runner(&format!("Holding {iteration}")).await;
            let lost = holding.claim().await;
            lab.advance(90);
            let mut taking = if closes {
                holding.disconnect().await;
                until("the execution goes back", || {
                    lab.executions(job).len() == iteration
                })
                .await;
                lab.runner(&format!("Taking {iteration}")).await
            } else {
                holding.reconnect(&lab).await
            };
            let execution = taking.claim().await;
            assert_ne!(execution.uuid, lost.uuid, "{case}");
            assert_eq!(lab.recorded(), billed, "{case}");
            assert_eq!(posted(&stub), billed, "{case}");

            taking.running().await;
            lab.advance(seconds);
            taking.complete(execution.uuid, 1.0).await;
            billed.push((1, lab.now()));
            assert_eq!(lab.recorded(), billed, "{case}");
            assert_eq!(posted(&stub), billed, "{case}");
        }
        assert_eq!(get_status(&lab.server, job), JobStatus::Processed);
    }
}

/// A result that comes too late to be taken costs nothing, when the server never read that its run
/// began.
///
/// Kills: a bill for all the time since the execution was sent.
#[tokio::test]
async fn a_result_too_late_for_an_unread_run_bills_nothing() {
    let (lab, stub) = cloud_lab("minutes-too-late", Some("active")).await;
    let job = lab.job(Job::plus().timeout(100));
    let mut runner = lab.runner("Runner").await;
    let execution = runner.claim().await;
    runner.go_silent().await;
    lab.advance(1000);
    let mut runner = runner.reconnect(&lab).await;
    runner.resend(completed(execution.uuid)).await;
    assert_eq!(get_status(&lab.server, job), JobStatus::Canceled);
    assert_eq!(lab.recorded(), Vec::new());
    assert_eq!(posted(&stub), Vec::new());
}

/// Whatever a runner reports of an execution that went back to the queue costs nothing, while the job
/// waits for its next runner to start it.
#[tokio::test]
async fn a_result_of_an_execution_that_went_back_bills_nothing() {
    let (lab, stub) = cloud_lab("minutes-back-late", Some("active")).await;
    for (case, end) in LATE_ENDS.into_iter().enumerate() {
        let job = lab.job(Job::plus());
        let mut frozen = lab.runner(&format!("Runner {case}")).await;
        let lost = frozen.claim().await;
        let mut back = frozen.reconnect(&lab).await;
        let execution = back.claim().await;
        lab.advance(90);
        let answer = frozen.send(end(lost.uuid)).await;
        assert!(matches!(answer, ServerMessage::Ack { .. }), "{answer:?}");
        assert_eq!(lab.recorded(), Vec::new(), "{case}");
        assert_eq!(posted(&stub), Vec::new(), "{case}");
        back.send(RunnerMessage::Canceled {
            job: execution.uuid,
        })
        .await;
        assert_eq!(get_status(&lab.server, job), JobStatus::Canceled);
    }
}

/// Whatever a runner reports of an execution that went back to the queue leaves the run that took its
/// place alone, on the channel it was sent on and on a new one: that run's own messages bill its
/// minutes.
///
/// Kills: a discarded result that claims the minutes of another run.
#[tokio::test]
async fn a_result_of_an_execution_that_went_back_claims_no_other_run() {
    let (lab, stub) = cloud_lab("minutes-back-other", Some("active")).await;
    let mut billed = Vec::new();
    for idle in [false, true] {
        for (case, end) in LATE_ENDS.into_iter().enumerate() {
            let case = format!("idle {idle}, end {case}");
            let mut run = ReplacedRun::new(&lab, &case).await;
            lab.advance(70);
            if idle {
                run.frozen = run.frozen.reconnect(&lab).await;
            }
            run.frozen.resend(end(run.lost)).await;
            assert_eq!(lab.recorded(), billed, "{case}");
            assert_eq!(posted(&stub), billed, "{case}");

            lab.advance(5);
            run.back.complete(run.execution, 1.0).await;
            billed.push((2, lab.now()));
            assert_eq!(lab.recorded(), billed, "{case}");
            assert_eq!(posted(&stub), billed, "{case}");
        }
    }
}

/// The end of a channel whose execution went back to the queue leaves the run that took its place
/// alone too.
///
/// Kills: a disconnect that claims the minutes of another run.
#[tokio::test]
async fn a_disconnect_after_an_execution_went_back_claims_no_other_run() {
    let (lab, stub) = cloud_lab("minutes-back-closed", Some("active")).await;
    let mut run = ReplacedRun::new(&lab, "closed").await;
    lab.advance(70);
    run.frozen.disconnect().await;
    // The server answers the close, and ends the connection once it is done with the channel.
    run.frozen.closed().await;
    run.frozen.closed().await;
    assert_eq!(lab.recorded(), Vec::new());
    assert_eq!(posted(&stub), Vec::new());

    lab.advance(5);
    run.back.complete(run.execution, 1.0).await;
    let billed = vec![(2, lab.now())];
    assert_eq!(lab.recorded(), billed);
    assert_eq!(posted(&stub), billed);
}

/// A heartbeat for an execution that went back to the queue stops its runner and claims nothing, though
/// the run that took its place has minutes to claim. That run's own heartbeat claims them.
///
/// Kills: a heartbeat that lands on the execution that took the lost one's place.
#[tokio::test]
async fn a_heartbeat_for_an_execution_that_went_back_claims_nothing() {
    let (lab, stub) = cloud_lab("minutes-back-beat", Some("active")).await;
    let mut run = ReplacedRun::new(&lab, "beat").await;
    lab.advance(70);
    let answer = run.frozen.send(RunnerMessage::Heartbeat).await;
    assert_eq!(lab.recorded(), Vec::new());
    assert_eq!(posted(&stub), Vec::new());
    assert!(matches!(answer, ServerMessage::Cancel), "{answer:?}");

    lab.advance(5);
    run.back.send(RunnerMessage::Heartbeat).await;
    let billed = vec![(2, lab.now())];
    assert_eq!(lab.recorded(), billed);
    assert_eq!(posted(&stub), billed);
}

/// A job whose plan Stripe cannot read fails, once as its results land and again as a start processes
/// them, and each log line has Stripe's own error.
///
/// Kills: a log line with only the message for a client.
#[tokio::test]
async fn a_job_whose_plan_cannot_be_read_logs_why() {
    let log = LogCapture::default();
    let (lab, _stub) = cloud_lab_with_log("minutes-unreadable", None, Some(&log)).await;
    let job = lab.job(Job::plus());
    let mut runner = lab.runner("Runner").await;
    let execution = runner.claim().await.uuid;
    runner.running().await;
    insert_metered_plan(&lab.server, &lab.org, "sub_unreadable");
    let cause = "No such subscription: 'sub_unreadable'";
    let causes = |message: &str| {
        log.lines()
            .iter()
            .filter(|line| line.starts_with(message) && line.contains(cause))
            .count()
    };

    runner.send(completed(execution)).await;
    assert_eq!(get_status(&lab.server, job), JobStatus::Failed);
    assert_eq!(
        causes("Failed to process job results"),
        1,
        "{:?}",
        log.lines()
    );

    set_job_status(&lab.server, job, JobStatus::Completed);
    reprocess_completed_jobs(&log.logger(), lab.server.context())
        .await
        .expect("the recovery ends");
    assert_eq!(get_status(&lab.server, job), JobStatus::Failed);
    assert_eq!(
        causes("Failed to reprocess job results"),
        1,
        "{:?}",
        log.lines()
    );
}

/// A runner that was sent an execution twice: the first one went back to the queue once the runner
/// was back on a new channel, and the second one runs there.
struct ReplacedRun {
    /// The channel that the first execution was sent on.
    frozen: FakeRunner,
    lost: JobUuid,
    back: FakeRunner,
    execution: JobUuid,
}

impl ReplacedRun {
    async fn new(lab: &Lab, name: &str) -> Self {
        lab.job(Job::plus());
        let mut frozen = lab.runner(&format!("Runner {name}")).await;
        let lost = frozen.claim().await.uuid;
        let mut back = frozen.reconnect(lab).await;
        let execution = back.claim().await.uuid;
        assert_ne!(execution, lost, "the first one went back");
        back.running().await;
        Self {
            frozen,
            lost,
            back,
            execution,
        }
    }
}

pub(super) fn completed(job: JobUuid) -> RunnerMessage {
    RunnerMessage::Completed {
        job,
        results: vec![bmf(1.0)],
    }
}

/// Each message that ends an execution, as a runner sends it late.
const LATE_ENDS: [End; 3] = [
    completed,
    |job| RunnerMessage::Failed {
        job,
        results: Vec::new(),
        error: "late".to_owned(),
        error_code: None,
    },
    |job| RunnerMessage::Canceled { job },
];

/// The message that ends an execution, by its UUID.
type End = fn(JobUuid) -> RunnerMessage;

/// A lab on Bencher Cloud, whose organization has a Pro plan with this subscription status, if any.
async fn cloud_lab(label: &str, subscription: Option<&str>) -> (Lab, StripeStub) {
    cloud_lab_with_log(label, subscription, None).await
}

/// [`cloud_lab`], whose server logs to `log`.
async fn cloud_lab_with_log(
    label: &str,
    subscription: Option<&str>,
    log: Option<&LogCapture>,
) -> (Lab, StripeStub) {
    let (lab, stub) = planless_cloud_lab(label, log, None).await;
    if let Some(status) = subscription {
        insert_metered_plan(&lab.server, &lab.org, "sub_plan");
        stub.set_subscription(stub::cloud_plan(
            "sub_plan",
            status,
            pro_item(),
            &lab.org.uuid.to_string(),
        ));
    }
    (lab, stub)
}

/// A lab on Bencher Cloud, whose server logs to `log` and sends its messages by `messenger`, and
/// whose organization has no plan.
pub(super) async fn planless_cloud_lab(
    label: &str,
    log: Option<&LogCapture>,
    messenger: Option<Messenger>,
) -> (Lab, StripeStub) {
    let stub = StripeStub::new(StubObjects::default()).await;
    // Inside the current period of the stub's subscriptions.
    let time = Arc::new(AtomicI64::new(NOW));
    let at_clock_reads = nothing_at_clock_reads();
    let server = TestServer::new_with_options(TestServerOptions {
        cloud_routes: true,
        cloud: Some(stripe_cloud(&stub)),
        log: log.map(LogCapture::logger),
        messenger,
        ..server_options(&time, &at_clock_reads, None, None, None, false)
    })
    .await;
    (Lab::on(server, time, at_clock_reads, label).await, stub)
}

/// The runner minutes posted to Stripe, each with the time it was given, in order.
#[expect(clippy::expect_used, reason = "test helper")]
pub(super) fn posted(stub: &StripeStub) -> Vec<(i32, DateTime)> {
    stub.requests()
        .into_iter()
        .filter(|request| request.path == "/v1/billing/meter_events")
        .filter_map(|request| {
            let field = |name: &str| {
                request
                    .form
                    .iter()
                    .find(|(key, _)| key == name)
                    .map(|(_, value)| value.as_str())
            };
            if field("event_name") != Some(RUNNER_MINUTES_METER_NAME) {
                return None;
            }
            let minutes = field("payload[value]").expect("A post with no minutes");
            let time = field("timestamp").expect("A post with no time");
            Some((
                minutes.parse().expect("Invalid minutes"),
                DateTime::try_from(time.parse::<i64>().expect("Invalid time"))
                    .expect("Invalid time"),
            ))
        })
        .collect()
}

/// How many lines of `log` start with `message`.
pub(super) fn logged(log: &LogCapture, message: &str) -> usize {
    log.lines()
        .iter()
        .filter(|line| line.starts_with(message))
        .count()
}

/// Wait, up to 10 seconds, until `done`.
#[expect(clippy::expect_used, reason = "test helper")]
pub(super) async fn until(what: &str, done: impl Fn() -> bool) {
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        while !done() {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await
    .expect(what);
}

fn total(minutes: &[(i32, DateTime)]) -> i32 {
    minutes.iter().map(|(minutes, _)| minutes).sum()
}

#[expect(
    clippy::multiple_inherent_impl,
    reason = "these tests add their own helpers"
)]
impl Lab {
    pub(super) fn now(&self) -> DateTime {
        self.server.now()
    }

    #[expect(clippy::expect_used, reason = "test helper")]
    fn last_heartbeat(&self, job: JobUuid) -> Option<DateTime> {
        schema::job::table
            .filter(schema::job::uuid.eq(job))
            .select(schema::job::last_heartbeat)
            .first(&mut self.server.db_conn())
            .expect("Failed to get the job's heartbeat")
    }

    /// Make every write of a job's heartbeat fail.
    #[expect(clippy::expect_used, reason = "test helper")]
    fn fail_job_heartbeats(&self) {
        diesel::sql_query(
            "CREATE TRIGGER fail_job_heartbeats BEFORE UPDATE OF last_heartbeat ON job
                BEGIN SELECT RAISE(ABORT, 'injected failure'); END",
        )
        .execute(&mut self.server.db_conn())
        .expect("Failed to create the trigger");
    }

    /// The rows of the ledger, of every organization, in order.
    #[expect(clippy::expect_used, reason = "test helper")]
    fn recorded(&self) -> Vec<(i32, DateTime)> {
        schema::runner_minute::table
            .order(schema::runner_minute::id.asc())
            .select((
                schema::runner_minute::minutes,
                schema::runner_minute::created,
            ))
            .load(&mut self.server.db_conn())
            .expect("Failed to load the runner minutes")
    }

    /// The runner minutes in the organization's usage.
    #[expect(clippy::expect_used, reason = "test helper")]
    async fn minutes_used(&self) -> i32 {
        let usage = self.server.usage(&self.admin, &self.org).await;
        usage
            .runner_minutes
            .expect("No runner minutes")
            .try_into()
            .expect("Too many runner minutes")
    }
}
