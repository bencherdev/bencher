//! The server sends a job's iterations one execution at a time: each `Job` message carries 1 run
//! of the job's image under its own UUID, and the server forms the iterations, orders the jobs,
//! and owns the timeout, the failures, and the bill.

// Beside this file, and children of it, so their tests share the lab.
#[path = "handout.rs"]
mod handout;
#[path = "message_limit.rs"]
mod message_limit;
#[path = "minutes.rs"]
mod minutes;
#[path = "profile.rs"]
mod profile;
#[path = "usage_alerts.rs"]
mod usage_alerts;

use std::sync::{
    Arc, Mutex, PoisonError,
    atomic::{AtomicI32, AtomicI64, Ordering},
};

use api_runners::{RunnerMessage, ServerMessage};
use bencher_api_tests::{
    LogCapture, TestOrg, TestServer, TestServerOptions, TestUser,
    helpers::{
        assert_no_open_transaction, panic_and_leave_open_the_nth, panic_at_each, panic_at_the_next,
    },
};
use bencher_config::spawn_job_recovery;
use bencher_json::{
    AlertDigest, AlertUuid, BigInt, DateTime, JobStatus, JobUuid, JsonClaimedJob, JsonJob,
    MeasureUuid, ModelTest, ModelUuid, PollTimeout, Priority, RunnerUuid, ThresholdUuid,
    project::{
        Visibility,
        report::{
            Adapter, JsonReportSettings, ParseOutcome, ReportWarningAction, ReportWarningResource,
        },
    },
    runner::{
        CounterEvent, CounterRing, CounterValue, JobErrorCode, JsonCounter, JsonIterationOutput,
        JsonJobOutput, JsonPaused, JsonReady, JsonRunnerMetadata, PauseReason,
    },
};
use bencher_schema::{
    context::{DbConnection, ProcessingClaim},
    model::{
        organization::OrganizationId,
        project::{
            branch::BranchId,
            report::{
                QueryReport,
                results::{ReportBmfVersion, ReportResults},
                warning::ReportWarnings,
            },
            threshold::alert::QueryAlert,
        },
        runner::{ExecutionStatus, JobId, RecoveryError, settle_between_executions},
        user::digest::DueDigest,
    },
    schema,
};
use camino::{Utf8Path, Utf8PathBuf};
use diesel::{
    ExpressionMethods as _, OptionalExtension as _, QueryDsl as _, RunQueryDsl as _,
    SelectableHelper as _,
    connection::{Connection as _, InstrumentationEvent, SimpleConnection as _},
};
use futures::{SinkExt as _, StreamExt as _};
use tokio::sync::OwnedMutexGuard;
use tokio_tungstenite::tungstenite::Message;

use super::{
    common::{
        TEST_SOURCE_IP, WsStream, assert_one_callback, associate_runner_spec, connect_channel_ws,
        create_runner, create_sibling_report, create_test_report, get_project_id, get_runner_id,
        insert_pending_callback, insert_test_spec, recv_server_msg, runner_metadata,
        send_runner_msg, set_job_completed, set_job_status,
    },
    counters::restart_before_the_last_write,
    get_status,
    iterations::stdout,
};
use profile::profiler;

/// A job of 3 iterations goes out as 3 `Job` messages, each of 1 iteration under its own UUID,
/// and its report stores the 3 runs as iterations 0, 1, and 2, in order.
///
/// Kills: a server that sends the whole job in 1 message, reuses the job's UUID, or numbers the
/// iterations in the order the results arrive rather than the order they were sent.
#[tokio::test]
async fn a_job_of_3_iterations_is_3_messages() {
    let lab = Lab::new("three").await;
    let job = lab.job(Job::plus().iterations(3));
    let mut runner = lab.runner("Runner").await;

    let mut uuids = Vec::new();
    for value in [1.0, 2.0, 3.0] {
        let execution = runner.claim().await;
        assert_eq!(execution.config.iter.map(u32::from), Some(1), "1 iteration");
        uuids.push(execution.uuid);
        runner.run(execution.uuid, value).await;
    }

    assert_ne!(uuids[0], uuids[1]);
    assert_ne!(uuids[1], uuids[2]);
    assert_ne!(uuids[0], uuids[2]);
    assert!(!uuids.contains(&job), "an execution has its own UUID");
    assert_eq!(get_status(&lab.server, job), JobStatus::Processed);
    assert_eq!(
        lab.stored(job),
        vec![(0, 1.0), (1, 2.0), (2, 3.0)],
        "each run is the iteration it was sent as"
    );
    assert!(runner.poll().await.is_none(), "nothing more to send");
}

/// A job of 0 iterations is sent once, as a job of 1, so it is never left pending.
#[tokio::test]
async fn a_job_of_0_iterations_runs_once() {
    let lab = Lab::new("zero").await;
    let job = lab.job(Job::plus().iterations(0));
    let mut runner = lab.runner("Runner").await;

    let execution = runner.claim().await;
    runner.run(execution.uuid, 1.0).await;

    assert_eq!(get_status(&lab.server, job), JobStatus::Processed);
    assert!(runner.poll().await.is_none(), "nothing more to send");
}

/// A result names its execution by the execution's UUID, and the runner that ran it is the one
/// checked: another runner cannot finish it, and a resend from its own runner after the next
/// execution went out to another runner lands on its own iteration.
///
/// Kills: a server that moves a result to the job's latest execution after it checks the runner,
/// or takes a result for an execution from a runner it was not sent to.
#[tokio::test]
async fn a_resent_result_lands_on_its_own_execution() {
    let lab = Lab::without_heartbeat_timeout("resend").await;
    let job = lab.job(Job::plus().iterations(2));
    let mut first = lab.runner("First").await;
    let mut second = lab.runner("Second").await;

    let execution_0 = first.claim().await;
    first.running().await;
    first.disconnect().await;

    // The other runner cannot finish an execution that is not its own.
    second
        .resend(RunnerMessage::Completed {
            job: execution_0.uuid,
            results: vec![bmf(9.0)],
        })
        .await;
    assert_eq!(
        lab.execution_status(execution_0.uuid),
        Some(ExecutionState::RUNNING)
    );

    let completed_0 = RunnerMessage::Completed {
        job: execution_0.uuid,
        results: vec![bmf(1.0)],
    };
    let mut first = first.reconnect(&lab).await;
    first.resend(completed_0.clone()).await;
    let execution_1 = second.claim().await;
    second.running().await;
    assert_eq!(
        lab.job_runner(job),
        Some(second.id),
        "the latest execution's"
    );
    first.resend(completed_0).await;
    second.complete(execution_1.uuid, 2.0).await;

    assert_eq!(get_status(&lab.server, job), JobStatus::Processed);
    assert_eq!(lab.stored(job), vec![(0, 1.0), (1, 2.0)]);
}

/// A runner whose result was not acknowledged sends it again after it reconnects. The job keeps the
/// code of the first that the server took, whether that came before the reconnect or after it.
///
/// Kills: a code that only one of the 2 ways a result comes in stores, and a second result that
/// clears the code or gives one to a job that failed without it.
#[tokio::test]
async fn a_failure_sent_again_keeps_the_first_code() {
    const CODE: Option<JobErrorCode> = Some(JobErrorCode::ImagePullRefused);
    let lab = Lab::new("dispatch-code").await;
    let mut runner = lab.runner("Runner").await;
    for (acknowledged, resent, stored) in [
        (Some(CODE), vec![CODE], CODE),
        (Some(CODE), vec![None], CODE),
        (Some(None), vec![CODE], None),
        (None, vec![CODE, CODE], CODE),
        (None, vec![CODE, None], CODE),
    ] {
        let case = format!("{acknowledged:?}, then {resent:?}");
        let job = lab.job(Job::plus());
        let execution = runner.claim().await;
        runner.running().await;
        let failed = |error_code| RunnerMessage::Failed {
            job: execution.uuid,
            results: Vec::new(),
            error: "refused".to_owned(),
            error_code,
        };
        if let Some(error_code) = acknowledged {
            runner.resend(failed(error_code)).await;
        }
        runner = runner.reconnect(&lab).await;
        for error_code in resent {
            runner.resend(failed(error_code)).await;
        }

        let read = lab.read_job(job).await;
        assert_eq!(
            (read.status, read.error_code),
            (JobStatus::Failed, stored),
            "{case}"
        );
    }
}

/// A runner still on a job whose report was deleted is told to cancel it, and a result of it is
/// acknowledged and dropped, on the same channel. Neither changes anything of the job sent next: not
/// its status, its results, or its bill.
///
/// Kills: a job that takes the ID of a deleted one, which the open channel holds, and a result of a
/// deleted job that ends the channel.
#[tokio::test]
async fn a_runner_on_a_deleted_job_changes_nothing_of_the_next_job() {
    let completed = |job| RunnerMessage::Completed {
        job,
        results: vec![bmf(1.0)],
    };
    let failed = |job| RunnerMessage::Failed {
        job,
        results: Vec::new(),
        error: "The deleted job's error".to_owned(),
        error_code: None,
    };
    for label in [
        "deleted-running",
        "deleted-heartbeat",
        "deleted-completed",
        "deleted-failed",
    ] {
        let lab = Lab::without_heartbeat_timeout(label).await;
        let deleted = lab.job(Job::plus());
        let mut first = lab.runner("First").await;
        let mut second = lab.runner("Second").await;
        let execution = first.claim().await;
        if label != "deleted-running" {
            first.running().await;
        }
        lab.delete_report(deleted);
        let next = lab.job(Job::plus());
        let next_execution = second.claim().await;
        second.running().await;
        lab.advance(61);

        let message = match label {
            "deleted-running" => RunnerMessage::Running,
            "deleted-completed" => completed(execution.uuid),
            "deleted-failed" => failed(execution.uuid),
            _ => RunnerMessage::Heartbeat,
        };
        let is_result = matches!(
            message,
            RunnerMessage::Completed { .. } | RunnerMessage::Failed { .. }
        );
        let answer = first.send(message).await;
        if is_result {
            assert!(
                matches!(answer, ServerMessage::Ack { job: Some(job) } if job == execution.uuid),
                "{label}: {answer:?}"
            );
        } else {
            assert!(
                matches!(answer, ServerMessage::Cancel),
                "{label}: {answer:?}"
            );
            let canceled = RunnerMessage::Canceled {
                job: execution.uuid,
            };
            first.resend(canceled).await;
        }

        assert_eq!(
            get_status(&lab.server, next),
            JobStatus::Running,
            "{label}: the next job runs on"
        );
        assert_eq!(
            lab.execution_status(next_execution.uuid),
            Some(ExecutionState::RUNNING),
            "{label}"
        );
        assert_eq!(lab.stored(next), Vec::new(), "{label}");
        assert_eq!(lab.billed_minutes(next), None, "{label}: no bill");

        let mut first = first.reconnect(&lab).await;
        first.resend(completed(execution.uuid)).await;
        second.complete(next_execution.uuid, 2.0).await;
        assert_eq!(
            get_status(&lab.server, next),
            JobStatus::Processed,
            "{label}"
        );
        assert_eq!(lab.stored(next), vec![(0, 2.0)], "{label}: its own result");
        assert_eq!(lab.billed_minutes(next), Some(2), "{label}");
    }
}

/// A runner whose job cannot be read is not told to cancel it: its channel ends, and it goes on with
/// the job.
///
/// Kills: a cancel for any failure of the read.
#[tokio::test]
async fn a_runner_whose_job_cannot_be_read_is_not_canceled() {
    let lab = Lab::without_heartbeat_timeout("unread").await;
    let job = lab.job(Job::plus());
    let mut runner = lab.runner("Runner").await;
    let execution = runner.claim().await.uuid;
    runner.running().await;

    lab.hide_executions(true);
    runner.send_only(RunnerMessage::Heartbeat).await;
    let answer = tokio::time::timeout(std::time::Duration::from_secs(10), runner.ws.next())
        .await
        .expect("The channel stays open");
    assert!(
        matches!(answer, None | Some(Ok(Message::Close(_)) | Err(_))),
        "{answer:?}"
    );

    lab.hide_executions(false);
    let mut runner = runner.reconnect(&lab).await;
    runner.complete(execution, 1.0).await;
    assert_eq!(get_status(&lab.server, job), JobStatus::Processed);
    assert_eq!(lab.stored(job), vec![(0, 1.0)]);
}

/// Between jobs of one tier, the job whose last execution went out longest ago goes next, and a
/// job with none goes first: a job of 1 iteration waits for at most 1 iteration of a longer job.
///
/// Kills: a claim that keeps going to the job it last sent, and an order by creation alone.
#[tokio::test]
async fn a_short_job_runs_after_the_first_iteration_of_a_long_one() {
    let lab = Lab::new("short").await;
    let long = lab.job(Job::plus().iterations(3));
    let short = lab.job(Job::plus().iterations(1));
    let mut runner = lab.runner("Runner").await;

    assert_eq!(
        runner.run_all(&lab).await,
        vec![long, short, long, long],
        "the short job waits for 1 iteration of the long one"
    );
}

/// 2 jobs of 2 iterations each in one tier alternate.
#[tokio::test]
async fn two_jobs_alternate() {
    let lab = Lab::new("alternate").await;
    let a = lab.job(Job::plus().iterations(2));
    let b = lab.job(Job::plus().iterations(2));
    let mut runner = lab.runner("Runner").await;

    assert_eq!(runner.run_all(&lab).await, vec![a, b, a, b]);
}

/// The tier still comes first: a Plus job runs all of its iterations before an older Free job.
///
/// Kills: an order that puts the oldest last execution ahead of the tier.
#[tokio::test]
async fn a_plus_job_goes_before_a_free_job() {
    let lab = Lab::new("tier").await;
    let free = lab.job(Job::free().iterations(2));
    let plus = lab.job(Job::plus().iterations(2));
    let mut runner = lab.runner("Runner").await;

    assert_eq!(runner.run_all(&lab).await, vec![plus, plus, free, free]);
}

/// A Plus job with 2 idle runners has 1 execution in flight at a time: while its first execution
/// is sent or running on 1 runner, the other runner gets nothing of it, and once that execution
/// has its result, the next iteration goes to whichever runner claims.
///
/// Kills: a claim that sends a job's next iteration while one is in flight, or that counts only a
/// `Sent` or only a `Running` execution as in flight, and a record of the job's runner only.
#[tokio::test]
async fn a_plus_job_runs_one_execution_at_a_time() {
    one_execution_at_a_time("plus-serial", Job::plus()).await;
}

/// A Free job has 1 execution in flight at a time too.
///
/// Kills: a rule of 1 execution in flight that only some tiers keep.
#[tokio::test]
async fn a_free_job_runs_one_execution_at_a_time() {
    one_execution_at_a_time("free-serial", Job::free()).await;
}

/// An Unclaimed job has 1 execution in flight at a time too.
#[tokio::test]
async fn an_unclaimed_job_runs_one_execution_at_a_time() {
    one_execution_at_a_time("unclaimed-serial", Job::unclaimed()).await;
}

async fn one_execution_at_a_time(label: &str, job: Job) {
    let lab = Lab::without_heartbeat_timeout(label).await;
    let job = lab.job(job.iterations(2));
    let mut first = lab.runner("First").await;
    let mut second = lab.runner("Second").await;

    let execution_0 = first.claim().await;
    assert!(
        second.poll().await.is_none(),
        "nothing while the first execution is sent"
    );
    first.running().await;
    assert!(
        second.poll().await.is_none(),
        "nothing while the first execution runs"
    );
    first.complete(execution_0.uuid, 1.0).await;
    let execution_1 = second.claim().await;
    second.running().await;

    assert_eq!(
        lab.executions(job),
        vec![
            (0, first.id, ExecutionState::COMPLETED),
            (1, second.id, ExecutionState::RUNNING),
        ],
        "each execution records its runner"
    );
    second.complete(execution_1.uuid, 2.0).await;
    assert_eq!(
        get_status(&lab.server, job),
        JobStatus::Processed,
        "both iterations ran"
    );
    assert_eq!(
        lab.stored(job),
        vec![(0, 1.0), (1, 2.0)],
        "each run is the iteration it was sent as"
    );
}

/// A Plus job that arrives while a Free job's execution is in flight takes the other runner, and
/// when the Free job's execution ends, its next iteration goes out, since the Plus job's is still
/// in flight; the Plus job's next goes out once its own execution ends.
///
/// Kills: a Plus job sent its next iteration while one is in flight, ahead of the Free job.
#[tokio::test]
async fn a_plus_job_takes_the_other_runner_while_a_free_job_runs() {
    let lab = Lab::without_heartbeat_timeout("plus-beside-free").await;
    let free = lab.job(Job::free().iterations(2));
    let mut first = lab.runner("First").await;
    let mut second = lab.runner("Second").await;

    let free_0 = first.claim().await;
    first.running().await;
    let plus = lab.job(Job::plus().iterations(2));
    let plus_0 = second.claim().await;
    assert_eq!(lab.execution_job(plus_0.uuid), plus);
    second.running().await;

    first.complete(free_0.uuid, 1.0).await;
    assert_eq!(first.run_all(&lab).await, vec![free]);
    second.complete(plus_0.uuid, 1.0).await;
    assert_eq!(second.run_all(&lab).await, vec![plus]);
    assert_eq!(get_status(&lab.server, free), JobStatus::Processed);
    assert_eq!(get_status(&lab.server, plus), JobStatus::Processed);
}

/// Under `allow_failure`, an execution whose run failed is a gap that frees its job for the next
/// iteration, while a `Failed` still fails the job, and nothing more is sent.
///
/// Kills: a claim that counts a failed execution as in flight.
#[tokio::test]
async fn a_gap_frees_the_job_for_its_next_iteration() {
    let lab = Lab::without_heartbeat_timeout("gap-serial").await;
    let job = lab.job(Job::plus().iterations(3).allow_failure());
    let mut first = lab.runner("First").await;
    let mut second = lab.runner("Second").await;

    let execution_0 = first.claim().await;
    first.running().await;
    assert!(second.poll().await.is_none(), "nothing while 1 runs");
    let ack = first
        .send(RunnerMessage::Completed {
            job: execution_0.uuid,
            results: vec![exit(1)],
        })
        .await;
    assert!(matches!(ack, ServerMessage::Ack { .. }), "{ack:?}");

    let execution_1 = second.claim().await;
    second.running().await;
    let ack = second
        .send(RunnerMessage::Failed {
            job: execution_1.uuid,
            results: Vec::new(),
            error: "the runner stopped".to_owned(),
            error_code: None,
        })
        .await;
    assert!(matches!(ack, ServerMessage::Ack { .. }), "{ack:?}");

    assert_eq!(get_status(&lab.server, job), JobStatus::Failed);
    assert!(first.poll().await.is_none(), "no third execution");
}

/// A Free organization's job between iterations is still in progress, so its next job waits.
///
/// Kills: a tier check that counts only a job with an execution in flight, and one that blocks a
/// job on itself.
#[tokio::test]
async fn a_free_job_between_iterations_holds_its_organization() {
    let lab = Lab::new("free-between").await;
    let first = lab.job(Job::free().iterations(2));
    let second = lab.job(Job::free().iterations(1));
    let mut runner = lab.runner("Runner").await;

    assert_eq!(runner.run_all(&lab).await, vec![first, first, second]);
}

/// When 2 jobs of a Free organization are both in progress, the one sent first goes on, and the
/// other waits for it: a job lost to a silent runner frees its organization, so another can start,
/// and then both are in progress once its result lands.
///
/// Kills: a tier check where each job in progress blocks the other, so neither is sent again, and
/// one where the job sent later goes on. The job sent first has the larger id, so only the time
/// each was sent decides.
#[tokio::test]
async fn two_free_jobs_in_progress_take_turns() {
    let lab = Lab::new("free-both").await;
    let second = lab.job(Job::free().iterations(2));
    let first = lab.job(Job::free().iterations(2));
    lab.make_oldest(first);
    let mut runner = lab.runner("Runner").await;

    let execution = runner.claim().await;
    assert_eq!(lab.execution_job(execution.uuid), first);
    runner.running().await;
    runner.go_silent().await;
    lab.advance(10);
    let mut runner = runner.reconnect(&lab).await;
    let other = runner.claim().await;
    assert_eq!(
        lab.execution_job(other.uuid),
        second,
        "a lost job frees its organization"
    );
    runner.run(other.uuid, 2.0).await;
    runner
        .resend(RunnerMessage::Completed {
            job: execution.uuid,
            results: vec![bmf(1.0)],
        })
        .await;
    assert_eq!(get_status(&lab.server, first), JobStatus::Running);
    assert_eq!(get_status(&lab.server, second), JobStatus::Running);

    assert_eq!(runner.run_all(&lab).await, vec![first, second]);
    assert_eq!(get_status(&lab.server, first), JobStatus::Processed);
    assert_eq!(get_status(&lab.server, second), JobStatus::Processed);
}

/// When 2 jobs of a Free organization in progress were sent at the same time, the one with the
/// smaller id goes on, and the other waits for it.
///
/// Kills: a tie-break where the larger id goes on.
#[tokio::test]
async fn two_free_jobs_sent_at_once_take_turns_by_id() {
    let lab = Lab::new("free-tie").await;
    let first = lab.job(Job::free().iterations(2));
    let second = lab.job(Job::free().iterations(2));
    let mut runner = lab.runner("Runner").await;

    let execution = runner.claim().await;
    assert_eq!(lab.execution_job(execution.uuid), first);
    runner.running().await;
    runner.go_silent().await;
    let mut runner = runner.reconnect(&lab).await;
    let other = runner.claim().await;
    assert_eq!(lab.execution_job(other.uuid), second);
    runner.run(other.uuid, 2.0).await;
    runner
        .resend(RunnerMessage::Completed {
            job: execution.uuid,
            results: vec![bmf(1.0)],
        })
        .await;

    assert_eq!(runner.run_all(&lab).await, vec![first, second]);
}

/// Without `allow_failure`, a failed second execution fails the job, and the third is never sent.
#[tokio::test]
async fn a_failed_execution_fails_the_job() {
    let lab = Lab::new("fail").await;
    let job = lab.job(Job::plus().iterations(3));
    let mut runner = lab.runner("Runner").await;

    let execution = runner.claim().await;
    runner.run(execution.uuid, 1.0).await;
    let execution = runner.claim().await;
    runner.running().await;
    let ack = runner
        .send(RunnerMessage::Failed {
            job: execution.uuid,
            results: vec![exit(1)],
            error: "Benchmark exited with non-zero exit code: 1".to_owned(),
            error_code: None,
        })
        .await;
    assert!(matches!(ack, ServerMessage::Ack { .. }), "{ack:?}");

    assert_eq!(get_status(&lab.server, job), JobStatus::Failed);
    assert!(runner.poll().await.is_none(), "no third execution");
    assert_eq!(lab.stored(job), Vec::new(), "a failed job is not processed");
    let output = lab.output(job).await.expect("the job's output is stored");
    assert_eq!(output.results.len(), 2, "both runs' outputs");
    assert!(output.error.is_some());
}

/// A job fails at the iteration whose output brings what it stored past 64 MiB, whatever
/// `allow_failure` says, and its next iteration is never sent.
///
/// Kills: a job that runs, and is billed for, every iteration before its output is found too large.
#[tokio::test]
async fn a_job_fails_at_the_iteration_that_passes_the_output_limit() {
    let lab = Lab::new("output-limit").await;
    let mut runner = lab.runner("Runner").await;
    let job = lab.job(Job::plus().iterations(3).allow_failure());

    lab.run_twice(&mut runner, MAX_JOB_OUTPUT_BYTES + 1).await;

    lab.assert_failed_for(job, "at iteration 2").await;
    assert!(runner.poll().await.is_none(), "no third execution");
    assert_eq!(lab.stored(job), Vec::new(), "a failed job is not processed");
}

/// A job whose outputs reach 64 MiB in total and do not pass it goes on, and is processed.
///
/// Kills: a total that counts an output twice, or that fails a job at the limit.
#[tokio::test]
async fn a_job_at_the_output_limit_is_processed() {
    let lab = Lab::new("output-at-limit").await;
    let mut runner = lab.runner("Runner").await;
    let job = lab.job(Job::plus().iterations(2));

    lab.run_twice(&mut runner, MAX_JOB_OUTPUT_BYTES).await;

    assert_eq!(get_status(&lab.server, job), JobStatus::Processed);
    assert_eq!(lab.stored(job), vec![(0, 1.0), (1, 1.0)]);
}

/// A run that fails with an output that brings its job's past 64 MiB fails the job for its own error.
///
/// Kills: a limit that hides from the job's reader why its run failed.
#[tokio::test]
async fn a_failed_run_past_the_output_limit_keeps_its_own_error() {
    let lab = Lab::new("output-limit-failed").await;
    let mut runner = lab.runner("Runner").await;
    let job = lab.job(Job::plus().iterations(2));
    let first = runner.claim().await.uuid;
    runner.run(first, 1.0).await;
    lab.set_output_size(first, Some(MAX_JOB_OUTPUT_BYTES));

    let second = runner.claim().await.uuid;
    runner.running().await;
    runner
        .resend(RunnerMessage::Failed {
            job: second,
            results: vec![exit(1)],
            error: "Benchmark exited with non-zero exit code: 1".to_owned(),
            error_code: None,
        })
        .await;

    lab.assert_failed_for(job, "non-zero exit code: 1").await;
}

/// The counts that a job asked for take up what it may store, as the rest of its output does, and
/// those that it never asked for take up nothing.
///
/// Kills: counts left out of an output's size, of which a runner can send as many as a message
/// holds, and a job that fails for counts it does not store.
#[tokio::test]
async fn counts_that_a_job_stores_are_held_to_the_output_limit() {
    for (label, profile) in [("asked", true), ("refused", false)] {
        let lab = Lab::new(&format!("output-limit-{label}")).await;
        let mut runner = lab.runner("Runner").await;
        let job = lab.job(Job::plus().iterations(2).profile(profile));
        let first = runner.claim().await.uuid;
        runner.run(first, 1.0).await;
        let size = lab.output_size(first).expect("the output has a size");
        // The same output again brings the total to the limit, with nothing left for its counts.
        lab.set_output_size(first, Some(MAX_JOB_OUTPUT_BYTES - size));

        let second = runner.claim().await.uuid;
        runner.running().await;
        let mut counted = bmf(1.0);
        counted.counters = Some(vec![counter(30)]);
        runner
            .resend(RunnerMessage::Completed {
                job: second,
                results: vec![counted],
            })
            .await;

        if profile {
            lab.assert_failed_for(job, "at iteration 2").await;
        } else {
            assert_eq!(get_status(&lab.server, job), JobStatus::Processed);
        }
    }
}

/// A start fails a job whose stored outputs pass 64 MiB in total and not one by one, though no
/// execution has a size because an older server stored them, and the next start leaves it `Failed`.
///
/// Kills: a job of an older server whose whole output is read into memory, a limit that each output
/// is held to by itself, and an output found too large that defers the job to every start.
#[tokio::test]
async fn a_start_fails_a_job_whose_outputs_without_a_size_pass_the_limit() {
    let lab = Lab::new("output-limit-older").await;
    let job = lab.restart_job(None);
    let mut runner = lab.runner("Runner").await;
    lab.run_until_stopped(&mut runner, Stop::BeforeCompleted)
        .await;
    lab.remove_stored(JOB_OUTPUTS);
    for execution in lab.execution_uuids(job) {
        lab.set_output_size(execution, None);
        lab.store_a_third_of_the_limit(execution).await;
    }

    let lab = lab.reboot().await;

    lab.assert_failed_for(job, "at iteration 3").await;
    assert_eq!(lab.results(job).values, Vec::new());
    let lab = lab.reboot().await;
    assert_eq!(get_status(&lab.server, job), JobStatus::Failed);
}

/// Without `allow_failure`, a completed run with a non-zero exit fails the job, and with no code.
///
/// Kills: a code for a failure that the server finds itself.
#[tokio::test]
async fn a_completed_run_with_a_non_zero_exit_fails_the_job() {
    let lab = Lab::new("completed-non-zero").await;
    let job = lab.job(Job::plus().iterations(2));
    let mut runner = lab.runner("Runner").await;
    let execution = runner.claim().await;
    runner.running().await;

    runner
        .resend(RunnerMessage::Completed {
            job: execution.uuid,
            results: vec![exit(1)],
        })
        .await;

    lab.assert_failed_for(job, "non-zero exit code: 1").await;
}

/// With `allow_failure`, a failed second execution leaves iteration 1 a gap, and the third runs.
///
/// Kills: a server that ingests the failed run, as before, or its guest's counts, or renumbers the
/// third run as 1.
#[tokio::test]
async fn an_allowed_failure_is_a_gap() {
    let lab = Lab::new("allow").await;
    let job = lab.job(Job::plus().iterations(3).allow_failure().profile(true));
    let mut runner = profiler(&lab, "Runner").await;

    let execution = runner.claim().await;
    runner.run(execution.uuid, 1.0).await;
    let execution = runner.claim().await;
    runner.running().await;
    // A runner with `allow_failure` reports a non-zero exit as completed.
    let mut failed = bmf(2.0);
    failed.exit_code = 1;
    failed.counters = Some(vec![counter(20)]);
    let ack = runner
        .send(RunnerMessage::Completed {
            job: execution.uuid,
            results: vec![failed],
        })
        .await;
    assert!(matches!(ack, ServerMessage::Ack { .. }), "{ack:?}");
    let execution = runner.claim().await;
    runner.running().await;
    let mut counted = bmf(3.0);
    counted.counters = Some(vec![counter(30)]);
    runner
        .resend(RunnerMessage::Completed {
            job: execution.uuid,
            results: vec![counted],
        })
        .await;
    let profile = runner.claim().await;
    runner.run(profile.uuid, 4.0).await;

    assert_eq!(get_status(&lab.server, job), JobStatus::Processed);
    let mut stored = lab.stored(job);
    stored.sort_by(|a, b| a.partial_cmp(b).expect("no stored value is NaN"));
    assert_eq!(stored, vec![(0, 1.0), (2, 3.0), (2, 30.0)]);
}

/// A job's output and its report hold its runner's counts only if the job asked for them, and a
/// restart before the report is whole leaves the same.
///
/// Kills: counts kept in the output of a job that never asked, or that said it wants none, and
/// counts dropped from one that did.
#[tokio::test]
async fn only_a_job_that_asks_keeps_its_runner_s_counts() {
    let lab = Lab::new("asks").await;
    let mut runner = profiler(&lab, "Runner").await;
    for (job, profile, count) in [
        (
            Job::plus().profile(true),
            Some(true),
            Some(vec![counter(30)]),
        ),
        (Job::plus().profile(false), Some(false), None),
        (Job::plus(), None, None),
    ] {
        let job = lab.job(job);
        let execution = runner.claim().await;
        assert_eq!(execution.config.profile, profile);
        runner.running().await;
        let mut counted = bmf(1.0);
        counted.counters = Some(vec![counter(30)]);
        runner
            .resend(RunnerMessage::Completed {
                job: execution.uuid,
                results: vec![counted],
            })
            .await;
        if profile == Some(true) {
            let profile = runner.claim().await;
            runner.run(profile.uuid, 4.0).await;
        }

        for restarted in [false, true] {
            if restarted {
                restart_before_the_last_write(&lab.server, lab.job_report(job), job).await;
            }
            assert_eq!(get_status(&lab.server, job), JobStatus::Processed);
            let output = lab.output(job).await.expect("the job's output is stored");
            let kept: Vec<_> = output.results.into_iter().map(|run| run.counters).collect();
            assert_eq!(kept, vec![count.clone()], "restarted: {restarted}");
            let mut stored = lab.stored(job);
            stored.sort_by(|a, b| a.partial_cmp(b).expect("no stored value is NaN"));
            let mut expected = vec![(0, 1.0)];
            expected.extend(count.as_ref().map(|_count| (0, 30.0)));
            assert_eq!(stored, expected, "restarted: {restarted}");
        }
    }
}

/// With `allow_failure`, a run with no result is a gap too, and the job goes on.
///
/// Kills: a server that fails the job on a run the runner reported with no result.
#[tokio::test]
async fn a_run_with_no_result_is_a_gap_under_allow_failure() {
    let lab = Lab::new("allow-empty").await;
    let job = lab.job(Job::plus().iterations(3).allow_failure());
    let mut runner = lab.runner("Runner").await;

    let execution = runner.claim().await;
    runner.run(execution.uuid, 1.0).await;
    let execution = runner.claim().await;
    runner.running().await;
    // A runner with `allow_failure` reports a run that ended in an error as completed with no
    // result.
    let ack = runner
        .send(RunnerMessage::Completed {
            job: execution.uuid,
            results: Vec::new(),
        })
        .await;
    assert!(matches!(ack, ServerMessage::Ack { .. }), "{ack:?}");
    let execution = runner.claim().await;
    runner.run(execution.uuid, 3.0).await;

    assert_eq!(get_status(&lab.server, job), JobStatus::Processed);
    assert_eq!(lab.stored(job), vec![(0, 1.0), (2, 3.0)]);
}

/// With `allow_failure`, an image that cannot be pulled fails the job at its first execution.
///
/// Kills: a server that reads a `Failed` under `allow_failure` as a gap, so it sends every
/// execution and processes a job with nothing to store, and one that then drops the error's code.
#[tokio::test]
async fn a_failed_pull_fails_the_job_under_allow_failure() {
    let lab = Lab::new("allow-pull").await;
    let job = lab.job(Job::plus().iterations(3).allow_failure());
    let mut runner = lab.runner("Runner").await;

    let execution = runner.claim().await;
    runner.running().await;
    let error = "Failed to pull image: manifest unknown".to_owned();
    let ack = runner
        .send(RunnerMessage::Failed {
            job: execution.uuid,
            results: Vec::new(),
            error: error.clone(),
            error_code: Some(JobErrorCode::ImagePullRefused),
        })
        .await;
    assert!(matches!(ack, ServerMessage::Ack { .. }), "{ack:?}");

    let read = lab.read_job(job).await;
    assert_eq!(read.status, JobStatus::Failed);
    assert_eq!(read.error_code, Some(JobErrorCode::ImagePullRefused));
    assert!(runner.poll().await.is_none(), "no second execution");
    assert_eq!(lab.stored(job), Vec::new(), "a failed job is not processed");
    let output = lab.output(job).await.expect("the job's output is stored");
    assert_eq!(output.error, Some(error));
}

/// With `allow_failure`, a run the runner stops when its budget runs out fails the job with the
/// runner's error.
///
/// Kills: a server that reads the `Failed` as a gap and fails the job only because no time is left.
#[tokio::test]
async fn a_failed_timeout_fails_the_job_under_allow_failure() {
    let lab = Lab::new("allow-timeout").await;
    let job = lab.job(Job::plus().iterations(3).timeout(100).allow_failure());
    let mut runner = lab.runner("Runner").await;

    let execution = runner.claim().await;
    runner.running().await;
    lab.advance(100);
    let error = "Benchmark timed out after 100s".to_owned();
    let ack = runner
        .send(RunnerMessage::Failed {
            job: execution.uuid,
            results: Vec::new(),
            error: error.clone(),
            error_code: None,
        })
        .await;
    assert!(matches!(ack, ServerMessage::Ack { .. }), "{ack:?}");

    assert_eq!(get_status(&lab.server, job), JobStatus::Failed);
    assert!(runner.poll().await.is_none(), "no second execution");
    let output = lab.output(job).await.expect("the job's output is stored");
    assert_eq!(output.error, Some(error));
}

/// With `allow_failure`, an execution that answers `Failed` fails the job, even when its run
/// exited 0 with valid output, and the job's stored output keeps that run as the runner sent it.
///
/// Kills: a gap for a `Failed`, a failed job's output that reduces its failed execution's run to a
/// gap, and a code that only a failure of the first execution keeps.
#[tokio::test]
async fn a_failed_clean_run_fails_the_job_under_allow_failure() {
    let lab = Lab::new("allow-clean").await;
    let job = lab.job(Job::plus().iterations(3).allow_failure());
    let mut runner = lab.runner("Runner").await;

    let execution = runner.claim().await;
    runner.run(execution.uuid, 1.0).await;
    let execution = runner.claim().await;
    runner.running().await;
    let ack = runner
        .send(RunnerMessage::Failed {
            job: execution.uuid,
            results: vec![bmf(2.0)],
            error: "the runner stopped".to_owned(),
            error_code: Some(JobErrorCode::ImagePullRefused),
        })
        .await;
    assert!(matches!(ack, ServerMessage::Ack { .. }), "{ack:?}");

    let read = lab.read_job(job).await;
    assert_eq!(read.status, JobStatus::Failed);
    assert_eq!(read.error_code, Some(JobErrorCode::ImagePullRefused));
    assert!(runner.poll().await.is_none(), "no third execution");
    assert_eq!(lab.stored(job), Vec::new(), "a failed job is not processed");
    let output = lab.output(job).await.expect("the job's output is stored");
    let stdouts: Vec<_> = output.results.into_iter().map(|run| run.stdout).collect();
    assert_eq!(stdouts, vec![bmf(1.0).stdout, bmf(2.0).stdout]);
    assert_eq!(output.error.as_deref(), Some("the runner stopped"));
}

/// A failed execution fails its job under the same database write lock, so no claim finds the
/// job between the 2 with an iteration to send.
///
/// The test holds the database's write lock while the failed result and then a second runner's
/// claim wait for it. The lock goes to them in the order they asked, so the claim runs right
/// after the result. The second runner's poll claims when it starts and after each `Ping` it
/// answers, and at no other time, since its tick is an hour.
///
/// Kills: a server that records the failed execution, releases the lock, and fails the job later.
#[tokio::test]
async fn no_claim_runs_between_a_failed_execution_and_its_job() {
    let lab = Lab::with_poll_tick("fail-gap", std::time::Duration::from_hours(1)).await;
    let job = lab.job(Job::plus().iterations(3));
    let mut first = lab.runner("First").await;

    let execution = first.claim().await;
    first.running().await;
    first.go_silent().await;
    let mut first = first.reconnect(&lab).await;
    let mut second = lab.runner("Second").await;

    second.ready(1).await;
    second.ping().await;
    let lock = lab.server.context().database.connection.lock().await;
    first
        .send_only(RunnerMessage::Failed {
            job: execution.uuid,
            results: vec![exit(1)],
            error: "Benchmark exited with non-zero exit code: 1".to_owned(),
            error_code: None,
        })
        .await;
    // The result is stored before it waits for the lock.
    lab.wait_for_execution_output(execution.uuid).await;
    // The second runner's next claim waits behind it.
    second.ping().await;
    drop(lock);

    let ack = first.recv().await;
    assert!(matches!(ack, ServerMessage::Ack { .. }), "{ack:?}");
    // A claim that saw the job between its failed execution and its outcome would send it first.
    second.ping().await;
    assert_eq!(get_status(&lab.server, job), JobStatus::Failed);
}

/// A failed execution and the end of its job commit together. When the job cannot end, the
/// execution stays in flight, and the runner's resend fails the job.
///
/// Kills: a server that commits the failed execution before its job ends, so a crash between the
/// 2 leaves the next iteration to a claim that comes before startup recovery.
#[tokio::test]
async fn a_failed_execution_commits_with_the_end_of_its_job() {
    let lab = Lab::new("fail-atomic").await;
    let job = lab.job(Job::plus().iterations(3));
    let mut runner = lab.runner("Runner").await;
    let execution = runner.claim().await;
    runner.running().await;
    let failed = RunnerMessage::Failed {
        job: execution.uuid,
        results: vec![exit(1)],
        error: "Benchmark exited with non-zero exit code: 1".to_owned(),
        error_code: None,
    };

    lab.fail_job_status_changes(true);
    runner.send_only(failed.clone()).await;
    runner.closed().await;
    lab.fail_job_status_changes(false);

    assert_eq!(
        lab.execution_status(execution.uuid),
        Some(ExecutionState::RUNNING)
    );
    assert_eq!(get_status(&lab.server, job), JobStatus::Running);
    let mut runner = runner.reconnect(&lab).await;
    runner.resend(failed).await;
    assert_eq!(get_status(&lab.server, job), JobStatus::Failed);
    assert!(runner.poll().await.is_none(), "no second execution");
}

/// A job's first execution and the claim of the job commit together. When the job cannot be
/// claimed, no execution is sent, so a restart never finds a `Pending` job with an execution in
/// flight, which no heartbeat timeout ends; the next claim sends it.
///
/// Kills: a claim that inserts the execution and claims the job in 2 transactions.
#[tokio::test]
async fn a_jobs_first_execution_commits_with_its_claim() {
    let lab = Lab::new("claim-atomic").await;
    let job = lab.job(Job::plus().iterations(1));
    let mut runner = lab.runner("Runner").await;

    lab.fail_job_status_changes(true);
    assert!(runner.poll().await.is_none(), "the claim fails");
    lab.fail_job_status_changes(false);

    assert_eq!(get_status(&lab.server, job), JobStatus::Pending);
    assert_eq!(lab.executions(job), Vec::new(), "no execution was sent");
    let execution = runner.claim().await;
    runner.run(execution.uuid, 1.0).await;
    assert_eq!(get_status(&lab.server, job), JobStatus::Processed);
}

/// A canceled execution and the end of its job commit together, as a failed one does.
///
/// Kills: a server that commits the canceled execution before its job ends.
#[tokio::test]
async fn a_canceled_execution_commits_with_the_end_of_its_job() {
    let lab = Lab::new("cancel-atomic").await;
    let job = lab.job(Job::plus().iterations(3));
    let mut runner = lab.runner("Runner").await;
    let execution = runner.claim().await;
    runner.running().await;
    let canceled = RunnerMessage::Canceled {
        job: execution.uuid,
    };

    lab.fail_job_status_changes(true);
    runner.send_only(canceled.clone()).await;
    runner.closed().await;
    lab.fail_job_status_changes(false);

    assert_eq!(
        lab.execution_status(execution.uuid),
        Some(ExecutionState::RUNNING)
    );
    assert_eq!(get_status(&lab.server, job), JobStatus::Running);
    let mut runner = runner.reconnect(&lab).await;
    runner.resend(canceled).await;
    assert_eq!(get_status(&lab.server, job), JobStatus::Canceled);
    assert!(runner.poll().await.is_none(), "no second execution");
}

/// A job's outcome and the cancel of its execution in flight commit together, also for a caller
/// outside any transaction: a heartbeat that finds the job out of time.
///
/// Kills: an end of a job that commits its outcome before it cancels its execution in flight, so a
/// failure between the 2 leaves an execution in flight under a job that has its outcome.
#[tokio::test]
async fn a_job_ends_with_its_execution_in_flight() {
    let lab = Lab::without_heartbeat_timeout("end-atomic").await;
    let job = lab.job(Job::plus().iterations(2).timeout(100));
    let mut runner = lab.runner("Runner").await;
    runner.claim().await;
    runner.running().await;

    lab.fail_execution_cancels(true);
    // Past 100 plus the 60 of grace.
    lab.advance(161);
    runner.send_only(RunnerMessage::Heartbeat).await;
    runner.closed().await;
    lab.fail_execution_cancels(false);

    assert_eq!(get_status(&lab.server, job), JobStatus::Running);
    assert_eq!(
        lab.executions(job),
        vec![(0, runner.id, ExecutionState::RUNNING)]
    );
}

/// A job that ran out of its time says so with its code, whatever finds it: a heartbeat, or a result
/// that leaves no time for the next iteration. A job that its runner canceled, or whose iteration
/// failed, has none.
///
/// Kills: an end for want of time that only its status tells, which is that of any cancel or
/// failure, and one of those that says that it ran out of time.
#[tokio::test]
async fn a_job_out_of_time_has_its_code_whatever_ends_it() {
    let late = Some(JobErrorCode::JobTimeout);
    let completed = |execution| RunnerMessage::Completed {
        job: execution,
        results: vec![bmf(1.0)],
    };

    let (lab, job, mut runner, _execution) = Lab::running("late-heartbeat").await;
    // Past 100 plus the 60 of grace.
    lab.advance(161);
    let answer = runner.send(RunnerMessage::Heartbeat).await;
    assert!(matches!(answer, ServerMessage::Cancel), "{answer:?}");
    assert_eq!(lab.ended(job).await, (JobStatus::Canceled, late));

    let (lab, job, mut runner, execution) = Lab::running("late-budget").await;
    lab.advance(101);
    runner.send(completed(execution)).await;
    assert_eq!(lab.ended(job).await, (JobStatus::Failed, late));

    let (lab, job, mut runner, execution) = Lab::running("runner-cancel").await;
    runner
        .send(RunnerMessage::Canceled { job: execution })
        .await;
    assert_eq!(lab.ended(job).await, (JobStatus::Canceled, None));

    // An iteration that a server which stopped had recorded as failed, and not its job
    let (lab, job, mut runner, execution) = Lab::running("failed-iteration").await;
    runner.disconnect().await;
    lab.fail_execution(execution);
    lab.settle().await;
    assert_eq!(lab.ended(job).await, (JobStatus::Failed, None));
}

/// A job whose runner went silent ran out of its time only if the runner was there until the time was
/// up, or says so itself once it is back.
///
/// Kills: a job of a lost runner that reads as one that needs more time, and one that had no time
/// left and does not say so, also when an earlier iteration used a part of it.
#[tokio::test]
async fn a_job_of_a_lost_runner_did_not_run_out_of_time() {
    let late = Some(JobErrorCode::JobTimeout);
    for (last_heartbeat, expected) in [(99, None), (100, late)] {
        let (lab, job, mut runner, _execution) = Lab::running("silent").await;
        lab.advance(last_heartbeat);
        runner.send(RunnerMessage::Heartbeat).await;
        // Past 100 plus the 60 of grace.
        lab.advance(161 - last_heartbeat);
        runner.go_silent().await;
        assert_eq!(lab.ended(job).await, (JobStatus::Canceled, expected));
    }

    // 60 seconds of the 100 are gone when the second iteration starts
    for (last_heartbeat, expected) in [(39, None), (40, late)] {
        let (lab, job, mut runner, execution) = Lab::running("silent-second").await;
        lab.advance(60);
        runner.complete(execution, 1.0).await;
        runner.claim().await;
        runner.running().await;
        lab.advance(last_heartbeat);
        runner.send(RunnerMessage::Heartbeat).await;
        lab.advance(101 - last_heartbeat);
        runner.go_silent().await;
        assert_eq!(lab.ended(job).await, (JobStatus::Canceled, expected));
    }

    let completed = |job| RunnerMessage::Completed {
        job,
        results: vec![bmf(1.0)],
    };
    let failed = |job, error_code| RunnerMessage::Failed {
        job,
        results: Vec::new(),
        error: "why".to_owned(),
        error_code,
    };
    let refused = Some(JobErrorCode::ImagePullRefused);
    for (last_heartbeat, result, expected) in [
        (99, None, None),
        (100, None, late),
        (99, Some(None), None),
        (99, Some(refused), None),
        (99, Some(late), late),
    ] {
        let (lab, job, mut runner, execution) = Lab::running("late-result").await;
        lab.advance(last_heartbeat);
        runner.send(RunnerMessage::Heartbeat).await;
        runner.go_silent().await;
        lab.advance(161 - last_heartbeat);
        let mut runner = runner.reconnect(&lab).await;
        let result = result.map_or_else(
            || completed(execution),
            |error_code| failed(execution, error_code),
        );
        runner.resend(result).await;
        assert_eq!(lab.ended(job).await, (JobStatus::Canceled, expected));
    }
}

/// An end of a job that panics between its 2 writes is rolled back, whatever ends the job: a
/// heartbeat, a heartbeat timeout, or a late result that finds the job out of time, or a result that
/// leaves no time for the next iteration.
///
/// Kills: an end of a job that leaves its transaction open on the writer connection, which every
/// later write joins and none commits.
#[tokio::test]
async fn an_end_of_a_job_that_panics_is_rolled_back() {
    let (lab, job, mut runner, _execution) = Lab::running("panic-heartbeat").await;
    // Past 100 plus the 60 of grace.
    lab.advance(161);
    lab.panic_at_the_next(END_OF_EXECUTIONS).await;
    runner.send_only(RunnerMessage::Heartbeat).await;
    runner.closed().await;
    lab.assert_rolled_back(job, JobStatus::Running).await;

    let (lab, job, mut runner, _execution) = Lab::running("panic-silent").await;
    lab.advance(161);
    lab.panic_at_the_next(END_OF_EXECUTIONS).await;
    runner.go_silent().await;
    lab.assert_rolled_back(job, JobStatus::Running).await;

    let completed = |execution| RunnerMessage::Completed {
        job: execution,
        results: vec![bmf(1.0)],
    };
    let (lab, job, mut runner, execution) = Lab::running("panic-late").await;
    runner.go_silent().await;
    lab.advance(161);
    let mut runner = runner.reconnect(&lab).await;
    lab.panic_at_the_next(END_OF_EXECUTIONS).await;
    runner.send_only(completed(execution)).await;
    runner.closed().await;
    lab.assert_rolled_back(job, JobStatus::Unknown).await;

    let (lab, job, mut runner, execution) = Lab::running("panic-budget").await;
    lab.advance(101);
    lab.panic_at_the_next(END_OF_EXECUTIONS).await;
    runner.send_only(completed(execution)).await;
    runner.closed().await;
    lab.assert_rolled_back(job, JobStatus::Running).await;
}

/// A claim that panics between its 2 writes is rolled back, so the job waits for the next claim.
///
/// Kills: a claim that leaves its transaction open on the writer connection.
#[tokio::test]
async fn a_claim_that_panics_is_rolled_back() {
    let lab = Lab::new("panic-claim").await;
    let job = lab.job(Job::plus());
    let mut runner = lab.runner("Runner").await;

    lab.panic_at_the_next("UPDATE `job`").await;
    runner.ready(1).await;
    runner.closed().await;

    lab.assert_rolled_back(job, JobStatus::Pending).await;
    assert_eq!(lab.executions(job), Vec::new());
}

/// Each execution runs with what is left of the job's timeout, and a job whose time runs out
/// before its last iteration fails, naming how many iterations ran, and gets no next execution.
///
/// Kills: a budget of the whole timeout for every execution, and a job that keeps going past it.
#[tokio::test]
async fn the_budget_shrinks_and_ends_the_job() {
    let lab = Lab::new("budget").await;
    let job = lab.job(Job::plus().iterations(3).timeout(100));
    let mut runner = lab.runner("Runner").await;

    let execution = runner.claim().await;
    assert_eq!(u32::from(execution.config.timeout), 100);
    assert_eq!(u32::from(execution.timeout), 100);
    runner.running().await;
    lab.advance(30);
    runner.complete(execution.uuid, 1.0).await;

    let execution = runner.claim().await;
    assert_eq!(
        u32::from(execution.config.timeout),
        70,
        "100 less the 30 used"
    );
    assert_eq!(u32::from(execution.timeout), 70);
    runner.running().await;
    // Over its budget, but within the grace period.
    lab.advance(75);
    runner.complete(execution.uuid, 2.0).await;

    assert_eq!(get_status(&lab.server, job), JobStatus::Failed);
    assert!(runner.poll().await.is_none(), "no third execution");
    let error = lab
        .output(job)
        .await
        .and_then(|output| output.error)
        .expect("the job's error is stored");
    assert!(error.contains("2 of 3"), "{error}");
}

/// A silent execution goes `Unknown` and nothing more is sent for its job while it is; its result
/// resent after a reconnect lands, and the job goes on with what is left of its time.
///
/// Kills: a server that sends the next iteration while one is lost, and one that drops the resend.
#[tokio::test]
async fn a_silent_execution_holds_its_job_until_its_result_lands() {
    let lab = Lab::new("silent-holds").await;
    let job = lab.job(Job::plus().iterations(2).timeout(100));
    let mut first = lab.runner("First").await;

    let execution = first.claim().await;
    first.running().await;
    first.go_silent().await;
    assert_eq!(
        lab.execution_status(execution.uuid),
        Some(ExecutionState::UNKNOWN)
    );
    // A channel left idle past the heartbeat timeout is closed, so the second runner connects now.
    let mut second = lab.runner("Second").await;
    assert!(second.poll().await.is_none(), "nothing more is sent");

    lab.advance(50);
    let mut first = first.reconnect(&lab).await;
    first
        .resend(RunnerMessage::Completed {
            job: execution.uuid,
            results: vec![bmf(1.0)],
        })
        .await;
    let execution = second.claim().await;
    assert_eq!(u32::from(execution.timeout), 50, "the silent time counts");
    second.run(execution.uuid, 2.0).await;

    assert_eq!(get_status(&lab.server, job), JobStatus::Processed);
    assert_eq!(lab.stored(job), vec![(0, 1.0), (1, 2.0)]);
}

/// An `Unknown` execution holds its job also when the job's status does not follow: the heartbeat
/// timeout marks the execution `Unknown`, the job's status change fails, and the job stays
/// `Running`. Nothing more is sent for it.
///
/// Kills: a claim that counts only `Sent` and `Running` as in flight, so it sends the next
/// iteration of a job that is still `Running` while its execution is `Unknown`.
#[tokio::test]
async fn an_unknown_execution_holds_its_job_while_the_job_runs() {
    let lab = Lab::new("unknown-holds").await;
    let job = lab.job(Job::plus().iterations(2));
    let mut first = lab.runner("First").await;

    let execution = first.claim().await;
    first.running().await;
    lab.fail_job_status_changes(true);
    first.go_silent().await;
    assert_eq!(
        lab.execution_status(execution.uuid),
        Some(ExecutionState::UNKNOWN)
    );
    assert_eq!(get_status(&lab.server, job), JobStatus::Running);
    let mut second = lab.runner("Second").await;
    let claimed = second.poll().await;
    lab.fail_job_status_changes(false);

    assert!(claimed.is_none(), "nothing more is sent while 1 is silent");
}

/// A silent execution's result resent within its budget plus the grace period completes the job.
#[tokio::test]
async fn a_silent_execution_resent_in_the_grace_period_completes_the_job() {
    let lab = Lab::new("silent-grace").await;
    let job = lab.job(Job::plus().timeout(100));
    let mut runner = lab.runner("Runner").await;

    let execution = runner.claim().await;
    runner.running().await;
    runner.go_silent().await;

    lab.advance(100 + 59);
    let mut runner = runner.reconnect(&lab).await;
    runner
        .resend(RunnerMessage::Completed {
            job: execution.uuid,
            results: vec![bmf(1.0)],
        })
        .await;

    assert_eq!(get_status(&lab.server, job), JobStatus::Processed);
    assert_eq!(lab.stored(job), vec![(0, 1.0)]);
}

/// The server is down for longer than what is left of an iteration's budget and the grace period,
/// and the iteration ends meanwhile. Its runner still has the heartbeat timeout after the start to
/// come back with the result, however often the server looks at its jobs before that.
///
/// Kills: a look at the jobs that ends an iteration whose runner is on its way back.
#[tokio::test]
async fn a_result_held_through_a_long_outage_is_processed() {
    let lab = Lab::without_heartbeat_timeout("long-outage").await;
    let mut runner = profiler(&lab, "Runner").await;
    for (profile, down) in [(false, 60), (false, 300), (true, 60), (true, 300)] {
        let job = lab.job(Job::plus().timeout(100).profile(profile));
        let execution = runner.claim().await;
        runner.running().await;
        lab.advance(10);
        runner.disconnect().await;
        lab.advance(down);
        lab.restart().await;
        lab.settle().await;

        runner = runner.reconnect(&lab).await;
        runner
            .resend(RunnerMessage::Completed {
                job: execution.uuid,
                results: vec![bmf(1.0)],
            })
            .await;
        // Long enough for a job to give up on its profile.
        lab.advance(300);
        lab.settle().await;
        assert_eq!(
            get_status(&lab.server, job),
            JobStatus::Processed,
            "down for {down}s, profile: {profile}"
        );
        assert_eq!(lab.stored(job), vec![(0, 1.0)]);
    }
}

/// A resend after the execution's budget plus the grace period does not land, and the job ends.
#[tokio::test]
async fn a_silent_execution_resent_too_late_ends_the_job() {
    let lab = Lab::new("silent-late").await;
    let job = lab.job(Job::plus().timeout(100));
    let mut runner = lab.runner("Runner").await;

    let execution = runner.claim().await;
    runner.running().await;
    runner.go_silent().await;

    lab.advance(100 + 61);
    let mut runner = runner.reconnect(&lab).await;
    runner
        .resend(RunnerMessage::Completed {
            job: execution.uuid,
            results: vec![bmf(1.0)],
        })
        .await;

    assert!(
        get_status(&lab.server, job).has_run(),
        "the job has its outcome"
    );
    assert_ne!(get_status(&lab.server, job), JobStatus::Processed);
    assert_eq!(lab.stored(job), Vec::new());
}

/// 3 executions of 20 seconds each bill 1 minute, not 3, and usage counts 60 seconds.
///
/// Kills: a bill per execution, and a clock that runs between executions.
#[tokio::test]
async fn three_short_executions_bill_one_minute() {
    let lab = Lab::new("billing").await;
    let job = lab.job(Job::plus().iterations(3));
    let mut runner = lab.runner("Runner").await;

    for value in [1.0, 2.0, 3.0] {
        let execution = runner.claim().await;
        runner.running().await;
        lab.advance(10);
        runner.send(RunnerMessage::Heartbeat).await;
        lab.advance(10);
        runner.complete(execution.uuid, value).await;
        // Time between executions is not the job's.
        lab.advance(100);
    }

    assert_eq!(get_status(&lab.server, job), JobStatus::Processed);
    assert_eq!(lab.billed_minutes(job), Some(1));
    assert_eq!(lab.job_duration(job), Some(60));
}

/// A backdated job's report starts at its backdate and ends its executions' time later, or at its
/// start when no time that late exists.
///
/// Kills: an end that is not checked against the range of a time, and an end that always is the
/// start.
#[tokio::test]
async fn a_backdated_report_ends_after_its_start_or_at_it() {
    let lab = Lab::new("backdate").await;
    let mut runner = lab.runner("Runner").await;

    for (backdate, elapsed) in [(DateTime::TEST.timestamp(), 60), (LAST_SECOND, 0)] {
        let job = lab.job(Job::plus().iterations(1));
        lab.backdate(job, backdate);
        let execution = runner.claim().await;
        runner.running().await;
        lab.advance(60);
        runner.complete(execution.uuid, 1.0).await;

        assert_eq!(get_status(&lab.server, job), JobStatus::Processed);
        assert_eq!(lab.report_times(job), (backdate, backdate + elapsed));
        assert_eq!(lab.job_duration(job), Some(60));
    }
}

/// A restart while a job is between executions leaves it `Running`, and its next execution goes
/// out, with the finished one kept.
///
/// Kills: a startup that marks a job with nothing in flight `Unknown`, or sends iteration 0 again.
#[tokio::test]
async fn a_restart_between_executions_keeps_the_job_running() {
    let lab = Lab::new("restart-between").await;
    let job = lab.job(Job::plus().iterations(2));
    let mut runner = lab.runner("Runner").await;

    let execution = runner.claim().await;
    runner.run(execution.uuid, 1.0).await;
    lab.restart().await;
    assert_eq!(get_status(&lab.server, job), JobStatus::Running);

    let execution = runner.claim().await;
    runner.run(execution.uuid, 2.0).await;
    assert_eq!(lab.stored(job), vec![(0, 1.0), (1, 2.0)]);
    assert_eq!(lab.executions(job).len(), 2);
}

/// A restart in the middle of a job keeps its finished executions, takes the result of the one
/// in flight, and sends only the iteration still to run.
#[tokio::test]
async fn a_restart_mid_job_sends_only_what_is_left() {
    let lab = Lab::new("restart-mid").await;
    let job = lab.job(Job::plus().iterations(3));
    let mut runner = lab.runner("Runner").await;

    let execution = runner.claim().await;
    runner.run(execution.uuid, 1.0).await;
    let execution = runner.claim().await;
    runner.running().await;
    lab.restart().await;
    runner.complete(execution.uuid, 2.0).await;
    let execution = runner.claim().await;
    runner.run(execution.uuid, 3.0).await;

    assert_eq!(get_status(&lab.server, job), JobStatus::Processed);
    assert_eq!(lab.stored(job), vec![(0, 1.0), (1, 2.0), (2, 3.0)]);
    assert_eq!(
        lab.executions(job)
            .into_iter()
            .map(|(iteration, _, _)| iteration)
            .collect::<Vec<_>>(),
        vec![0, 1, 2]
    );
}

/// The callback fires once for a job of 3 iterations, when the job has its outcome.
#[tokio::test]
async fn the_callback_fires_once_per_job() {
    let lab = Lab::new("callback").await;
    let job = lab.job(Job::plus().iterations(3));
    insert_pending_callback(&lab.server, job);
    let mut runner = lab.runner("Runner").await;

    for value in [1.0, 2.0, 3.0] {
        let execution = runner.claim().await;
        runner.run(execution.uuid, value).await;
    }

    assert_one_callback(&lab.server, job, "processed").await;
}

// =============================================================================
// Parse on arrival
// =============================================================================

/// A job whose first execution's output Bencher cannot read fails after that execution: no
/// second execution goes out, and the job's error names iteration 0 and the parse error.
///
/// Kills: a server that parses a job's output only once every iteration has run.
#[tokio::test]
async fn an_unreadable_first_execution_fails_the_job() {
    unreadable_first_execution_fails_the_job(Job::plus().iterations(3), "unreadable").await;
}

/// `allow_failure` covers a run that fails, not output Bencher cannot read, so the job still fails
/// after its first execution.
///
/// Kills: a server that makes unreadable output a gap under `allow_failure`.
#[tokio::test]
async fn an_unreadable_first_execution_fails_the_job_under_allow_failure() {
    unreadable_first_execution_fails_the_job(
        Job::plus().iterations(3).allow_failure(),
        "unreadable-allow",
    )
    .await;
}

#[expect(clippy::expect_used, reason = "test helper")]
async fn unreadable_first_execution_fails_the_job(job: Job, label: &str) {
    let lab = Lab::new(label).await;
    let job = lab.job(job);
    let mut runner = lab.runner("Runner").await;
    insert_pending_callback(&lab.server, job);

    let execution = runner.claim().await;
    runner.running().await;
    let ack = runner
        .send(RunnerMessage::Completed {
            job: execution.uuid,
            results: vec![unreadable()],
        })
        .await;
    assert!(matches!(ack, ServerMessage::Ack { .. }), "{ack:?}");

    lab.assert_failed_for(job, "Failed to parse the output of iteration 0")
        .await;
    assert!(runner.poll().await.is_none(), "no second execution");
    assert_eq!(lab.stored(job), Vec::new(), "a failed job is not processed");
    assert_eq!(
        lab.parse_outcome(job),
        Some(ParseOutcome::Failed),
        "the report says its results did not parse"
    );
    assert_eq!(
        lab.execution_status(execution.uuid),
        Some(ExecutionState::COMPLETED),
        "the run was clean, so its execution stays completed"
    );
    let output = lab.output(job).await.expect("the job's output is stored");
    let error = output.error.expect("the job's error");
    assert!(
        error.starts_with(
            "Failed to parse the output of iteration 0: Failed to convert results with adapter"
        ),
        "{error}"
    );
    let stdout: Vec<Option<String>> = output.results.into_iter().map(|run| run.stdout).collect();
    assert_eq!(
        stdout,
        vec![unreadable().stdout],
        "the run's output is kept"
    );
    assert_one_callback(&lab.server, job, "failed").await;
}

/// A job whose output parses in every execution stores the report it stored before the parse on
/// arrival: each run once, as its iteration, a parse of `Parsed`, and no warning.
///
/// Kills: a parse on arrival that writes to the report.
#[tokio::test]
async fn a_readable_job_stores_its_report_once() {
    let lab = Lab::new("readable").await;
    let job = lab.job(Job::plus().iterations(3));
    let mut runner = lab.runner("Runner").await;

    for value in [1.0, 2.0, 3.0] {
        let execution = runner.claim().await;
        runner.run(execution.uuid, value).await;
    }

    assert_eq!(get_status(&lab.server, job), JobStatus::Processed);
    assert_eq!(lab.stored(job), vec![(0, 1.0), (1, 2.0), (2, 3.0)]);
    assert_eq!(lab.parse_outcome(job), Some(ParseOutcome::Parsed));
    assert_eq!(lab.warnings(job), 0);
}

/// A runner that asks for work before its result is acknowledged gets the acknowledgment first, and
/// then the job's next execution, which goes out only once the result is recorded.
///
/// Kills: a channel that reads its next message while it parses a result.
#[tokio::test]
async fn a_result_is_recorded_before_the_next_message() {
    let lab = Lab::new("result-order").await;
    let job = lab.job(Job::plus().iterations(2));
    let mut runner = lab.runner("Runner").await;

    let first = runner.claim().await;
    runner.running().await;
    runner
        .send_only(RunnerMessage::Completed {
            job: first.uuid,
            results: vec![bmf(1.0)],
        })
        .await;
    runner.ready(1).await;

    let ack = runner.recv().await;
    assert!(
        matches!(ack, ServerMessage::Ack { job } if job == Some(first.uuid)),
        "{ack:?}"
    );
    let next = runner.recv().await;
    let ServerMessage::Job(second) = next else {
        panic!("Expected the second execution, got: {next:?}");
    };
    assert_eq!(
        lab.execution_status(first.uuid),
        Some(ExecutionState::COMPLETED)
    );
    runner.run(second.uuid, 2.0).await;
    assert_eq!(get_status(&lab.server, job), JobStatus::Processed);
    assert_eq!(lab.stored(job), vec![(0, 1.0), (1, 2.0)]);
}

/// A result whose runner disconnects before it is acknowledged is recorded all the same.
///
/// Kills: a parse that ends with the connection its result came on.
#[tokio::test]
async fn a_result_outlives_its_connection() {
    let lab = Lab::new("result-disconnect").await;
    let job = lab.job(Job::plus());
    let mut runner = lab.runner("Runner").await;

    let execution = runner.claim().await;
    runner.running().await;
    runner
        .send_only(RunnerMessage::Completed {
            job: execution.uuid,
            results: vec![bmf(1.0)],
        })
        .await;
    drop(runner);

    for _ in 0..1000 {
        if get_status(&lab.server, job) == JobStatus::Processed {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert_eq!(get_status(&lab.server, job), JobStatus::Processed);
    assert_eq!(lab.stored(job), vec![(0, 1.0)]);
}

/// Under `allow_failure`, a run that fails is a gap, and a gap is not parsed: a run that exited
/// non-zero with output Bencher cannot read, and a run with no result, leave the job to run on.
///
/// Kills: a server that parses the output of a run its job does not keep.
#[tokio::test]
async fn a_gap_is_not_parsed() {
    let lab = Lab::new("gap-unread").await;
    let job = lab.job(Job::plus().iterations(4).allow_failure());
    let mut runner = lab.runner("Runner").await;

    let execution = runner.claim().await;
    runner.run(execution.uuid, 1.0).await;

    let execution = runner.claim().await;
    runner.running().await;
    let mut failed = unreadable();
    failed.exit_code = 1;
    let ack = runner
        .send(RunnerMessage::Completed {
            job: execution.uuid,
            results: vec![failed],
        })
        .await;
    assert!(matches!(ack, ServerMessage::Ack { .. }), "{ack:?}");

    let execution = runner.claim().await;
    runner.running().await;
    let ack = runner
        .send(RunnerMessage::Completed {
            job: execution.uuid,
            results: Vec::new(),
        })
        .await;
    assert!(matches!(ack, ServerMessage::Ack { .. }), "{ack:?}");

    let execution = runner.claim().await;
    runner.run(execution.uuid, 4.0).await;

    assert_eq!(get_status(&lab.server, job), JobStatus::Processed);
    assert_eq!(lab.stored(job), vec![(0, 1.0), (3, 4.0)]);
}

/// A `Failed` whose output Bencher cannot read fails the job with the runner's error, and its
/// output is not parsed.
///
/// Kills: a parse on arrival that reads a `Failed` execution's output before it fails the job.
#[tokio::test]
async fn a_failed_execution_is_not_parsed() {
    let lab = Lab::new("failed-unread").await;
    let job = lab.job(Job::plus().iterations(3));
    let mut runner = lab.runner("Runner").await;

    let execution = runner.claim().await;
    runner.running().await;
    let ack = runner
        .send(RunnerMessage::Failed {
            job: execution.uuid,
            results: vec![unreadable()],
            error: "the runner stopped".to_owned(),
            error_code: None,
        })
        .await;
    assert!(matches!(ack, ServerMessage::Ack { .. }), "{ack:?}");

    assert_eq!(get_status(&lab.server, job), JobStatus::Failed);
    assert!(runner.poll().await.is_none(), "no second execution");
    let output = lab.output(job).await.expect("the job's output is stored");
    assert_eq!(output.error.as_deref(), Some("the runner stopped"));
    assert_eq!(lab.parse_outcome(job), None);
}

/// A job of 2 files per iteration parses every file of an execution as it arrives: output Bencher
/// cannot read in the second file of iteration 1 fails the job after that execution.
///
/// Kills: a parse on arrival that reads only an execution's first file or its stdout.
#[tokio::test]
async fn an_unreadable_second_file_fails_the_job() {
    let lab = Lab::new("unreadable-file").await;
    let job = lab.job(Job::plus().iterations(3).file_paths(&["a.json", "b.json"]));
    let mut runner = lab.runner("Runner").await;

    let execution = runner.claim().await;
    runner.running().await;
    let ack = runner
        .send(RunnerMessage::Completed {
            job: execution.uuid,
            results: vec![files(&[
                ("a.json", bmf_text(1.0)),
                ("b.json", bmf_text(2.0)),
            ])],
        })
        .await;
    assert!(matches!(ack, ServerMessage::Ack { .. }), "{ack:?}");
    assert_eq!(get_status(&lab.server, job), JobStatus::Running);

    let execution = runner.claim().await;
    runner.running().await;
    let ack = runner
        .send(RunnerMessage::Completed {
            job: execution.uuid,
            results: vec![files(&[
                ("a.json", bmf_text(3.0)),
                ("b.json", UNREADABLE.to_owned()),
            ])],
        })
        .await;
    assert!(matches!(ack, ServerMessage::Ack { .. }), "{ack:?}");

    assert_eq!(get_status(&lab.server, job), JobStatus::Failed);
    assert!(runner.poll().await.is_none(), "no third execution");
    let output = lab.output(job).await.expect("the job's output is stored");
    let error = output.error.expect("the job's error");
    assert!(
        error.starts_with(
            "Failed to parse the output of iteration 1: Failed to convert results with adapter"
        ),
        "{error}"
    );
}

/// A job at BMF version 1 parses each execution with its report's adapter at version 1: libtest's
/// JSON bench events, which `rust_bench` reads at version 1 only and `json` never reads, complete
/// the job, and each run stores its median and range as its iteration.
///
/// Kills: a parse on arrival at version 0, or with the `json` adapter, in place of the job's.
#[tokio::test]
async fn a_version_1_job_parses_with_its_adapter() {
    let lab = Lab::new("v1-adapter").await;
    let job = lab.job(
        Job::plus()
            .iterations(2)
            .bmf_version(1)
            .adapter(Adapter::RustBench),
    );
    let mut runner = lab.runner("Runner").await;

    for median in [10.0, 20.0] {
        let execution = runner.claim().await;
        runner.running().await;
        let ack = runner
            .send(RunnerMessage::Completed {
                job: execution.uuid,
                results: vec![libtest_bench(median)],
            })
            .await;
        assert!(matches!(ack, ServerMessage::Ack { .. }), "{ack:?}");
    }

    assert_eq!(get_status(&lab.server, job), JobStatus::Processed);
    assert_eq!(lab.parse_outcome(job), Some(ParseOutcome::Parsed));
    assert_eq!(
        lab.stored_metrics(job),
        vec![
            (0, "median".to_owned(), 10.0),
            (0, "range".to_owned(), LIBTEST_DEVIATION),
            (1, "median".to_owned(), 20.0),
            (1, "range".to_owned(), LIBTEST_DEVIATION),
        ]
    );
}

/// A job at BMF version 1 whose first execution's output is BMF version 0 fails after that
/// execution, with the refusal the final processing gives for the job's version.
///
/// Kills: a parse on arrival at version 0 in place of the job's.
#[tokio::test]
async fn a_version_1_job_refuses_version_0_output_on_arrival() {
    let lab = Lab::new("v1-refuses-v0").await;
    let job = lab.job(Job::plus().iterations(3).bmf_version(1));
    let mut runner = lab.runner("Runner").await;

    let execution = runner.claim().await;
    runner.running().await;
    let ack = runner
        .send(RunnerMessage::Completed {
            job: execution.uuid,
            results: vec![bmf(1.0)],
        })
        .await;
    assert!(matches!(ack, ServerMessage::Ack { .. }), "{ack:?}");

    assert_eq!(
        get_status(&lab.server, job),
        JobStatus::Failed,
        "the job fails after its first execution"
    );
    assert!(runner.poll().await.is_none(), "no second execution");
    let output = lab.output(job).await.expect("the job's output is stored");
    let error = output.error.expect("the job's error");
    assert!(
        error.starts_with(
            "Failed to parse the output of iteration 0: Results parsed as BMF version 0, but the remote job was accepted at BMF version 1. Send BMF version 1 results"
        ),
        "{error}"
    );
}

/// A job whose first execution's output holds a key that only Bencher writes fails after that
/// execution, with the refusal the final processing gives.
///
/// Kills: a parse on arrival that reads the output and does not check its keys.
#[tokio::test]
async fn a_reserved_key_fails_the_job_on_arrival() {
    let lab = Lab::new("reserved-key").await;
    let job = lab.job(Job::plus().iterations(3).bmf_version(1));
    let mut runner = lab.runner("Runner").await;

    let execution = runner.claim().await;
    runner.running().await;
    let reserved = serde_json::json!({
        "bench": [{
            "parameters": { "bencher.source": "runner" },
            "measures": { "latency": { "value": 1.0 } },
        }]
    });
    let ack = runner
        .send(RunnerMessage::Completed {
            job: execution.uuid,
            results: vec![stdout(&reserved.to_string())],
        })
        .await;
    assert!(matches!(ack, ServerMessage::Ack { .. }), "{ack:?}");

    assert_eq!(
        get_status(&lab.server, job),
        JobStatus::Failed,
        "the job fails after its first execution"
    );
    assert!(runner.poll().await.is_none(), "no second execution");
    let output = lab.output(job).await.expect("the job's output is stored");
    let error = output.error.expect("the job's error");
    assert!(
        error.starts_with(
            "Failed to parse the output of iteration 0: The parameter key `bencher.source` is reserved"
        ),
        "{error}"
    );
}

// =============================================================================
// Restart safe processing
// =============================================================================

/// A server that stops after 2 of a job's 3 iterations are written processes the job whole at
/// its next start: the report holds what a first try writes, with each iteration once, 1 boundary
/// per metric, each from the history a first try sees, and the same alerts.
///
/// Kills: a reprocess that keeps the earlier try's metrics, boundaries, or alerts, so an iteration
/// is there twice, a metric has 2 boundaries, or a later iteration's baseline counts a value twice,
/// and a clear of the report's results that also removes what its submit stored.
#[tokio::test]
async fn a_restart_mid_results_detects_as_a_first_try() {
    let first = Lab::first_try("mid-threshold-first", Some(Model::PERCENTAGE)).await;
    let (lab, job) = Lab::stopped_mid_results("mid-threshold", Some(Model::PERCENTAGE)).await;

    let lab = lab.reboot().await;

    assert_eq!(get_status(&lab.server, job), JobStatus::Processed);
    let results = lab.results(job);
    assert_eq!(results.boundaries.len(), 3, "1 boundary per metric");
    assert_ne!(results.alerts, Vec::new(), "the threshold alerts");
    assert_eq!(results, first);
}

/// Processing that fails at iteration 1 leaves the report as its submit left it, and the job
/// `Failed` with the refusal recorded.
///
/// Kills: a failure that keeps the iterations written before it.
#[tokio::test]
async fn processing_that_fails_keeps_no_partial_results() {
    let lab = Lab::new("fails-mid").await;
    let job = lab.restart_job(Some(Model::REFUSES_ITERATION_1));
    let mut runner = lab.runner("Runner").await;

    for value in RESTART_VALUES {
        run_restart(&mut runner, value).await;
    }

    lab.assert_failed_without_results(job).await;
}

/// A server that stops after processing fails, before the job is `Failed`, fails the job at its
/// next start, again with no partial results.
///
/// Kills: a failed try whose written iterations a restart finds and keeps.
#[tokio::test]
async fn a_restart_after_processing_fails_keeps_no_partial_results() {
    let lab = Lab::new("fails-restart").await;
    let job = lab.restart_job(Some(Model::REFUSES_ITERATION_1));
    let mut runner = lab.runner("Runner").await;

    lab.run_until_stopped(&mut runner, Stop::AfterProcessing)
        .await;
    assert_eq!(get_status(&lab.server, job), JobStatus::Completed);
    let lab = lab.reboot().await;

    lab.assert_failed_without_results(job).await;
}

/// A server that stops after a job's report is written whole, before the job is `Processed`,
/// moves the job to `Processed` at its next start and writes nothing again.
///
/// Kills: a reprocess of a whole report, which writes iteration 0 again, or which counts the
/// report's warnings twice, and a job given up, with its whole report cleared, for the tries that
/// never returned.
#[tokio::test]
async fn a_restart_after_the_report_is_whole_writes_nothing_again() {
    for tries in [0, 3] {
        let lab = Lab::new(&format!("whole-restart-{tries}")).await;
        let job = lab.restart_job(Some(Model::PERCENTAGE));
        let mut runner = lab.runner("Runner").await;

        lab.run_until_stopped(&mut runner, Stop::AfterProcessing)
            .await;
        assert_eq!(get_status(&lab.server, job), JobStatus::Completed);
        let written = (lab.report_benchmarks(job), lab.results(job));
        lab.set_processing_tries(job, tries);
        let lab = lab.reboot().await;

        assert_eq!(get_status(&lab.server, job), JobStatus::Processed);
        assert_eq!((lab.report_benchmarks(job), lab.results(job)), written);
    }
}

/// A job whose line a changepoint model watches joins the changepoint queue once, in the
/// transaction that makes its report whole, so the task never scans it part written.
///
/// Kills: a job's report queued by each iteration's write, which the task can scan between them.
#[tokio::test]
async fn a_jobs_report_joins_the_changepoint_queue_once_whole() {
    let lab = Lab::changepoints_held("queue-once").await;
    let job = lab.restart_job(Some(Model::PERCENTAGE));
    lab.watch_changepoints();
    let mut runner = lab.runner("Runner").await;

    for value in RESTART_VALUES {
        run_restart(&mut runner, value).await;
    }

    assert_eq!(get_status(&lab.server, job), JobStatus::Processed);
    assert_eq!(lab.queued(job), [0], "1 row, written once");
}

/// A server that stops mid results, whose next start processes the job again, queues the report
/// once, whole.
///
/// Kills: a reprocess that queues the report by each iteration's write, and one that loses its
/// place in the queue.
#[tokio::test]
async fn a_restart_mid_results_queues_the_report_once_whole() {
    let lab = Lab::changepoints_held("queue-mid").await;
    let job = lab.restart_job(Some(Model::PERCENTAGE));
    lab.watch_changepoints();
    lab.stop_mid_results(job).await;

    let lab = lab.reboot().await;

    assert_eq!(get_status(&lab.server, job), JobStatus::Processed);
    assert_eq!(lab.queued(job), [0], "1 row, written once");
}

/// A server that stops after a job's report is whole, before the job is `Processed`, keeps the
/// report's row for the task at its next start, and writes it no more.
///
/// Kills: a report whose row the restart loses, and one queued by each iteration's write.
#[tokio::test]
async fn a_restart_after_the_report_is_whole_keeps_its_place_in_the_queue() {
    let lab = Lab::changepoints_held("queue-whole").await;
    let job = lab.restart_job(Some(Model::PERCENTAGE));
    lab.watch_changepoints();
    let mut runner = lab.runner("Runner").await;

    lab.run_until_stopped(&mut runner, Stop::AfterProcessing)
        .await;
    let lab = lab.reboot().await;

    assert_eq!(get_status(&lab.server, job), JobStatus::Processed);
    assert_eq!(lab.queued(job), [0], "1 row, written once");
}

/// Processing that fails leaves the report out of the changepoint queue, so the task never scans
/// the results that the failure clears.
///
/// Kills: a failed job's report queued by the iterations it wrote before the failure.
#[tokio::test]
async fn processing_that_fails_leaves_nothing_to_scan() {
    let lab = Lab::changepoints_held("queue-fails").await;
    let job = lab.restart_job(Some(Model::REFUSES_ITERATION_1));
    lab.watch_changepoints();
    let mut runner = lab.runner("Runner").await;

    for value in RESTART_VALUES {
        run_restart(&mut runner, value).await;
    }

    lab.assert_failed_without_results(job).await;
    assert_eq!(lab.queued(job), Vec::<i64>::new());
}

/// The commit that makes a watched job's report whole wakes the changepoint task, which scans the
/// report and takes its row out of the queue.
///
/// Kills: a whole report that never wakes the task, so its row waits for another report.
#[tokio::test]
async fn a_whole_jobs_report_wakes_the_changepoint_task() {
    let lab = Lab::new("queue-wake").await;
    let job = lab.restart_job(Some(Model::PERCENTAGE));
    lab.watch_changepoints();
    let mut runner = lab.runner("Runner").await;

    for value in RESTART_VALUES {
        run_restart(&mut runner, value).await;
    }

    assert_eq!(get_status(&lab.server, job), JobStatus::Processed);
    for _ in 0..200 {
        if lab.queued(job).is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(
        lab.queued(job),
        Vec::<i64>::new(),
        "the task scanned the report"
    );
}

/// A report's row in the changepoint queue commits in the transaction that makes it whole: a failed
/// "whole" marker keeps no row, and a failed row keeps no marker.
///
/// Kills: the row written in its own transaction before that write, or after it commits.
#[tokio::test]
async fn the_queue_row_commits_with_the_whole_marker() {
    for (label, table) in [
        ("queue-marker", "job_duration_by_report"),
        ("queue-row", "changepoint_pending"),
    ] {
        let lab = Lab::changepoints_held(label).await;
        let job = lab.restart_job(Some(Model::PERCENTAGE));
        lab.watch_changepoints();
        let mut runner = lab.runner("Runner").await;

        lab.fail_inserts(table, true);
        lab.run_until_stopped(&mut runner, Stop::AfterProcessing)
            .await;
        lab.fail_inserts(table, false);

        assert_eq!(
            (lab.job_duration(job), lab.queued(job)),
            (None, Vec::new()),
            "a failed insert into {table}"
        );
    }
}

/// A server that stops after a job's last execution, before the job is `Completed`, completes and
/// processes the job at its next start.
#[tokio::test]
async fn a_restart_after_the_last_execution_processes_the_job() {
    let first = Lab::first_try("last-execution-first", None).await;
    let lab = Lab::new("last-execution").await;
    let job = lab.restart_job(None);
    let mut runner = lab.runner("Runner").await;

    lab.run_until_stopped(&mut runner, Stop::BeforeCompleted)
        .await;
    assert_eq!(get_status(&lab.server, job), JobStatus::Running);
    let lab = lab.reboot().await;

    assert_eq!(get_status(&lab.server, job), JobStatus::Processed);
    assert_eq!(lab.results(job), first);
}

/// The last write of a job's results, which makes its report whole, commits the parse, the
/// warnings, and the job's duration together: when it fails, none of them stays, so the next
/// start counts each warning once.
///
/// Kills: a job's duration written in a transaction of its own after the warnings.
#[tokio::test]
async fn a_failed_last_write_keeps_none_of_the_processing() {
    let lab = Lab::new("last-write").await;
    let job = lab.job(
        Job::plus()
            .iterations(1)
            .file_paths(&["/output/a.json", "/output/b.json"]),
    );
    let mut runner = lab.runner("Runner").await;
    let execution = runner.claim().await;
    runner.running().await;

    lab.fail_inserts("job_duration_by_report", true);
    lab.stop_at(Stop::AfterProcessing, true);
    runner
        .send_only(RunnerMessage::Completed {
            job: execution.uuid,
            results: vec![files(&[
                ("/output/a.json", bmf_text(1.0)),
                ("/output/b.json", bmf_text(2.0)),
            ])],
        })
        .await;
    runner.closed().await;
    lab.stop_at(Stop::AfterProcessing, false);
    lab.fail_inserts("job_duration_by_report", false);
    assert_eq!(get_status(&lab.server, job), JobStatus::Completed);
    assert_eq!(lab.warnings(job), 0, "the failed write kept no warning");

    let lab = lab.reboot().await;

    assert_eq!(get_status(&lab.server, job), JobStatus::Processed);
    let results = lab.results(job);
    assert_eq!(results.values, vec![(0, 2.0)]);
    assert_eq!(
        results.warnings,
        vec![(
            ReportWarningResource::Metric,
            ReportWarningAction::Ignore,
            1
        )],
        "the later file's value replaced the earlier one's once"
    );
    assert!(results.job_duration.is_some(), "the report is whole");
    assert_eq!(results.parse.1, Some(ParseOutcome::Parsed));
}

/// A restart after a job is `Processed` processes nothing again.
///
/// Kills: a startup that processes a finished job again, or clears its results.
#[tokio::test]
async fn a_restart_after_processed_processes_nothing() {
    let lab = Lab::new("processed-restart").await;
    let job = lab.restart_job(Some(Model::PERCENTAGE));
    let mut runner = lab.runner("Runner").await;
    for value in RESTART_VALUES {
        run_restart(&mut runner, value).await;
    }
    assert_eq!(get_status(&lab.server, job), JobStatus::Processed);
    let written = (lab.report_benchmarks(job), lab.results(job));

    let lab = lab.reboot().await;

    assert_eq!(get_status(&lab.server, job), JobStatus::Processed);
    assert_eq!((lab.report_benchmarks(job), lab.results(job)), written);
}

/// Startup recovery leaves a `Completed` job alone while another task of the server processes
/// it, and processes it whole once that task lets it go.
///
/// Kills: a recovery that processes a job beside the task that completed it, so each clears what
/// the other wrote.
#[tokio::test]
async fn recovery_leaves_a_job_another_task_processes() {
    let (lab, job) = Lab::stopped_mid_results("claimed", None).await;
    let written = lab.report_benchmarks(job);
    let claim = lab.hold(job);

    lab.restart().await;

    assert_eq!(get_status(&lab.server, job), JobStatus::Completed);
    assert_eq!(
        lab.report_benchmarks(job),
        written,
        "recovery wrote nothing"
    );
    drop(claim);
    lab.restart().await;
    assert_eq!(get_status(&lab.server, job), JobStatus::Processed);
    assert_eq!(lab.results(job).values, vec![(0, 1.0), (1, 2.0), (2, 4.0)]);
}

/// A restart that finds a report half written and the job's output lost, with no execution's
/// output to rebuild it from, fails the job with none of its results.
///
/// Kills: a job failed for lost output that keeps the iterations an earlier try wrote.
#[tokio::test]
async fn a_restart_with_the_output_lost_fails_without_partial_results() {
    let (lab, job) = Lab::stopped_mid_results("output-lost", None).await;
    lab.remove_stored(JOB_OUTPUTS);
    lab.corrupt_stored(EXECUTION_OUTPUTS);

    let lab = lab.reboot().await;

    assert_eq!(get_status(&lab.server, job), JobStatus::Failed);
    assert_eq!(lab.results(job).values, Vec::new(), "no partial results");
}

/// A restart that finds a report half written and the job's stored output unreadable rebuilds the
/// output from its executions and processes the job whole.
///
/// Kills: a job with executions sent to `Unknown`, whose execution at iteration 0 collides with
/// the job's own, so the job stays `Completed` at every start.
#[tokio::test]
async fn a_restart_with_unreadable_output_rebuilds_it() {
    let (lab, job) = Lab::stopped_mid_results("output-unreadable", None).await;
    lab.corrupt_stored(JOB_OUTPUTS);

    let lab = lab.reboot().await;

    assert_eq!(get_status(&lab.server, job), JobStatus::Processed);
    assert_eq!(lab.results(job).values, vec![(0, 1.0), (1, 2.0), (2, 4.0)]);
}

/// A restart that finds a whole report moves its job to `Processed`, whatever became of the job's
/// output and its executions' outputs.
///
/// Kills: a whole report's job left `Completed` or failed because no output can be read.
#[tokio::test]
async fn a_whole_report_with_unreadable_output_is_processed() {
    let lab = Lab::new("whole-unreadable").await;
    let job = lab.restart_job(None);
    let mut runner = lab.runner("Runner").await;
    lab.run_until_stopped(&mut runner, Stop::AfterProcessing)
        .await;
    let written = (lab.report_benchmarks(job), lab.results(job));
    lab.corrupt_stored(JOB_OUTPUTS);
    lab.corrupt_stored(EXECUTION_OUTPUTS);

    let lab = lab.reboot().await;

    assert_eq!(get_status(&lab.server, job), JobStatus::Processed);
    assert_eq!((lab.report_benchmarks(job), lab.results(job)), written);
}

/// A clear of an earlier try that keeps failing leaves the job `Completed` with the report as it
/// found it, and the next start clears it and processes the job whole.
///
/// Kills: a failed clear that fails the job with the earlier try's results.
#[tokio::test]
async fn a_clear_that_keeps_failing_leaves_the_job_completed() {
    let (lab, job) = Lab::stopped_mid_results("clear-fails", None).await;
    lab.fail_result_deletes(true);

    let lab = lab.reboot().await;

    assert_eq!(get_status(&lab.server, job), JobStatus::Completed);
    assert_eq!(lab.results(job).values, vec![(0, 1.0), (1, 2.0)]);
    lab.fail_result_deletes(false);
    let lab = lab.reboot().await;
    assert_eq!(get_status(&lab.server, job), JobStatus::Processed);
    assert_eq!(lab.results(job).values, vec![(0, 1.0), (1, 2.0), (2, 4.0)]);
}

/// When processing fails and the clear of what it wrote keeps failing, the job stays `Completed`,
/// and the next start clears it and fails it with none of its results.
///
/// Kills: a job failed with the iterations its failed processing wrote.
#[tokio::test]
async fn a_failed_clear_after_a_failure_leaves_the_job_completed() {
    let lab = Lab::new("failure-clear-fails").await;
    let job = lab.restart_job(Some(Model::REFUSES_ITERATION_1));
    let mut runner = lab.runner("Runner").await;
    lab.fail_result_deletes(true);
    for value in RESTART_VALUES {
        run_restart(&mut runner, value).await;
    }

    assert_eq!(get_status(&lab.server, job), JobStatus::Completed);
    assert_eq!(lab.results(job).values, vec![(0, 1.0)]);
    lab.fail_result_deletes(false);
    let lab = lab.reboot().await;
    lab.assert_failed_without_results(job).await;
}

/// A failed job's error is recorded with its `Failed` status, so a restart before its output is
/// stored keeps it, and the job's reader reads it.
///
/// Kills: an error that only the stored output holds.
#[tokio::test]
async fn a_failed_jobs_error_survives_a_restart_before_its_output() {
    const ERROR: &str = "Benchmark exited with non-zero exit code: 1";
    let lab = Lab::new("error-restart").await;
    let job = lab.job(Job::plus().iterations(1));
    let mut runner = lab.runner("Runner").await;
    let execution = runner.claim().await;
    runner.running().await;
    runner
        .resend(RunnerMessage::Failed {
            job: execution.uuid,
            results: vec![exit(1)],
            error: ERROR.to_owned(),
            error_code: None,
        })
        .await;
    assert_eq!(get_status(&lab.server, job), JobStatus::Failed);
    lab.remove_stored(JOB_OUTPUTS);

    let lab = lab.reboot().await;

    let output = lab.read_job(job).await.output;
    assert_eq!(
        output.and_then(|output| output.error).as_deref(),
        Some(ERROR)
    );
}

/// A job whose earlier try stored a results error and that a restart then processes whole holds
/// no error, in its stored output or for its reader.
///
/// Kills: a stale error that outlives the success.
#[tokio::test]
async fn a_later_success_clears_a_stale_error() {
    let (lab, job) = Lab::stopped_mid_results("stale-error", None).await;
    let mut stale = lab.output(job).await.expect("the job's output is stored");
    stale.error = Some("Unclaimed organization has exceeded the daily rate limit".to_owned());
    lab.server
        .context()
        .oci_storage()
        .job_output()
        .put(lab.project_uuid, job, &stale)
        .await
        .expect("Failed to store the stale error");

    let lab = lab.reboot().await;

    assert_eq!(get_status(&lab.server, job), JobStatus::Processed);
    let stored = lab.output(job).await.expect("the job's output is stored");
    assert_eq!(stored.error, None, "the stored output");
    let read = lab.read_job(job).await.output;
    assert_eq!(read.and_then(|output| output.error), None, "the reader");
}

/// A job that another task works on is left alone by the task that its last result gives it to, and
/// the next recovery completes it and processes it whole.
///
/// Kills: a completion that processes a job beside another task.
#[tokio::test]
async fn a_completion_leaves_a_job_another_task_works_on() {
    let lab = Lab::new("completion-claimed").await;
    let job = lab.restart_job(None);
    let mut runner = lab.runner("Runner").await;
    let (last, runs) = RESTART_VALUES
        .split_last()
        .expect("A restart test runs its job");
    for value in runs {
        run_restart(&mut runner, *value).await;
    }
    let claim = lab.hold(job);

    run_restart(&mut runner, *last).await;

    assert_eq!(get_status(&lab.server, job), JobStatus::Running);
    assert_eq!(
        lab.report_benchmarks(job),
        Vec::<i32>::new(),
        "the completion wrote nothing"
    );
    drop(claim);
    lab.restart().await;
    assert_eq!(get_status(&lab.server, job), JobStatus::Processed);
}

/// A try that fails before it parses, after an earlier try recorded a parse, leaves the report
/// with no parse, as its submit left it.
///
/// Kills: a clear that keeps the parse an earlier try recorded.
#[tokio::test]
async fn a_retry_that_fails_before_parsing_keeps_no_earlier_parse() {
    let (lab, job) = Lab::stopped_mid_results("earlier-parse", None).await;
    lab.set_parse(job, (Some(Adapter::Json), Some(ParseOutcome::Parsed)));
    // A private project with no plan is refused before its results are parsed.
    lab.make_private();

    let lab = lab.reboot().await;

    assert_eq!(get_status(&lab.server, job), JobStatus::Failed);
    let results = lab.results(job);
    assert_eq!(results.values, Vec::new());
    assert_eq!(results.parse, (None, None));
}

/// Recovery leaves a job that has its outcome since the startup read it, here failed when the
/// other job of the lab was processed.
///
/// Kills: a recovery that processes a job no longer `Completed`, so a `Failed` job gets results.
#[tokio::test]
async fn recovery_leaves_a_job_that_changed_since_its_startup_read() {
    let lab = Lab::new("changed-since-read").await;
    let jobs = [lab.completed_job(1.0).await, lab.completed_job(2.0).await];
    let ids = jobs.map(|job| lab.job_id(job));
    lab.fail_the_other_once_one_is_processed(ids);

    let lab = lab.reboot().await;

    let outcomes = jobs.map(|job| {
        (
            get_status(&lab.server, job),
            lab.report_benchmarks(job).len(),
        )
    });
    let mut sorted = outcomes;
    sorted.sort_by_key(|(status, _)| *status == JobStatus::Failed);
    assert_eq!(
        sorted,
        [(JobStatus::Processed, 1), (JobStatus::Failed, 0)],
        "{outcomes:?}"
    );
}

/// A job whose results are refused records the refusal with its `Failed` status, so a restart
/// before its output is stored keeps it, and the job's reader reads it.
///
/// Kills: a results error that only the stored output holds.
#[tokio::test]
async fn a_results_error_survives_a_restart_before_its_output() {
    let lab = Lab::new("results-error-restart").await;
    let job = lab.restart_job(Some(Model::REFUSES_ITERATION_1));
    let mut runner = lab.runner("Runner").await;
    for value in RESTART_VALUES {
        run_restart(&mut runner, value).await;
    }
    assert_eq!(get_status(&lab.server, job), JobStatus::Failed);
    lab.remove_stored(JOB_OUTPUTS);

    let lab = lab.reboot().await;

    let error = lab
        .read_job(job)
        .await
        .output
        .and_then(|output| output.error);
    assert!(
        error
            .as_deref()
            .is_some_and(|error| error.starts_with("Invalid Boundary")),
        "{error:?}"
    );
}

/// A whole report's job whose stored output keeps an error an earlier try left shows no error once
/// it is `Processed`.
///
/// Kills: a reader that shows a stored error for a job that did not fail.
#[tokio::test]
async fn a_whole_reports_job_shows_no_stale_error() {
    let lab = Lab::new("stale-whole").await;
    let job = lab.restart_job(None);
    let mut runner = lab.runner("Runner").await;
    lab.run_until_stopped(&mut runner, Stop::AfterProcessing)
        .await;
    lab.store_stale_error(job).await;

    let lab = lab.reboot().await;

    assert_eq!(get_status(&lab.server, job), JobStatus::Processed);
    let read = lab.read_job(job).await.output;
    assert_eq!(read.and_then(|output| output.error), None);
}

/// A job whose stale error stays in its stored output, because the store of its cleaned output
/// fails, shows no error once it is `Processed`.
///
/// Kills: a reader that shows a stored error for a job that did not fail.
#[tokio::test]
async fn a_failed_clean_up_shows_no_stale_error() {
    let (lab, job) = Lab::stopped_mid_results("stale-clean-up", None).await;
    lab.store_stale_error(job).await;
    lab.set_stored_mode(JOB_OUTPUTS, READ_ONLY);

    let lab = lab.reboot().await;

    lab.set_stored_mode(JOB_OUTPUTS, WRITABLE);
    assert_eq!(get_status(&lab.server, job), JobStatus::Processed);
    let stored = lab.output(job).await.and_then(|output| output.error);
    assert!(stored.is_some(), "the store of the cleaned output failed");
    let read = lab.read_job(job).await.output;
    assert_eq!(read.and_then(|output| output.error), None);
}

/// A clear of an earlier try that fails once is tried again in the same start, and the job is
/// processed whole.
///
/// Kills: a clear tried once, which leaves the job for the next start.
#[tokio::test]
async fn a_clear_that_fails_once_is_tried_again() {
    let (lab, job) = Lab::stopped_mid_results("clear-fails-once", None).await;
    lab.fail_the_first_result_delete();

    let lab = lab.reboot().await;

    assert_eq!(get_status(&lab.server, job), JobStatus::Processed);
    assert_eq!(lab.results(job).values, vec![(0, 1.0), (1, 2.0), (2, 4.0)]);
}

/// Recovery stores the output it rebuilds from a job's executions, so the job's reader reads it.
///
/// Kills: a rebuilt output that only processing sees.
#[tokio::test]
async fn a_rebuilt_output_is_stored_for_the_reader() {
    let (lab, job) = Lab::stopped_mid_results("rebuilt-stored", None).await;
    lab.remove_stored(JOB_OUTPUTS);

    let lab = lab.reboot().await;

    assert_eq!(get_status(&lab.server, job), JobStatus::Processed);
    let read = lab.read_job(job).await.output;
    assert_eq!(read.map(|output| output.results.len()), Some(3));
}

/// A store that cannot be read at recovery leaves the job `Completed` with its report as found,
/// and the next start processes it whole.
///
/// Kills: a job failed for good by a store that could not be read for a moment.
#[tokio::test]
async fn a_store_that_cannot_be_read_leaves_the_job_completed() {
    let (lab, job) = Lab::stopped_mid_results("store-unreadable", None).await;
    lab.set_stored_mode(JOB_OUTPUTS, NO_ACCESS);
    lab.set_stored_mode(EXECUTION_OUTPUTS, NO_ACCESS);

    let lab = lab.reboot().await;

    lab.set_stored_mode(JOB_OUTPUTS, WRITABLE);
    lab.set_stored_mode(EXECUTION_OUTPUTS, WRITABLE);
    assert_eq!(get_status(&lab.server, job), JobStatus::Completed);
    assert_eq!(lab.results(job).values, vec![(0, 1.0), (1, 2.0)]);
    let lab = lab.reboot().await;
    assert_eq!(get_status(&lab.server, job), JobStatus::Processed);
    assert_eq!(lab.results(job).values, vec![(0, 1.0), (1, 2.0), (2, 4.0)]);
}

/// A stored output the store cannot read, with an execution's output missing, leaves the job
/// `Completed`: only a missing or unparsable stored output counts as lost.
///
/// Kills: a store that could not be read counted as a lost output.
#[tokio::test]
async fn an_unreadable_store_with_a_missing_execution_leaves_the_job_completed() {
    let (lab, job) = Lab::stopped_mid_results("store-unreadable-missing", None).await;
    lab.set_stored_mode(JOB_OUTPUTS, NO_ACCESS);
    lab.remove_stored(EXECUTION_OUTPUTS);

    let lab = lab.reboot().await;

    lab.set_stored_mode(JOB_OUTPUTS, WRITABLE);
    assert_eq!(get_status(&lab.server, job), JobStatus::Completed);
    assert_eq!(lab.results(job).values, vec![(0, 1.0), (1, 2.0)]);
    let lab = lab.reboot().await;
    assert_eq!(get_status(&lab.server, job), JobStatus::Processed);
    assert_eq!(lab.results(job).values, vec![(0, 1.0), (1, 2.0), (2, 4.0)]);
}

/// A missing stored output with an execution's output the store cannot read leaves the job
/// `Completed`, and the next start rebuilds and processes it.
///
/// Kills: every rebuild error counted as a lost output.
#[tokio::test]
async fn an_unreadable_execution_output_leaves_the_job_completed() {
    let (lab, job) = Lab::stopped_mid_results("execution-unreadable", None).await;
    lab.remove_stored(JOB_OUTPUTS);
    lab.set_stored_mode(EXECUTION_OUTPUTS, NO_ACCESS);

    let lab = lab.reboot().await;

    lab.set_stored_mode(EXECUTION_OUTPUTS, WRITABLE);
    assert_eq!(get_status(&lab.server, job), JobStatus::Completed);
    assert_eq!(lab.results(job).values, vec![(0, 1.0), (1, 2.0)]);
    let lab = lab.reboot().await;
    assert_eq!(get_status(&lab.server, job), JobStatus::Processed);
    assert_eq!(lab.results(job).values, vec![(0, 1.0), (1, 2.0), (2, 4.0)]);
}

/// An unparsable stored output with every execution's output missing fails the job with none of
/// its results.
///
/// Kills: an unparsable output, or a missing execution output, counted as one a later start reads.
#[tokio::test]
async fn an_unparsable_output_with_no_execution_output_fails_the_job() {
    let (lab, job) = Lab::stopped_mid_results("unparsable-missing", None).await;
    lab.corrupt_stored(JOB_OUTPUTS);
    lab.remove_stored(EXECUTION_OUTPUTS);

    let lab = lab.reboot().await;

    assert_eq!(get_status(&lab.server, job), JobStatus::Failed);
    assert_eq!(lab.results(job).values, Vec::new());
}

/// A rebuild that cannot read the job's executions leaves the job `Completed`, and the next start
/// rebuilds and processes it.
///
/// Kills: a database error in the rebuild counted as a lost output.
#[tokio::test]
async fn a_database_error_in_the_rebuild_leaves_the_job_completed() {
    let (lab, job) = Lab::stopped_mid_results("rebuild-database", None).await;
    lab.remove_stored(JOB_OUTPUTS);
    lab.hide_executions(true);

    let lab = lab.reboot().await;

    lab.hide_executions(false);
    assert_eq!(get_status(&lab.server, job), JobStatus::Completed);
    assert_eq!(lab.results(job).values, vec![(0, 1.0), (1, 2.0)]);
    let lab = lab.reboot().await;
    assert_eq!(get_status(&lab.server, job), JobStatus::Processed);
    assert_eq!(lab.results(job).values, vec![(0, 1.0), (1, 2.0), (2, 4.0)]);
}

/// A start that finds a job past its last execution while the store cannot read any of its
/// outputs completes the job unprocessed and leaves it `Completed`, and the next start processes it.
///
/// Kills: a startup that fails a job for a store that could not be read for a moment.
#[tokio::test]
async fn a_store_that_cannot_be_read_at_startup_leaves_the_job_completed() {
    let lab = Lab::new("startup-unreadable").await;
    let job = lab.restart_job(None);
    let mut runner = lab.runner("Runner").await;
    lab.run_until_stopped(&mut runner, Stop::BeforeCompleted)
        .await;
    assert_eq!(get_status(&lab.server, job), JobStatus::Running);
    lab.set_stored_mode(JOB_OUTPUTS, NO_ACCESS);
    lab.set_stored_mode(EXECUTION_OUTPUTS, NO_ACCESS);

    let lab = lab.reboot().await;

    lab.set_stored_mode(JOB_OUTPUTS, WRITABLE);
    lab.set_stored_mode(EXECUTION_OUTPUTS, WRITABLE);
    assert_eq!(get_status(&lab.server, job), JobStatus::Completed);
    assert_eq!(lab.results(job).values, Vec::new());
    let lab = lab.reboot().await;
    assert_eq!(get_status(&lab.server, job), JobStatus::Processed);
    assert_eq!(lab.results(job).values, vec![(0, 1.0), (1, 2.0), (2, 4.0)]);
}

/// A start that finds a job with 3 tries at its processing that never returned fails it with none
/// of the results its tries wrote, fires its callback, and processes the next job.
///
/// Kills: a recovery that takes up a job that ended every process that tried it, so no start gets
/// past it.
#[tokio::test]
async fn a_start_gives_up_a_job_whose_tries_never_returned() {
    let (lab, lost) = Lab::stopped_mid_results("tries", None).await;
    lab.set_processing_tries(lost, 3);
    insert_pending_callback(&lab.server, lost);
    let next = lab.completed_job(8.0).await;

    let lab = lab.reboot().await;

    lab.assert_failed_for(lost, "None of 3 tries").await;
    assert_eq!(lab.results(lost).values, Vec::new());
    assert_one_callback(&lab.server, lost, "failed").await;
    assert_eq!(get_status(&lab.server, next), JobStatus::Processed);
}

/// A start that finds a job past its last execution with 3 tries that never returned fails it too.
///
/// Kills: a count that only the recovery of `Completed` jobs reads.
#[tokio::test]
async fn a_start_gives_up_a_job_in_progress_whose_tries_never_returned() {
    let lab = Lab::new("tries-in-progress").await;
    let job = lab.restart_job(None);
    let mut runner = lab.runner("Runner").await;
    lab.run_until_stopped(&mut runner, Stop::BeforeCompleted)
        .await;
    lab.set_processing_tries(job, 3);

    let lab = lab.reboot().await;

    lab.assert_failed_for(job, "None of 3 tries").await;
    assert_eq!(lab.results(job).values, Vec::new());
}

/// A start takes up a job with a try left, and forgets the tries once one returns.
///
/// Kills: a job given up a try early, and a count that only grows.
#[tokio::test]
async fn a_start_processes_a_job_with_a_try_left() {
    let (lab, job) = Lab::stopped_mid_results("try-left", None).await;
    lab.set_processing_tries(job, 2);

    let lab = lab.reboot().await;

    assert_eq!(get_status(&lab.server, job), JobStatus::Processed);
    assert_eq!(lab.results(job).values, vec![(0, 1.0), (1, 2.0), (2, 4.0)]);
    assert_eq!(lab.processing_tries(job), 0);
}

/// A runner's last result is processed as a counted try, so a process that it ends leaves the try
/// for the next start to count.
///
/// Kills: a count that only the recovery at startup writes.
#[tokio::test]
async fn a_live_try_is_counted_while_it_runs() {
    let lab = Lab::new("live-try").await;
    let job = lab.job(Job::plus().iterations(1));
    let mut runner = lab.runner("Runner").await;
    let most = Arc::new(AtomicI32::new(0));
    lab.at_clock_reads({
        let most = Arc::clone(&most);
        let tries = lab.tries_reader(job);
        move || {
            most.fetch_max(tries(), Ordering::Relaxed);
        }
    });

    let execution = runner.claim().await;
    runner.run(execution.uuid, 1.0).await;

    assert_eq!(get_status(&lab.server, job), JobStatus::Processed);
    assert_eq!(most.load(Ordering::Relaxed), 1, "the try was not counted");
    assert_eq!(lab.processing_tries(job), 0);
}

/// A job whose processing panics inside a write leaves the start running with its try counted. The
/// write is rolled back, so the next job's writes commit, and the next start processes the job.
///
/// Kills: a panic that ends the start, and a transaction left open on the writer connection, which
/// every later write joins and none commits.
#[tokio::test]
async fn a_start_goes_on_past_a_job_whose_processing_panics() {
    let lab = Lab::changepoints_held("panics").await;
    let panics = lab.completed_job(1.0).await;
    let next = lab.completed_job(2.0).await;
    // The last write that makes the report whole.
    lab.panic_at_the_next("UPDATE `alert`").await;

    lab.restart().await;

    assert_eq!(get_status(&lab.server, panics), JobStatus::Completed);
    assert_eq!(lab.processing_tries(panics), 1);
    assert_eq!(lab.job_duration(panics), None, "the write is rolled back");
    assert_eq!(get_status(&lab.server, next), JobStatus::Processed);
    let lab = lab.reboot().await;
    assert_eq!(get_status(&lab.server, panics), JobStatus::Processed);
    assert_eq!(lab.results(panics).values, vec![(0, 1.0)]);
    assert_eq!(lab.processing_tries(panics), 0);
}

/// The server's own look at its jobs goes on past a job whose settling panics, with the job's try
/// counted, and gives that job up once its tries are used up.
///
/// Kills: a panic that ends the server, or the look at the jobs after it, and a job that every look
/// tries again for good.
#[tokio::test]
async fn a_look_goes_on_past_a_job_whose_settling_panics() {
    let lab = Lab::new("look-panics").await;
    let mut jobs = Vec::new();
    for value in [1.0, 2.0] {
        jobs.push(lab.job_with_its_profile_left(value).await.0);
    }
    lab.advance(profile::LONGEST_WAIT);

    lab.panic_at_the_next(END_OF_JOB).await;
    lab.settle().await;
    let (panicked, settled): (Vec<JobUuid>, Vec<JobUuid>) = jobs
        .into_iter()
        .partition(|job| get_status(&lab.server, *job) == JobStatus::Running);
    let (&[panicked], &[settled]) = (panicked.as_slice(), settled.as_slice()) else {
        panic!("1 job panicked and 1 is settled: {panicked:?}, {settled:?}");
    };
    assert_eq!(get_status(&lab.server, settled), JobStatus::Processed);
    assert_eq!(lab.processing_tries(settled), 0);
    assert_eq!(lab.processing_tries(panicked), 1);

    lab.panic_at_the_next(END_OF_JOB).await;
    lab.settle().await;
    assert_eq!(get_status(&lab.server, panicked), JobStatus::Running);
    lab.panic_at_the_next(END_OF_JOB).await;
    lab.settle().await;
    lab.assert_failed_for(panicked, "None of 3 tries").await;
    assert_eq!(lab.results(panicked).values, Vec::new());
}

/// A job that is out of time, and whose failure panics at a look, at a start, and at a look again, is
/// given up once its tries are used up, and sends its callback at once.
///
/// Kills: a count of the tries at a job's results alone, so every look tries to fail the job for good,
/// a start that forgets the tries before it, and a callback that waits for the next start.
#[tokio::test]
async fn a_look_gives_up_a_job_whose_failure_panics() {
    let lab = Lab::new("look-failure").await;
    let job = lab.out_of_time_job().await;
    insert_pending_callback(&lab.server, job);

    lab.panic_at_the_next(END_OF_JOB).await;
    lab.settle().await;
    assert_eq!(get_status(&lab.server, job), JobStatus::Running);
    assert_eq!(lab.processing_tries(job), 1);

    lab.panic_at_the_next(END_OF_JOB).await;
    lab.restart().await;
    assert_eq!(get_status(&lab.server, job), JobStatus::Running);
    assert_eq!(lab.processing_tries(job), 2);

    lab.panic_at_the_next(END_OF_JOB).await;
    lab.settle().await;
    lab.assert_failed_for(job, "None of 3 tries").await;
    assert_one_callback(&lab.server, job, "failed").await;
}

/// A look goes on past a job whose giving up panics too.
///
/// Kills: a panic there that ends the server, which each of its starts then meets again.
#[tokio::test]
async fn a_look_goes_on_past_a_job_whose_giving_up_panics() {
    let lab = Lab::new("look-give-up").await;
    let job = lab.out_of_time_job().await;
    lab.set_processing_tries(job, 2);
    panic_at_each(
        &mut *lab.server.context().database.connection.lock().await,
        END_OF_JOB,
    );

    lab.settle().await;

    assert_eq!(get_status(&lab.server, job), JobStatus::Running);
    assert_eq!(lab.processing_tries(job), 3);
}

/// A job whose processing panics once a look has completed it is taken up by the next look, until its
/// tries are used up. A job that is `Completed` for another reason waits for the next start.
///
/// Kills: a completed job that nothing looks at until the next start, one that every look tries again
/// for good, and a look that reads the output of a job its store could not read again and again.
#[tokio::test]
async fn a_look_takes_up_a_job_whose_processing_panicked() {
    for (panics, status, told, values) in [
        (1, JobStatus::Processed, "processed", vec![(0, 1.0)]),
        (3, JobStatus::Failed, "failed", Vec::new()),
    ] {
        let lab = Lab::changepoints_held(&format!("look-processing-{panics}")).await;
        let deferred = lab.completed_job(2.0).await;
        let (job, _) = lab.job_with_its_profile_left(1.0).await;
        insert_pending_callback(&lab.server, job);
        lab.advance(profile::LONGEST_WAIT);

        for tries in 1..=panics {
            // The last write that makes the report whole.
            lab.panic_at_the_next("UPDATE `alert`").await;
            lab.settle().await;
            assert_eq!(get_status(&lab.server, job), JobStatus::Completed);
            assert_eq!(lab.processing_tries(job), tries);
        }
        lab.settle().await;

        assert_eq!(get_status(&lab.server, job), status);
        assert_eq!(lab.results(job).values, values);
        assert_one_callback(&lab.server, job, told).await;
        assert_eq!(get_status(&lab.server, deferred), JobStatus::Completed);
    }
}

/// Runners that come back while the store is slow to give a job's output make 1 try at it: the first
/// works on the job, and the others leave it to that one, as does a start whose recovery runs beside
/// them.
///
/// Kills: tries that run beside each other and add up, so that a start gives up a healthy job, and the
/// whole output of a job in memory once for each runner.
#[tokio::test]
async fn runners_that_come_back_together_make_1_try() {
    let lab = Lab::new("together").await;
    let (job, execution) = lab.job_with_its_profile_left(1.0).await;
    lab.advance(profile::LONGEST_WAIT);
    let mut first = profiler(&lab, "First").await;
    let mut others = [
        profiler(&lab, "Second").await,
        profiler(&lab, "Third").await,
    ];
    let slow = lab.slow_down_reads(execution);

    first.ready(1).await;
    let mut left = lab.come_back_during_a_try(job, &mut others).await;
    let tries = lab.processing_tries(job);
    left.push(
        tokio::time::timeout(NO_SLOW_READ, lab.restart())
            .await
            .is_ok(),
    );
    let status = get_status(&lab.server, job);
    drop(slow);

    assert_eq!(
        (tries, status, left),
        (1, JobStatus::Running, vec![true; 3]),
        "the count, the job, and whether each left it alone"
    );
}

/// A start holds the job in progress that it works on: runners that come back while the store is slow
/// to give the job's output leave it to the start.
///
/// Kills: a start that works on a job beside a runner's task, so that the end of the process adds 2
/// tries, and the job's whole output is in memory twice.
#[tokio::test]
async fn runners_that_come_back_during_a_start_leave_it_its_job() {
    let lab = Lab::new("start-holds").await;
    let (job, execution) = lab.job_with_its_profile_left(1.0).await;
    lab.advance(profile::LONGEST_WAIT);
    let mut runners = [
        profiler(&lab, "First").await,
        profiler(&lab, "Second").await,
    ];
    let slow = lab.slow_down_reads(execution);

    let coming_back = async {
        let left = lab.come_back_during_a_try(job, &mut runners).await;
        let seen = (
            lab.processing_tries(job),
            get_status(&lab.server, job),
            left,
        );
        // The start ends once its read does.
        drop(slow);
        seen
    };
    let ((), seen) = futures::future::join(lab.restart(), coming_back).await;

    assert_eq!(
        seen,
        (1, JobStatus::Running, vec![true; 2]),
        "the count, the job, and whether each left it alone"
    );
}

/// A start and a look leave a job in progress to the task that holds it, and the next look ends it.
///
/// Kills: a start or a look that works on a job beside another task, so that both count a try.
#[tokio::test]
async fn a_start_and_a_look_leave_a_job_another_task_works_on() {
    let lab = Lab::new("held").await;
    let job = lab.out_of_time_job().await;
    let claim = lab.hold(job);

    lab.restart().await;
    assert_eq!(get_status(&lab.server, job), JobStatus::Running);
    lab.settle().await;
    assert_eq!(get_status(&lab.server, job), JobStatus::Running);

    drop(claim);
    lab.settle().await;
    assert_eq!(get_status(&lab.server, job), JobStatus::Failed);
}

/// A look holds a job whose failure panics for each write: the failure, the count of the panic, and
/// the giving up.
///
/// Kills: a job given up for the running try of a task that took it after the panic.
#[tokio::test]
async fn a_look_holds_a_job_from_its_failure_to_its_giving_up() {
    let lab = Lab::new("look-holds").await;
    let job = lab.out_of_time_job().await;
    lab.set_processing_tries(job, 2);
    let held = Arc::new(Mutex::new(Vec::new()));
    let context = lab.server.context();
    context
        .database
        .connection
        .lock()
        .await
        .set_instrumentation({
            let held = Arc::clone(&held);
            let jobs = context.processing_jobs.clone();
            let job_id = lab.job_id(job);
            move |event: InstrumentationEvent<'_>| {
                if let InstrumentationEvent::StartQuery { query, .. } = event
                    && query.to_string().contains("UPDATE `job` SET")
                {
                    let mut held = held.lock().unwrap_or_else(PoisonError::into_inner);
                    held.push(jobs.claim(job_id).is_none());
                    assert!(held.len() > 1, "injected panic");
                }
            }
        });

    lab.settle().await;

    lab.assert_failed_for(job, "None of 3 tries").await;
    let held = held.lock().unwrap_or_else(PoisonError::into_inner);
    assert_eq!(*held, [true; 3]);
}

/// A look counts the tries of a completed job once no other task works on it: of 2 jobs with 3 tries,
/// the one whose last try returns while the look is at the other is processed.
///
/// Kills: a job given up for a try that still ran when the look listed it.
#[tokio::test]
async fn a_look_gives_up_no_job_whose_try_returned_since_it_was_listed() {
    let lab = Lab::new("returned").await;
    let jobs = [lab.completed_job(1.0).await, lab.completed_job(2.0).await];
    for job in jobs {
        lab.set_processing_tries(job, 3);
    }
    lab.forget_the_tries_of_the_other_once_one_has_its_outcome(jobs.map(|job| lab.job_id(job)));

    lab.settle().await;

    let mut statuses = jobs.map(|job| get_status(&lab.server, job));
    statuses.sort_by_key(|status| *status == JobStatus::Processed);
    assert_eq!(statuses, [JobStatus::Failed, JobStatus::Processed]);
}

/// A job whose failure panics once it is committed still sends its callback.
///
/// Kills: a callback that waits for the next start.
#[tokio::test]
async fn a_look_sends_the_callback_of_a_job_that_panicked_after_its_outcome() {
    let lab = Lab::new("look-callback").await;
    let job = lab.out_of_time_job().await;
    insert_pending_callback(&lab.server, job);
    let log = slog::Logger::root(PanicAt("Job failed"), slog::o!());

    settle_between_executions(&log, lab.server.context())
        .await
        .expect("the server goes on");

    assert_eq!(get_status(&lab.server, job), JobStatus::Failed);
    assert_one_callback(&lab.server, job, "failed").await;
}

/// A start that leaves a transaction open ends with an error, whether it settled a job in progress or
/// processed a completed one.
///
/// Kills: a server that goes on after either with a transaction open on the writer connection, which
/// every later write joins and none commits.
#[tokio::test]
async fn a_transaction_that_a_start_leaves_open_ends_the_start() {
    let lab = Lab::new("start-settling-open").await;
    lab.out_of_time_job().await;
    lab.assert_a_start_leaves_open(END_OF_JOB).await;

    let lab = Lab::changepoints_held("start-processing-open").await;
    lab.completed_job(1.0).await;
    // The last write that makes the report whole.
    lab.assert_a_start_leaves_open("UPDATE `alert`").await;
}

/// A look that leaves a transaction open ends with an error, whether the job was completed, or was in
/// progress and then given up.
///
/// Kills: a server that goes on after either, and commits no later write.
#[tokio::test]
async fn a_transaction_that_a_look_leaves_open_ends_the_look() {
    let lab = Lab::changepoints_held("look-completed-open").await;
    let job = lab.completed_job(1.0).await;
    lab.set_processing_tries(job, 1);
    // The last write that makes the report whole.
    lab.assert_a_look_leaves_open("UPDATE `alert`", 1).await;

    let lab = Lab::new("look-give-up-open").await;
    let job = lab.out_of_time_job().await;
    lab.set_processing_tries(job, 2);
    // The failure of the job panics first, and is rolled back.
    lab.assert_a_look_leaves_open(END_OF_JOB, 2).await;
}

/// A runner's result is processed whatever tries of earlier processes the job counts, and forgets
/// them.
///
/// Kills: a live job given up like one that ended every start that tried it.
#[tokio::test]
async fn a_live_job_is_processed_with_its_tries_used_up() {
    let lab = Lab::new("live-used-up").await;
    let job = lab.job(Job::plus().iterations(1));
    lab.set_processing_tries(job, 3);
    let mut runner = lab.runner("Runner").await;

    let execution = runner.claim().await;
    runner.run(execution.uuid, 1.0).await;

    assert_eq!(get_status(&lab.server, job), JobStatus::Processed);
    assert_eq!(lab.processing_tries(job), 0);
}

/// A job that 5 starts leave for a later one, because the store cannot read its output, has no try
/// counted, and is processed once the store is back.
///
/// Kills: a count of the tries that returned, which fails a job for an outage.
#[tokio::test]
async fn a_deferred_job_uses_up_no_try() {
    let (mut lab, job) = Lab::stopped_mid_results("deferred-tries", None).await;
    lab.set_stored_mode(JOB_OUTPUTS, NO_ACCESS);
    lab.set_stored_mode(EXECUTION_OUTPUTS, NO_ACCESS);

    for _ in 0..5 {
        lab = lab.reboot().await;
        assert_eq!(get_status(&lab.server, job), JobStatus::Completed);
        assert_eq!(lab.processing_tries(job), 0);
    }

    lab.set_stored_mode(JOB_OUTPUTS, WRITABLE);
    lab.set_stored_mode(EXECUTION_OUTPUTS, WRITABLE);
    let lab = lab.reboot().await;
    assert_eq!(get_status(&lab.server, job), JobStatus::Processed);
    assert_eq!(lab.results(job).values, vec![(0, 1.0), (1, 2.0), (2, 4.0)]);
}

/// A stop of the server while its recovery processes a job ends the recovery, with the job's tries
/// as they were and the next job not begun, and the next start processes both.
///
/// Kills: a stop counted as a try that never returned, so a few restarts in a row fail a job, and
/// a recovery that goes through every job before the server stops.
#[tokio::test]
async fn a_stop_during_recovery_uses_up_no_try() {
    let lab = Lab::new("stopped-recovery").await;
    let stopped = lab.completed_job(1.0).await;
    let next = lab.completed_job(2.0).await;
    lab.set_processing_tries(stopped, 1);
    lab.stop_during_try(stopped, 2);

    lab.restart().await;

    lab.assert_stopped();
    assert_eq!(get_status(&lab.server, stopped), JobStatus::Completed);
    assert_eq!(lab.processing_tries(stopped), 1);
    assert_eq!(get_status(&lab.server, next), JobStatus::Completed);
    lab.at_clock_reads(|| {});
    let lab = lab.reboot().await;
    assert_eq!(get_status(&lab.server, stopped), JobStatus::Processed);
    assert_eq!(get_status(&lab.server, next), JobStatus::Processed);
}

/// A stop of the server while its start settles a job in progress leaves the job's tries as the start
/// found them.
///
/// Kills: a stop that forgets the tries before the start, so a job that ended the processes before it
/// gets all its tries again.
#[tokio::test]
async fn a_stop_while_a_start_settles_a_job_keeps_the_tries_before_it() {
    let lab = Lab::new("stopped-settling").await;
    let (job, _) = lab.job_with_its_profile_left(1.0).await;
    lab.advance(profile::LONGEST_WAIT);
    lab.set_processing_tries(job, 1);
    lab.stop_during_try(job, 2);

    lab.restart().await;

    lab.assert_stopped();
    assert_eq!(lab.processing_tries(job), 1);
    lab.at_clock_reads(|| {});
    let lab = lab.reboot().await;
    assert_eq!(get_status(&lab.server, job), JobStatus::Processed);
}

/// A job whose tries are used up, and whose report cannot be cleared, stays `Completed`, and the next
/// start fails it with none of its results.
///
/// Kills: a job given up with the results that a try before it wrote.
#[tokio::test]
async fn a_given_up_job_whose_clear_keeps_failing_stays_completed() {
    let (lab, job) = Lab::stopped_mid_results("given-up-clear", None).await;
    insert_pending_callback(&lab.server, job);
    lab.set_processing_tries(job, 3);
    lab.fail_result_deletes(true);

    let lab = lab.reboot().await;

    assert_eq!(get_status(&lab.server, job), JobStatus::Completed);
    lab.fail_result_deletes(false);
    let lab = lab.reboot().await;
    lab.assert_failed_for(job, "None of 3 tries").await;
    assert_eq!(lab.results(job).values, Vec::new());
    assert_one_callback(&lab.server, job, "failed").await;
}

/// A job whose tries are used up, and whose whole report cannot be read, stays `Completed`, and the
/// next start processes it.
///
/// Kills: a job given up, with its whole report cleared, for a report that could not be read once.
#[tokio::test]
async fn a_whole_report_that_cannot_be_read_outlives_the_tries() {
    let lab = Lab::new("whole-unread").await;
    let job = lab.restart_job(None);
    let mut runner = lab.runner("Runner").await;
    lab.run_until_stopped(&mut runner, Stop::AfterProcessing)
        .await;
    let written = (lab.report_benchmarks(job), lab.results(job));
    lab.set_processing_tries(job, 3);
    lab.hide_job_durations(true);

    let lab = lab.reboot().await;

    assert_eq!(get_status(&lab.server, job), JobStatus::Completed);
    lab.hide_job_durations(false);
    let lab = lab.reboot().await;
    assert_eq!(get_status(&lab.server, job), JobStatus::Processed);
    assert_eq!((lab.report_benchmarks(job), lab.results(job)), written);
}

/// A job whose try cannot be counted is not tried, whether it is completed or in progress.
///
/// Kills: a try that no count shows, so a job that ends the process is taken up at every start.
#[tokio::test]
async fn a_job_whose_try_cannot_be_counted_is_not_tried() {
    let lab = Lab::new("uncounted").await;
    let completed = lab.completed_job(1.0).await;
    let (between, _) = lab.job_with_its_profile_left(2.0).await;
    lab.advance(profile::LONGEST_WAIT);
    lab.fail_counts_of_tries(true);

    lab.restart().await;
    lab.settle().await;

    assert_eq!(get_status(&lab.server, completed), JobStatus::Completed);
    assert_eq!(get_status(&lab.server, between), JobStatus::Running);
    lab.fail_counts_of_tries(false);
    lab.restart().await;
    for job in [completed, between] {
        assert_eq!(get_status(&lab.server, job), JobStatus::Processed);
    }
}

/// A Free job that a start leaves for a later one, because the store could not read its outputs,
/// holds no slot of its organization: the organization's next job is sent at once.
///
/// Kills: a deferred job left `Running`, which holds its organization until the next start.
#[tokio::test]
async fn a_deferred_free_job_holds_no_slot() {
    let lab = Lab::new("deferred-free").await;
    let job = lab.job(Job::free().iterations(3).file_paths(&RESTART_FILES));
    let mut runner = lab.runner("Runner").await;
    lab.run_until_stopped(&mut runner, Stop::BeforeCompleted)
        .await;
    lab.set_stored_mode(JOB_OUTPUTS, NO_ACCESS);
    lab.set_stored_mode(EXECUTION_OUTPUTS, NO_ACCESS);

    let lab = lab.reboot().await;

    lab.set_stored_mode(JOB_OUTPUTS, WRITABLE);
    lab.set_stored_mode(EXECUTION_OUTPUTS, WRITABLE);
    assert_eq!(get_status(&lab.server, job), JobStatus::Completed);
    let next = lab.job(Job::free());
    let mut runner = lab.runner("Runner 2").await;
    let claimed = runner.poll().await;
    assert!(claimed.is_some(), "the organization's next job is sent");
    assert_eq!(get_status(&lab.server, next), JobStatus::Claimed);
}

/// A start that finds a job past its last execution, whose executions' outputs the store cannot
/// read but whose own stored output it can, processes the job in that start.
///
/// Kills: a start that recovers `Completed` jobs before it settles the jobs past their last
/// execution, so a job completed for recovery waits for the next start.
#[tokio::test]
async fn a_start_processes_a_job_from_its_own_stored_output() {
    let lab = Lab::new("startup-stored").await;
    let job = lab.restart_job(None);
    let mut runner = lab.runner("Runner").await;
    lab.run_until_stopped(&mut runner, Stop::BeforeCompleted)
        .await;
    lab.set_stored_mode(EXECUTION_OUTPUTS, NO_ACCESS);

    let lab = lab.reboot().await;

    lab.set_stored_mode(EXECUTION_OUTPUTS, WRITABLE);
    assert_eq!(get_status(&lab.server, job), JobStatus::Processed);
    assert_eq!(lab.results(job).values, vec![(0, 1.0), (1, 2.0), (2, 4.0)]);
}

/// A start that finds a job past its last execution, backdated so late that its end is out of
/// range, processes the job.
///
/// Kills: an end that is not checked against the range of a time.
#[tokio::test]
async fn a_start_settles_a_job_backdated_to_the_last_second() {
    let lab = Lab::new("startup-backdate-settle").await;
    let job = lab.job(Job::plus().iterations(1));
    lab.backdate(job, LAST_SECOND);
    let mut runner = lab.runner("Runner").await;
    let execution = runner.claim().await;
    runner.running().await;
    lab.advance(60);
    lab.stop_at(Stop::BeforeCompleted, true);
    runner
        .send_only(RunnerMessage::Completed {
            job: execution.uuid,
            results: vec![bmf(1.0)],
        })
        .await;
    runner.closed().await;
    lab.stop_at(Stop::BeforeCompleted, false);
    assert_eq!(get_status(&lab.server, job), JobStatus::Running);

    let lab = lab.reboot().await;

    assert_eq!(get_status(&lab.server, job), JobStatus::Processed);
    assert_eq!(lab.report_times(job), (LAST_SECOND, LAST_SECOND));
}

/// A start that finds a `Completed` job, backdated so late that its end is out of range,
/// processes the job and the one after it.
///
/// Kills: an end that is not checked against the range of a time.
#[tokio::test]
async fn a_start_goes_on_past_a_completed_job_backdated_to_the_last_second() {
    let lab = Lab::new("startup-backdate").await;
    let job = lab.completed_job(1.0).await;
    lab.backdate(job, LAST_SECOND);
    lab.start_job(job);
    lab.advance(60);
    let next = lab.completed_job(2.0).await;

    let lab = lab.reboot().await;

    assert_eq!(get_status(&lab.server, job), JobStatus::Processed);
    assert_eq!(lab.report_times(job), (LAST_SECOND, LAST_SECOND));
    assert_eq!(get_status(&lab.server, next), JobStatus::Processed);
}

/// A start that finds an execution's output missing processes the job from its own stored output,
/// which holds every result.
///
/// Kills: a start that assembles from the executions while the job's stored output can be read.
#[tokio::test]
async fn a_stored_output_at_startup_outlives_a_missing_execution_output() {
    let lab = Lab::new("startup-missing").await;
    let job = lab.restart_job(None);
    let mut runner = lab.runner("Runner").await;
    lab.run_until_stopped(&mut runner, Stop::BeforeCompleted)
        .await;
    lab.remove_stored(EXECUTION_OUTPUTS);

    let lab = lab.reboot().await;

    assert_eq!(get_status(&lab.server, job), JobStatus::Processed);
    assert_eq!(lab.results(job).values, vec![(0, 1.0), (1, 2.0), (2, 4.0)]);
}

/// A start that finds an execution's output unparsable processes the job from its own stored
/// output.
///
/// Kills: a start that assembles from the executions while the job's stored output can be read.
#[tokio::test]
async fn a_stored_output_at_startup_outlives_an_unparsable_execution_output() {
    let lab = Lab::new("startup-unparsable").await;
    let job = lab.restart_job(None);
    let mut runner = lab.runner("Runner").await;
    lab.run_until_stopped(&mut runner, Stop::BeforeCompleted)
        .await;
    lab.corrupt_stored(EXECUTION_OUTPUTS);

    let lab = lab.reboot().await;

    assert_eq!(get_status(&lab.server, job), JobStatus::Processed);
    assert_eq!(lab.results(job).values, vec![(0, 1.0), (1, 2.0), (2, 4.0)]);
}

/// A start that finds an execution's output missing, with no stored output of the job's own, fails
/// the job, and its reader reads why.
///
/// Kills: a missing execution output counted as one a later start reads.
#[tokio::test]
async fn a_missing_execution_output_without_a_stored_output_fails_the_job() {
    let lab = Lab::new("startup-missing-bare").await;
    let job = lab.restart_job(None);
    let mut runner = lab.runner("Runner").await;
    lab.run_until_stopped(&mut runner, Stop::BeforeCompleted)
        .await;
    lab.remove_stored(JOB_OUTPUTS);
    lab.remove_stored(EXECUTION_OUTPUTS);

    let lab = lab.reboot().await;

    lab.assert_failed_for(job, "is missing").await;
}

/// A start that finds an execution's output unparsable, with no stored output of the job's own,
/// fails the job, and its reader reads why.
///
/// Kills: an unparsable execution output counted as one a later start reads.
#[tokio::test]
async fn an_unparsable_execution_output_without_a_stored_output_fails_the_job() {
    let lab = Lab::new("startup-unparsable-bare").await;
    let job = lab.restart_job(None);
    let mut runner = lab.runner("Runner").await;
    lab.run_until_stopped(&mut runner, Stop::BeforeCompleted)
        .await;
    lab.remove_stored(JOB_OUTPUTS);
    lab.corrupt_stored(EXECUTION_OUTPUTS);

    let lab = lab.reboot().await;

    lab.assert_failed_for(job, "Failed to read the output of iteration")
        .await;
}

/// A job a start leaves `Completed`, whose execution output a later start finds lost, fails with
/// none of its results, and its reader reads why.
///
/// Kills: a job failed for a lost output with no error.
#[tokio::test]
async fn a_deferred_job_whose_output_is_lost_fails_with_its_error() {
    let lab = Lab::new("deferred-lost").await;
    let job = lab.restart_job(None);
    let mut runner = lab.runner("Runner").await;
    lab.run_until_stopped(&mut runner, Stop::BeforeCompleted)
        .await;
    lab.remove_stored(JOB_OUTPUTS);
    lab.set_stored_mode(EXECUTION_OUTPUTS, NO_ACCESS);
    let lab = lab.reboot().await;
    lab.set_stored_mode(EXECUTION_OUTPUTS, WRITABLE);
    assert_eq!(get_status(&lab.server, job), JobStatus::Completed);
    lab.remove_stored(EXECUTION_OUTPUTS);

    let lab = lab.reboot().await;

    lab.assert_failed_for(job, "is missing").await;
    assert_eq!(lab.results(job).values, Vec::new());
}

/// A live completion whose earlier executions' outputs the store cannot read leaves the job in
/// progress, and the server's next look at it, with the store back, processes it.
///
/// Kills: an outage of the store that costs a job its results.
#[tokio::test]
async fn a_live_completion_with_an_unreadable_store_waits_for_it() {
    let lab = Lab::new("live-unreadable").await;
    let job = lab.restart_job(None);
    let mut runner = lab.runner("Runner").await;
    let (last, runs) = RESTART_VALUES
        .split_last()
        .expect("A restart test runs its job");
    for value in runs {
        run_restart(&mut runner, *value).await;
    }
    lab.set_stored_mode(EXECUTION_OUTPUTS, NO_ACCESS);

    run_restart(&mut runner, *last).await;
    lab.settle().await;
    assert_eq!(get_status(&lab.server, job), JobStatus::Running);

    lab.set_stored_mode(EXECUTION_OUTPUTS, WRITABLE);
    lab.settle().await;
    assert_eq!(get_status(&lab.server, job), JobStatus::Processed);
    assert!(!lab.stored(job).is_empty(), "its results are stored");
}

/// A live completion with an earlier execution's output gone fails the job.
///
/// Kills: a job that waits for good for an output no later read finds.
#[tokio::test]
async fn a_live_completion_with_a_lost_output_fails_the_job() {
    let lab = Lab::new("live-lost").await;
    let job = lab.job(Job::plus().iterations(2));
    let mut runner = lab.runner("Runner").await;
    let execution = runner.claim().await;
    runner.run(execution.uuid, 1.0).await;
    lab.remove_stored(EXECUTION_OUTPUTS);

    let execution = runner.claim().await;
    runner.run(execution.uuid, 2.0).await;

    lab.assert_failed_for(job, "The output of iteration 0 is missing")
        .await;
}

// =============================================================================
// Part-written results
// =============================================================================

/// A threshold check of a job's report, while another job on the same line is part written,
/// reads its history without the other job's points, so the other job's failure after it leaves
/// the check's boundaries as a first try writes them.
///
/// Kills: a history that reads a job's report before it is whole.
#[tokio::test]
async fn a_threshold_check_reads_no_part_written_job() {
    let first = Lab::first_try("history-first", Some(Model::PERCENTAGE)).await;
    let (lab, part_written) = Lab::stopped_mid_results("history", Some(Model::PERCENTAGE)).await;
    assert_ne!(lab.stored(part_written), Vec::new(), "a part-written job");
    let job = lab.restart_job(None);
    let mut runner = lab.runner("Second").await;

    for value in RESTART_VALUES {
        run_restart(&mut runner, value).await;
    }

    assert_eq!(get_status(&lab.server, job), JobStatus::Processed);
    assert_eq!(lab.results(job), first);

    lab.fail_inserts("job_duration_by_report", true);
    let lab = lab.reboot().await;
    assert_eq!(get_status(&lab.server, part_written), JobStatus::Failed);
    assert_eq!(lab.stored(part_written), Vec::new(), "the failure clears");
    assert_eq!(lab.results(job), first);
}

/// A job submitted inside its user's digest window whose results are processed after that window
/// closed has its alerts in the next digest, once.
///
/// Kills: a job's alerts dated at its submit, which falls in a window already sent.
#[tokio::test]
async fn a_job_processed_after_the_window_reaches_the_next_digest() {
    let lab = Lab::new("digest-late").await;
    let job = lab.restart_job(Some(Model::PERCENTAGE));
    lab.digest_daily();
    lab.submit_at(job, DIGEST_SUBMIT);
    let mut runner = lab.runner("Runner").await;

    // The send that closes the window the submit falls in, before the job runs.
    lab.digest(DIGEST_SENDS[0]);
    for value in RESTART_VALUES {
        run_restart(&mut runner, value).await;
    }

    assert_eq!(get_status(&lab.server, job), JobStatus::Processed);
    let alerts = lab.alerts(job);
    assert_ne!(alerts, Vec::new(), "the threshold alerts");
    assert_eq!(lab.digest(DIGEST_SENDS[1]), alerts);
    assert_eq!(lab.digest(DIGEST_SENDS[2]), Vec::new(), "once");
    let mut conn = lab.server.db_conn();
    for alert in alerts {
        let json = schema::alert::table
            .filter(schema::alert::uuid.eq(alert))
            .select(QueryAlert::as_select())
            .first::<QueryAlert>(&mut conn)
            .expect("Failed to get the alert")
            .into_json(&mut conn)
            .expect("Failed to get the alert's JSON");
        assert_eq!(json.created, DateTime::TEST, "raised when processed");
    }
}

/// The time a job's alerts take commits in the transaction that makes its report whole: when
/// the alerts cannot take it, the report is not whole.
///
/// Kills: the alerts dated in a transaction of their own after the report is whole, which a stop
/// between the two leaves dated at the submit, in a window already sent.
#[tokio::test]
async fn a_jobs_alerts_take_their_time_with_the_whole_marker() {
    let lab = Lab::new("digest-marker").await;
    let job = lab.restart_job(Some(Model::PERCENTAGE));
    let mut runner = lab.runner("Runner").await;

    lab.fail_alert_dates(true);
    for value in RESTART_VALUES {
        run_restart(&mut runner, value).await;
    }
    lab.fail_alert_dates(false);

    assert_eq!(get_status(&lab.server, job), JobStatus::Failed);
    assert_eq!(lab.job_duration(job), None);
}

/// A server that stops while a job's results are part written sends none of their alerts, and the
/// next start, which writes them again, sends each once. A server that stops once the report is
/// whole sends each once too, and its next start writes nothing again.
///
/// Kills: a digest that reads the alerts of a part-written report, and a reprocess whose alerts
/// a digest never sends.
#[tokio::test]
async fn a_restart_sends_each_alert_of_a_job_at_most_once() {
    for (label, mid_results) in [("digest-mid", true), ("digest-whole", false)] {
        let lab = Lab::new(label).await;
        let job = lab.restart_job(Some(Model::PERCENTAGE));
        lab.digest_daily();
        lab.submit_at(job, DIGEST_SUBMIT);
        if mid_results {
            lab.stop_mid_results(job).await;
        } else {
            let mut runner = lab.runner("Runner").await;
            lab.run_until_stopped(&mut runner, Stop::AfterProcessing)
                .await;
        }
        assert_ne!(
            lab.alerts(job),
            Vec::new(),
            "{label}: alerts before the stop"
        );

        let mut sent = lab.digest(DIGEST_SENDS[0]);
        let lab = lab.reboot().await;
        assert_eq!(get_status(&lab.server, job), JobStatus::Processed);
        for now in &DIGEST_SENDS[1..] {
            sent.extend(lab.digest(*now));
        }

        sent.sort();
        assert_eq!(sent, lab.alerts(job), "{label}: each alert once");
    }
}

/// A stored file's mode, and its directory's: the file cannot be read.
const NO_ACCESS: (u32, u32) = (0o000, 0o755);

/// A stored file's mode, and its directory's: read only.
const READ_ONLY: (u32, u32) = (0o444, 0o555);

/// A stored file's mode, and its directory's: as the store writes them.
const WRITABLE: (u32, u32) = (0o644, 0o755);

/// Where the lab stores each job's output.
const JOB_OUTPUTS: &str = "output/v0/jobs";

/// Where the lab stores each execution's output.
const EXECUTION_OUTPUTS: &str = "output/v0/executions";

/// The value of each of a restart test's 3 runs. The 3rd is far from the first 2, so a baseline
/// that counts a value twice moves its limit.
const RESTART_VALUES: [f64; 3] = [1.0, 2.0, 4.0];

/// The 2 files each run of a restart test writes. Both report `bench`, so the later file's value is
/// stored, and each run adds 1 replaced value to the warnings its processing writes.
const RESTART_FILES: [&str; 2] = ["/output/a.json", "/output/b.json"];

/// The value the earlier file of each run reports, which the later file replaces.
const RESTART_REPLACED: f64 = 100.0;

/// A run of a restart test that reports `value`.
fn restart_run(value: f64) -> JsonIterationOutput {
    files(&[
        ("/output/a.json", bmf_text(RESTART_REPLACED)),
        ("/output/b.json", bmf_text(value)),
    ])
}

/// Run the next execution of a restart test's job, which reports `value`.
async fn run_restart(runner: &mut FakeRunner, value: f64) {
    let execution = runner.claim().await;
    runner.running().await;
    let ack = runner
        .send(RunnerMessage::Completed {
            job: execution.uuid,
            results: vec![restart_run(value)],
        })
        .await;
    assert!(matches!(ack, ServerMessage::Ack { .. }), "{ack:?}");
}

/// The threshold model a restart test gives its job's branch.
#[derive(Clone, Copy)]
struct Model {
    test: ModelTest,
    min_sample_size: Option<i64>,
    upper_boundary: f64,
}

impl Model {
    /// A limit 10% above the mean of the history, so each run above its baseline alerts.
    const PERCENTAGE: Self = Self {
        test: ModelTest::Percentage,
        min_sample_size: None,
        upper_boundary: 0.1,
    };

    /// A z-score whose boundary is no percentile. Iteration 0 has no history, so it detects
    /// nothing, and iteration 1's detection refuses it.
    const REFUSES_ITERATION_1: Self = Self {
        test: ModelTest::ZScore,
        min_sample_size: Some(1),
        upper_boundary: 2.0,
    };
}

/// Where a restart test stops its server: the job's status change that fails, as a server that
/// stops there leaves the job.
#[derive(Clone, Copy)]
enum Stop {
    /// After the job's last execution, before the job is `Completed`.
    BeforeCompleted,
    /// After the job's results are processed, before the job is `Processed` or `Failed`.
    AfterProcessing,
}

/// A stored boundary, as its metric's iteration, its baseline, and its limits.
type StoredBoundary = (i32, Option<f64>, Option<f64>, Option<f64>);

/// What a job's report holds once its results are processed.
#[derive(Debug, PartialEq)]
struct StoredResults {
    /// Each stored value, as its iteration and value.
    values: Vec<(i32, f64)>,
    boundaries: Vec<StoredBoundary>,
    /// Each alert, as its metric's iteration, whether it is the upper limit, and its status.
    alerts: Vec<(i32, bool, i32)>,
    metric_count: Option<i32>,
    warnings: Vec<(ReportWarningResource, ReportWarningAction, i32)>,
    parse: (Option<Adapter>, Option<ParseOutcome>),
    job_duration: Option<i32>,
}

// =============================================================================
// Harness
// =============================================================================

/// The UTC hour of the lab admin's daily digest.
const DIGEST_HOUR: u8 = 6;

/// When a digest test submits its job, inside the window the first send covers. The lab's clock
/// reads 06:23 UTC, past that window's end, 05:00.
const DIGEST_SUBMIT: i64 = -3 * 3600;

/// When a digest test sends, as seconds from the lab's clock: that day's send at 06:00 UTC, and the
/// next 2 days'.
const DIGEST_SENDS: [i64; 3] = [0, 86_400, 2 * 86_400];

/// The most bytes that a job's executions store in total.
const MAX_JOB_OUTPUT_BYTES: i64 = 1 << 26;

/// How long a test gives what must not wait for a slow read.
const NO_SLOW_READ: std::time::Duration = std::time::Duration::from_secs(2);

/// What only a statement that changes a job's status holds.
const END_OF_JOB: &str = "UPDATE `job` SET `status` = ?";

/// What only the statement that ends a job's executions holds, which runs once the job has its
/// outcome.
pub(super) const END_OF_EXECUTIONS: &str = "`ended` = ? WHERE ((`job_execution`.`job_id`";

/// The server's heartbeat timeout, plus a margin.
const HEARTBEAT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(7);

/// The most bytes that a runner's message to a lab's server may have.
const MAX_MESSAGE_BYTES: usize = 1024 * 1024;

/// Why a run failed whose result had more than [`MAX_MESSAGE_BYTES`].
const TOO_LARGE: &str =
    "The result of the run is too large: the server takes at most 1048576 bytes in 1 message";

/// The stored execution statuses, as the integers the table holds.
struct ExecutionState;

impl ExecutionState {
    const RUNNING: i32 = 1;
    const COMPLETED: i32 = 2;
    const UNKNOWN: i32 = 5;
}

/// What a lab's clock runs at each read, on the task that reads it.
type AtClockReads = Arc<Mutex<Arc<dyn Fn() + Send + Sync>>>;

/// A server with a mock clock, an organization with one project, and one spec.
struct Lab {
    server: TestServer,
    time: Arc<AtomicI64>,
    at_clock_reads: AtClockReads,
    heartbeat_timeout: Option<std::time::Duration>,
    grace_period: Option<std::time::Duration>,
    poll_tick: Option<std::time::Duration>,
    /// Whether the server runs no changepoint task, so each report keeps its row in the queue.
    changepoints_held: bool,
    admin: TestUser,
    org: TestOrg,
    label: String,
    project_uuid: bencher_json::ProjectUuid,
    project_id: i32,
    spec_id: i32,
    /// The project's first report, whose head, version, and testbed every job's report shares.
    report_id: i32,
}

/// A job to insert.
#[derive(Clone, Copy)]
struct Job {
    priority: Priority,
    iter: u32,
    timeout: i32,
    allow_failure: bool,
    profile: Option<bool>,
    file_paths: &'static [&'static str],
    /// The job config's BMF version, if it declares one.
    bmf_version: Option<u8>,
    /// The report's adapter, if not the project's first report's.
    adapter: Option<Adapter>,
}

impl Job {
    fn plus() -> Self {
        Self {
            priority: Priority::Plus,
            iter: 1,
            timeout: 3600,
            allow_failure: false,
            profile: None,
            file_paths: &[],
            bmf_version: None,
            adapter: None,
        }
    }

    fn free() -> Self {
        Self {
            priority: Priority::Free,
            ..Self::plus()
        }
    }

    fn unclaimed() -> Self {
        Self {
            priority: Priority::Unclaimed,
            ..Self::plus()
        }
    }

    fn iterations(self, iter: u32) -> Self {
        Self { iter, ..self }
    }

    fn timeout(self, timeout: i32) -> Self {
        Self { timeout, ..self }
    }

    fn allow_failure(self) -> Self {
        Self {
            allow_failure: true,
            ..self
        }
    }

    fn profile(self, profile: bool) -> Self {
        Self {
            profile: Some(profile),
            ..self
        }
    }

    fn file_paths(self, file_paths: &'static [&'static str]) -> Self {
        Self { file_paths, ..self }
    }

    fn bmf_version(self, bmf_version: u8) -> Self {
        Self {
            bmf_version: Some(bmf_version),
            ..self
        }
    }

    fn adapter(self, adapter: Adapter) -> Self {
        Self {
            adapter: Some(adapter),
            ..self
        }
    }
}

/// The last second that a [`DateTime`] can hold.
const LAST_SECOND: i64 = 8_210_266_876_799;

#[expect(
    clippy::multiple_inherent_impl,
    reason = "the profile's tests add their own helpers"
)]
impl Lab {
    async fn new(label: &str) -> Self {
        Self::with_heartbeat_timeout(label, None).await
    }

    /// A lab whose server runs no changepoint task, so each report keeps its row in the queue.
    async fn changepoints_held(label: &str) -> Self {
        Self::with_options(label, None, None, true).await
    }

    /// A lab whose heartbeat timeout outlasts the test, for a test that leaves an execution in
    /// flight without heartbeats while another runner acts.
    async fn without_heartbeat_timeout(label: &str) -> Self {
        Self::with_heartbeat_timeout(label, Some(std::time::Duration::from_hours(1))).await
    }

    async fn with_heartbeat_timeout(
        label: &str,
        heartbeat_timeout: Option<std::time::Duration>,
    ) -> Self {
        Self::with_options(label, heartbeat_timeout, None, false).await
    }

    /// A lab whose server's polls try again to claim a job every `poll_tick`.
    async fn with_poll_tick(label: &str, poll_tick: std::time::Duration) -> Self {
        Self::with_options(label, None, Some(poll_tick), false).await
    }

    async fn with_options(
        label: &str,
        heartbeat_timeout: Option<std::time::Duration>,
        poll_tick: Option<std::time::Duration>,
        changepoints_held: bool,
    ) -> Self {
        let time = Arc::new(AtomicI64::new(DateTime::TEST.timestamp()));
        let at_clock_reads = nothing_at_clock_reads();
        let server = TestServer::new_with_options(server_options(
            &time,
            &at_clock_reads,
            heartbeat_timeout,
            None,
            poll_tick,
            changepoints_held,
        ))
        .await;
        Self {
            heartbeat_timeout,
            poll_tick,
            changepoints_held,
            ..Self::on(server, time, at_clock_reads, label).await
        }
    }

    /// A lab on this server, whose clock reads `time` and runs `at_clock_reads`.
    async fn on(
        server: TestServer,
        time: Arc<AtomicI64>,
        at_clock_reads: AtClockReads,
        label: &str,
    ) -> Self {
        let admin = server
            .signup("Admin", &format!("dispatch-{label}@example.com"))
            .await;
        let org = server
            .create_org(&admin, &format!("Dispatch {label}"))
            .await;
        let project = server
            .create_project(&admin, &org, &format!("Dispatch {label}"))
            .await;
        let project_id = get_project_id(&server, project.slug.as_ref());
        let (_, spec_id) = insert_test_spec(&server);
        let report_id = create_test_report(&server, project_id);
        Self {
            server,
            time,
            at_clock_reads,
            heartbeat_timeout: None,
            grace_period: None,
            poll_tick: None,
            changepoints_held: false,
            admin,
            org,
            label: label.to_owned(),
            project_uuid: project.uuid,
            project_id,
            spec_id,
            report_id,
        }
    }

    /// A lab with a job of 2 iterations and 100 seconds, whose runner runs its first execution.
    async fn running(label: &str) -> (Self, JobUuid, FakeRunner, JobUuid) {
        let lab = Self::new(label).await;
        let job = lab.job(Job::plus().iterations(2).timeout(100));
        let mut runner = lab.runner("Runner").await;
        let execution = runner.claim().await.uuid;
        runner.running().await;
        (lab, job, runner, execution)
    }

    /// Panic as the server's writer starts its next statement that holds `sql`.
    async fn panic_at_the_next(&self, sql: &'static str) {
        panic_at_the_next(
            &mut *self.server.context().database.connection.lock().await,
            sql,
        );
    }

    async fn assert_rolled_back(&self, job: JobUuid, status: JobStatus) {
        assert_no_open_transaction(&mut *self.server.context().database.connection.lock().await);
        assert_eq!(
            get_status(&self.server, job),
            status,
            "the write is rolled back"
        );
    }

    fn advance(&self, secs: i64) {
        self.time.fetch_add(secs, Ordering::Relaxed);
    }

    /// Run `f` at each read of the lab's clock from now on.
    fn at_clock_reads<F>(&self, f: F)
    where
        F: Fn() + Send + Sync + 'static,
    {
        *self
            .at_clock_reads
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Arc::new(f);
    }

    /// Insert a pending job with its own report, created at the lab's clock.
    #[expect(clippy::expect_used, reason = "test helper")]
    fn job(&self, job: Job) -> JobUuid {
        let Job {
            priority,
            iter,
            timeout,
            allow_failure,
            profile,
            file_paths,
            bmf_version,
            adapter,
        } = job;
        let report_id = create_sibling_report(&self.server, self.report_id);
        let mut conn = self.server.db_conn();
        let organization_id: i32 = schema::project::table
            .filter(schema::project::id.eq(self.project_id))
            .select(schema::project::organization_id)
            .first(&mut conn)
            .expect("Failed to get the organization");
        let created =
            DateTime::try_from(self.time.load(Ordering::Relaxed)).expect("Invalid timestamp");
        let uuid = JobUuid::new();
        let mut config = serde_json::json!({
            "registry": "https://registry.bencher.dev",
            "project": self.project_uuid,
            "digest": format!("sha256:{}", "0".repeat(64)),
            "image": "registry.bencher.dev/my-project/client:v1",
            "timeout": timeout,
            "iter": iter,
            "allow_failure": allow_failure,
            "profile": profile,
            "file_paths": (!file_paths.is_empty()).then_some(file_paths),
        });
        if let Some(bmf_version) = bmf_version
            && let Some(object) = config.as_object_mut()
        {
            object.insert("bmf_version".to_owned(), serde_json::json!(bmf_version));
        }
        diesel::insert_into(schema::job::table)
            .values((
                schema::job::uuid.eq(uuid),
                schema::job::report_id.eq(report_id),
                schema::job::project_id.eq(self.project_id),
                schema::job::organization_id.eq(organization_id),
                schema::job::source_ip.eq(TEST_SOURCE_IP),
                schema::job::status.eq(JobStatus::Pending),
                schema::job::spec_id.eq(self.spec_id),
                schema::job::config.eq(config.to_string()),
                schema::job::timeout.eq(timeout),
                schema::job::priority.eq(priority),
                schema::job::created.eq(created),
                schema::job::modified.eq(created),
            ))
            .execute(&mut conn)
            .expect("Failed to insert the job");
        diesel::update(schema::report::table.filter(schema::report::id.eq(report_id)))
            .set(schema::report::spec_id.eq(Some(self.spec_id)))
            .execute(&mut conn)
            .expect("Failed to set the report's spec");
        if let Some(adapter) = adapter {
            diesel::update(schema::report::table.filter(schema::report::id.eq(report_id)))
                .set(schema::report::adapter.eq(adapter))
                .execute(&mut conn)
                .expect("Failed to set the report's adapter");
        }
        uuid
    }

    /// Backdate the job to `backdate` seconds, as its submit stores it.
    #[expect(clippy::expect_used, reason = "test helper")]
    fn backdate(&self, job: JobUuid, backdate: i64) {
        let backdate = DateTime::try_from(backdate).expect("Invalid timestamp");
        let backdate = serde_json::to_string(&backdate).expect("Failed to serialize the backdate");
        diesel::sql_query(
            "UPDATE job SET config = json_set(config, '$.backdate', json(?)) WHERE uuid = ?",
        )
        .bind::<diesel::sql_types::Text, _>(backdate)
        .bind::<diesel::sql_types::Text, _>(job.to_string())
        .execute(&mut self.server.db_conn())
        .expect("Failed to backdate the job");
    }

    /// Start the job at the lab's clock with no execution, as an older server ran it whole.
    #[expect(clippy::expect_used, reason = "test helper")]
    fn start_job(&self, job: JobUuid) {
        let started =
            DateTime::try_from(self.time.load(Ordering::Relaxed)).expect("Invalid timestamp");
        diesel::update(schema::job::table.filter(schema::job::uuid.eq(job)))
            .set(schema::job::started.eq(Some(started)))
            .execute(&mut self.server.db_conn())
            .expect("Failed to start the job");
    }

    /// The start and end of the job's report, in seconds.
    #[expect(clippy::expect_used, reason = "test helper")]
    fn report_times(&self, job: JobUuid) -> (i64, i64) {
        let (start_time, end_time): (DateTime, DateTime) = schema::report::table
            .filter(schema::report::id.eq(self.job_report(job)))
            .select((schema::report::start_time, schema::report::end_time))
            .first(&mut self.server.db_conn())
            .expect("Failed to get the report's times");
        (start_time.timestamp(), end_time.timestamp())
    }

    /// Make the job older than every other, so it goes out first in its tier.
    #[expect(clippy::expect_used, reason = "test helper")]
    fn make_oldest(&self, job: JobUuid) {
        let created =
            DateTime::try_from(DateTime::TEST.timestamp() - 2000).expect("Invalid timestamp");
        diesel::update(schema::job::table.filter(schema::job::uuid.eq(job)))
            .set(schema::job::created.eq(created))
            .execute(&mut self.server.db_conn())
            .expect("Failed to make the job the oldest");
    }

    async fn runner(&self, name: &str) -> FakeRunner {
        let runner = create_runner(
            &self.server,
            &self.admin.token,
            &format!("{name} {}", self.label),
        )
        .await;
        let id = get_runner_id(&self.server, runner.uuid);
        associate_runner_spec(&self.server, id, self.spec_id);
        let key = runner.key.to_string();
        let ws = connect_channel_ws(&self.server, runner.uuid, &key).await;
        FakeRunner {
            ws,
            uuid: runner.uuid,
            key,
            id,
            metadata: Some(runner_metadata()),
        }
    }

    /// What a server restart runs, the job recovery at startup, in this same process, for a test
    /// that holds something of the process across it.
    #[expect(clippy::expect_used, reason = "test helper")]
    async fn restart(&self) {
        let log = slog::Logger::root(slog::Discard, slog::o!());
        spawn_job_recovery(&log, self.server.context())
            .await
            .expect("the recovery ends");
    }

    /// A job in progress with nothing in flight and no time left for its last iteration, which the
    /// server had no chance to fail.
    async fn out_of_time_job(&self) -> JobUuid {
        let job = self.job(Job::plus().iterations(2).timeout(100));
        let mut runner = self.runner("Runner").await;
        let execution = runner.claim().await.uuid;
        runner.running().await;
        self.advance(101);
        self.fail_job_status_changes(true);
        runner
            .send_only(RunnerMessage::Completed {
                job: execution,
                results: vec![bmf(1.0)],
            })
            .await;
        runner.closed().await;
        self.fail_job_status_changes(false);
        job
    }

    /// A job whose iteration reported `value` and which waits for a runner that takes its profile, with
    /// the iteration's execution.
    async fn job_with_its_profile_left(&self, value: f64) -> (JobUuid, JobUuid) {
        let job = self.job(Job::plus().profile(true));
        let mut runner = self.runner(&format!("No profile {value}")).await;
        runner.metadata = None;
        let execution = runner.claim().await.uuid;
        runner.run(execution, value).await;
        runner.disconnect().await;
        (job, execution)
    }

    /// How the job ended, and the code that tells every reader why.
    async fn ended(&self, job: JobUuid) -> (JobStatus, Option<JobErrorCode>) {
        let JsonJob {
            status, error_code, ..
        } = self.read_job(job).await;
        (status, error_code)
    }

    /// Record that the execution failed, and leave its job as it is.
    #[expect(clippy::expect_used, reason = "test helper")]
    fn fail_execution(&self, execution: JobUuid) {
        diesel::update(
            schema::job_execution::table.filter(schema::job_execution::uuid.eq(execution)),
        )
        .set((
            schema::job_execution::status.eq(ExecutionStatus::Failed),
            schema::job_execution::ended.eq(self.server.context().clock.now()),
        ))
        .execute(&mut self.server.db_conn())
        .expect("Failed to fail the execution");
    }

    /// Hold the job as another task of the server that works on it, until the claim drops.
    #[expect(clippy::expect_used, reason = "test helper")]
    fn hold(&self, job: JobUuid) -> ProcessingClaim {
        self.server
            .context()
            .processing_jobs
            .claim(self.job_id(job))
            .expect("no task holds the job")
    }

    /// A start ends with an error once the rollback of the first write that holds `sql` panics too.
    async fn assert_a_start_leaves_open(&self, sql: &'static str) {
        self.leave_open_the_nth(sql, 1).await;
        let ended = spawn_job_recovery(&discard(), self.server.context()).await;
        assert!(
            matches!(ended, Err(RecoveryError::OpenTransaction)),
            "{ended:?}"
        );
    }

    /// A look ends with an error once the rollback of the `nth` write that holds `sql` panics too.
    async fn assert_a_look_leaves_open(&self, sql: &'static str, nth: usize) {
        self.leave_open_the_nth(sql, nth).await;
        let ended = settle_between_executions(&discard(), self.server.context()).await;
        assert!(
            matches!(ended, Err(RecoveryError::OpenTransaction)),
            "{ended:?}"
        );
    }

    /// Panic at each write of the server's writer that holds `sql`, and at the rollback of the `nth`.
    async fn leave_open_the_nth(&self, sql: &'static str, nth: usize) {
        panic_and_leave_open_the_nth(
            &mut *self.server.context().database.connection.lock().await,
            sql,
            nth,
        );
    }

    /// Lock the server's writer once, during the try at the job that brings its count to `tries`, and
    /// give the lock to `locked`. The job's next write waits for it.
    fn lock_during_try<F>(&self, job: JobUuid, tries: i32, locked: F)
    where
        F: FnOnce(OwnedMutexGuard<DbConnection>) + Send + 'static,
    {
        let writer = Arc::clone(&self.server.context().database.connection);
        let counted = self.tries_reader(job);
        let locked = Mutex::new(Some(locked));
        self.at_clock_reads(move || {
            if counted() == tries
                && let Ok(lock) = Arc::clone(&writer).try_lock_owned()
                && let Some(locked) = locked.lock().unwrap_or_else(PoisonError::into_inner).take()
            {
                locked(lock);
            }
        });
    }

    /// Stop the server during the try at the job that brings its count to `tries`.
    fn stop_during_try(&self, job: JobUuid, tries: i32) {
        let shutdown = self.server.context().shutdown.clone();
        self.lock_during_try(job, tries, move |lock| {
            shutdown.cancel();
            // The job waits for the writer when the stop comes, and this task runs only then.
            tokio::spawn(async move { drop(lock) });
        });
    }

    /// The stop of [`stop_during_try`](Self::stop_during_try) came.
    fn assert_stopped(&self) {
        assert!(
            self.server.context().shutdown.is_cancelled(),
            "the try was not counted"
        );
    }

    /// Whether each of these runners, which come back once a try at the job is counted, leaves the job
    /// alone.
    async fn come_back_during_a_try(&self, job: JobUuid, runners: &mut [FakeRunner]) -> Vec<bool> {
        let counted = self.tries_reader(job);
        let mut waits = 0;
        while counted() == 0 {
            assert!(waits < 1000, "no try is counted");
            waits += 1;
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        let mut left = Vec::new();
        for runner in runners {
            let polled = tokio::time::timeout(NO_SLOW_READ, runner.poll()).await;
            left.push(matches!(polled, Ok(None)));
        }
        left
    }

    /// The server's own look at its jobs in progress.
    #[expect(clippy::expect_used, reason = "test helper")]
    async fn settle(&self) {
        settle_between_executions(&discard(), self.server.context())
            .await
            .expect("the server goes on");
    }

    /// [`stop_and_start`](Self::stop_and_start) the server, then run the job recovery its start
    /// runs.
    async fn reboot(self) -> Self {
        let lab = Box::pin(self.stop_and_start()).await;
        lab.restart().await;
        lab
    }

    /// Stop the server and start another on its database, as the API's own restart does, up to the
    /// job recovery its start runs. Nothing of the old process, its claims or its tasks, carries
    /// over.
    async fn stop_and_start(self) -> Self {
        let Self {
            server,
            time,
            at_clock_reads,
            heartbeat_timeout,
            grace_period,
            poll_tick,
            changepoints_held,
            admin,
            org,
            label,
            project_uuid,
            project_id,
            spec_id,
            report_id,
        } = self;
        let server = server
            .restart(server_options(
                &time,
                &at_clock_reads,
                heartbeat_timeout,
                grace_period,
                poll_tick,
                changepoints_held,
            ))
            .await;
        Self {
            server,
            time,
            at_clock_reads,
            heartbeat_timeout,
            grace_period,
            poll_tick,
            changepoints_held,
            admin,
            org,
            label,
            project_uuid,
            project_id,
            spec_id,
            report_id,
        }
    }

    /// Send the lab admin a daily digest at [`DIGEST_HOUR`] UTC, last sent through the window
    /// before the one that holds the lab's clock.
    #[expect(clippy::expect_used, reason = "test helper")]
    fn digest_daily(&self) {
        let through = DateTime::try_from(DateTime::TEST.timestamp() - 86_400 - 3600 - 23 * 60)
            .expect("Invalid timestamp");
        diesel::update(schema::user::table.filter(schema::user::uuid.eq(self.admin.uuid)))
            .set((
                schema::user::time_zone.eq("UTC".parse::<bencher_json::TimeZone>().expect("UTC")),
                schema::user::digest.eq(AlertDigest::Daily),
                schema::user::digest_hour
                    .eq(bencher_json::Hour::try_from(DIGEST_HOUR).expect("Invalid hour")),
                schema::user::digest_through.eq(through),
            ))
            .execute(&mut self.server.db_conn())
            .expect("Failed to set the admin's digest");
    }

    /// Date the job's report `offset` seconds from the lab's clock, as a submit then dates it.
    #[expect(clippy::expect_used, reason = "test helper")]
    fn submit_at(&self, job: JobUuid, offset: i64) {
        let created = DateTime::try_from(self.time.load(Ordering::Relaxed) + offset)
            .expect("Invalid timestamp");
        diesel::update(schema::report::table.filter(schema::report::id.eq(self.job_report(job))))
            .set(schema::report::created.eq(created))
            .execute(&mut self.server.db_conn())
            .expect("Failed to date the job's report");
    }

    /// Send the digests due `offset` seconds from the lab's clock, and return the alerts the
    /// admin's lists, in order.
    #[expect(clippy::expect_used, reason = "test helper")]
    fn digest(&self, offset: i64) -> Vec<AlertUuid> {
        let now = DateTime::try_from(self.time.load(Ordering::Relaxed) + offset)
            .expect("Invalid timestamp");
        let mut conn = self.server.db_conn();
        let mut sent = Vec::new();
        for due in DueDigest::all(&mut conn, now).expect("Failed to read the due digests") {
            let digest = due
                .and_then(|due| due.select(&mut conn))
                .expect("Failed to select a digest");
            if digest.user.uuid == self.admin.uuid {
                sent.extend(
                    digest
                        .projects
                        .iter()
                        .flat_map(|project| project.alerts.iter().map(|alert| alert.uuid)),
                );
            }
            digest.mark(&mut conn).expect("Failed to mark the digest");
        }
        sent.sort();
        sent
    }

    /// The job's report's alerts, in order.
    #[expect(clippy::expect_used, reason = "test helper")]
    fn alerts(&self, job: JobUuid) -> Vec<AlertUuid> {
        schema::alert::table
            .filter(schema::alert::report_id.eq(self.job_report(job)))
            .select(schema::alert::uuid)
            .order(schema::alert::uuid)
            .load(&mut self.server.db_conn())
            .expect("Failed to load the job's alerts")
    }

    /// Delete the job's report, and its job with it.
    #[expect(clippy::expect_used, reason = "test helper")]
    fn delete_report(&self, job: JobUuid) {
        diesel::delete(schema::report::table.filter(schema::report::id.eq(self.job_report(job))))
            .execute(&mut self.server.db_conn())
            .expect("Failed to delete the job's report");
    }

    #[expect(clippy::expect_used, reason = "test helper")]
    fn job_report(&self, job: JobUuid) -> i32 {
        schema::job::table
            .filter(schema::job::uuid.eq(job))
            .select(schema::job::report_id)
            .first(&mut self.server.db_conn())
            .expect("Failed to get the job's report")
    }

    /// Every value the job's report stored, as its iteration and value, in order.
    #[expect(clippy::expect_used, reason = "test helper")]
    fn stored(&self, job: JobUuid) -> Vec<(i32, f64)> {
        schema::metric::table
            .inner_join(schema::report_benchmark::table)
            .filter(schema::report_benchmark::report_id.eq(self.job_report(job)))
            .select((schema::report_benchmark::iteration, schema::metric::value))
            .order(schema::report_benchmark::iteration)
            .load(&mut self.server.db_conn())
            .expect("Failed to load the stored values")
    }

    /// Every metric the job's report stored, as its iteration, metric name, and value, in order.
    #[expect(clippy::expect_used, reason = "test helper")]
    fn stored_metrics(&self, job: JobUuid) -> Vec<(i32, String, f64)> {
        schema::metric::table
            .inner_join(schema::report_benchmark::table)
            .filter(schema::report_benchmark::report_id.eq(self.job_report(job)))
            .select((
                schema::report_benchmark::iteration,
                schema::metric::name,
                schema::metric::value,
            ))
            .order((schema::report_benchmark::iteration, schema::metric::name))
            .load(&mut self.server.db_conn())
            .expect("Failed to load the stored metrics")
    }

    #[expect(clippy::expect_used, reason = "test helper")]
    fn parse_outcome(&self, job: JobUuid) -> Option<ParseOutcome> {
        schema::report::table
            .filter(schema::report::id.eq(self.job_report(job)))
            .select(schema::report::parse_outcome)
            .first(&mut self.server.db_conn())
            .expect("Failed to get the report's parse")
    }

    #[expect(clippy::expect_used, reason = "test helper")]
    fn warnings(&self, job: JobUuid) -> i64 {
        schema::report_warning::table
            .filter(schema::report_warning::report_id.eq(self.job_report(job)))
            .count()
            .get_result(&mut self.server.db_conn())
            .expect("Failed to count the report's warnings")
    }

    async fn output(&self, job: JobUuid) -> Option<JsonJobOutput> {
        self.server
            .context()
            .oci_storage()
            .job_output()
            .get(self.project_uuid, job)
            .await
            .ok()
            .flatten()
    }

    /// Wait, up to 10 seconds, until the job's own output is stored.
    async fn wait_for_output(&self, job: JobUuid) {
        until_stored("job", async || self.output(job).await).await;
    }

    /// Wait, up to 10 seconds, until the execution's own output is stored.
    async fn wait_for_execution_output(&self, execution: JobUuid) {
        until_stored("execution", async || {
            self.server
                .context()
                .oci_storage()
                .job_output()
                .get_execution(self.project_uuid, execution, u64::MAX)
                .await
                .ok()
                .flatten()
        })
        .await;
    }

    #[expect(clippy::expect_used, reason = "test helper")]
    fn job_runner(&self, job: JobUuid) -> Option<i32> {
        schema::job::table
            .filter(schema::job::uuid.eq(job))
            .select(schema::job::runner_id)
            .first(&mut self.server.db_conn())
            .expect("Failed to get the job's runner")
    }

    #[expect(clippy::expect_used, reason = "test helper")]
    fn billed_minutes(&self, job: JobUuid) -> Option<i32> {
        schema::job::table
            .filter(schema::job::uuid.eq(job))
            .select(schema::job::last_billed_minute)
            .first(&mut self.server.db_conn())
            .expect("Failed to get the job's bill")
    }

    fn job_duration(&self, job: JobUuid) -> Option<i32> {
        schema::job_duration_by_report::table
            .filter(schema::job_duration_by_report::report_id.eq(self.job_report(job)))
            .select(schema::job_duration_by_report::job_duration)
            .first(&mut self.server.db_conn())
            .ok()
    }

    /// The job an execution belongs to.
    #[expect(clippy::expect_used, reason = "test helper")]
    fn execution_job(&self, execution: JobUuid) -> JobUuid {
        #[derive(diesel::QueryableByName)]
        struct Row {
            #[diesel(sql_type = diesel::sql_types::Text)]
            uuid: String,
        }
        let row = diesel::sql_query(
            "SELECT job.uuid FROM job_execution INNER JOIN job ON job.id = job_execution.job_id
                WHERE job_execution.uuid = ?",
        )
        .bind::<diesel::sql_types::Text, _>(execution.to_string())
        .get_result::<Row>(&mut self.server.db_conn())
        .expect("Failed to load the execution's job");
        row.uuid.parse().expect("Invalid job UUID")
    }

    /// The job's executions, as their iteration, runner, and status, in iteration order.
    #[expect(clippy::expect_used, reason = "test helper")]
    fn executions(&self, job: JobUuid) -> Vec<(i32, i32, i32)> {
        #[derive(diesel::QueryableByName)]
        struct Row {
            #[diesel(sql_type = diesel::sql_types::Integer)]
            iteration: i32,
            #[diesel(sql_type = diesel::sql_types::Integer)]
            runner_id: i32,
            #[diesel(sql_type = diesel::sql_types::Integer)]
            status: i32,
        }
        diesel::sql_query(
            "SELECT job_execution.iteration, job_execution.runner_id, job_execution.status
                FROM job_execution INNER JOIN job ON job.id = job_execution.job_id
                WHERE job.uuid = ? ORDER BY job_execution.iteration",
        )
        .bind::<diesel::sql_types::Text, _>(job.to_string())
        .load::<Row>(&mut self.server.db_conn())
        .expect("Failed to load the executions")
        .into_iter()
        .map(|row| (row.iteration, row.runner_id, row.status))
        .collect()
    }

    #[expect(clippy::expect_used, reason = "test helper")]
    fn execution_status(&self, execution: JobUuid) -> Option<i32> {
        #[derive(diesel::QueryableByName)]
        struct Row {
            #[diesel(sql_type = diesel::sql_types::Integer)]
            status: i32,
        }
        diesel::sql_query("SELECT status FROM job_execution WHERE uuid = ?")
            .bind::<diesel::sql_types::Text, _>(execution.to_string())
            .load::<Row>(&mut self.server.db_conn())
            .expect("Failed to load the execution")
            .first()
            .map(|row| row.status)
    }

    /// Make every change of a job's status fail, or stop that.
    #[expect(clippy::expect_used, reason = "test helper")]
    fn fail_job_status_changes(&self, fail: bool) {
        let sql = if fail {
            "CREATE TRIGGER fail_job_status BEFORE UPDATE OF status ON job
                WHEN NEW.status <> OLD.status
                BEGIN SELECT RAISE(ABORT, 'injected failure'); END"
        } else {
            "DROP TRIGGER fail_job_status"
        };
        diesel::sql_query(sql)
            .execute(&mut self.server.db_conn())
            .expect("Failed to toggle the trigger");
    }

    /// Make every cancel of an execution fail, or stop that.
    #[expect(clippy::expect_used, reason = "test helper")]
    fn fail_execution_cancels(&self, fail: bool) {
        let sql = if fail {
            "CREATE TRIGGER fail_execution_cancel BEFORE UPDATE OF status ON job_execution
                WHEN NEW.status = 4
                BEGIN SELECT RAISE(ABORT, 'injected failure'); END"
        } else {
            "DROP TRIGGER fail_execution_cancel"
        };
        diesel::sql_query(sql)
            .execute(&mut self.server.db_conn())
            .expect("Failed to toggle the trigger");
    }

    /// What a restart test's job writes on a first try, with no restart.
    async fn first_try(label: &str, model: Option<Model>) -> StoredResults {
        let lab = Self::new(label).await;
        let job = lab.restart_job(model);
        let mut runner = lab.runner("Runner").await;
        for value in RESTART_VALUES {
            run_restart(&mut runner, value).await;
        }
        assert_eq!(
            get_status(&lab.server, job),
            JobStatus::Processed,
            "a first try processes the job"
        );
        lab.results(job)
    }

    /// A restart test's job whose server stopped once its results' first 2 iterations were
    /// written: it is `Completed` with its output stored, and its report holds iterations 0 and
    /// 1 and nothing else of its results.
    async fn stopped_mid_results(label: &str, model: Option<Model>) -> (Self, JobUuid) {
        let lab = Self::new(label).await;
        let job = lab.restart_job(model);
        lab.stop_mid_results(job).await;
        (lab, job)
    }

    /// Run the job until its server stops once its results' first 2 iterations are written, as
    /// [`Self::stopped_mid_results`] leaves it.
    #[expect(clippy::expect_used, reason = "test helper")]
    async fn stop_mid_results(&self, job: JobUuid) {
        let mut runner = self.runner("Runner").await;
        self.run_until_stopped(&mut runner, Stop::BeforeCompleted)
            .await;
        set_job_status(&self.server, job, JobStatus::Completed);
        set_job_completed(&self.server, job, self.server.context().clock.now());
        let (_, written) = RESTART_VALUES
            .split_last()
            .expect("A restart test runs its job");
        self.write_iterations(job, written).await;
    }

    /// Give the lab's threshold a changepoint model, which watches the line of each job's report.
    #[expect(clippy::expect_used, reason = "test helper")]
    fn watch_changepoints(&self) {
        let mut conn = self.server.db_conn();
        let threshold_id: i32 = schema::threshold::table
            .filter(schema::threshold::project_id.eq(self.project_id))
            .select(schema::threshold::id)
            .first(&mut conn)
            .expect("Failed to get the threshold");
        let model_uuid = ModelUuid::new();
        diesel::insert_into(schema::model::table)
            .values((
                schema::model::uuid.eq(model_uuid),
                schema::model::threshold_id.eq(threshold_id),
                schema::model::test.eq(ModelTest::Changepoint),
                schema::model::max_sample_size.eq(Some(25)),
                schema::model::upper_boundary.eq(Some(0.05)),
                schema::model::significance.eq(Some(0.001)),
                schema::model::confirmations.eq(Some(5)),
                schema::model::created.eq(DateTime::TEST),
            ))
            .execute(&mut conn)
            .expect("Failed to insert the changepoint model");
        let model_id: i32 = schema::model::table
            .filter(schema::model::uuid.eq(model_uuid))
            .select(schema::model::id)
            .first(&mut conn)
            .expect("Failed to get the changepoint model");
        diesel::update(schema::threshold::table.filter(schema::threshold::id.eq(threshold_id)))
            .set(schema::threshold::changepoint_model_id.eq(model_id))
            .execute(&mut conn)
            .expect("Failed to set the threshold's changepoint model");
    }

    /// The stamp of each row the job's report holds in the changepoint queue: 0 for a row
    /// written once.
    #[expect(clippy::expect_used, reason = "test helper")]
    fn queued(&self, job: JobUuid) -> Vec<i64> {
        schema::changepoint_pending::table
            .filter(schema::changepoint_pending::report_id.eq(self.job_report(job)))
            .select(schema::changepoint_pending::stamp)
            .load(&mut self.server.db_conn())
            .expect("Failed to read the changepoint queue")
    }

    /// A job of 3 runs of [`RESTART_FILES`] whose report holds a warning from its submit, with
    /// `model` as its branch's threshold for `latency`, if any.
    #[expect(clippy::expect_used, reason = "test helper")]
    fn restart_job(&self, model: Option<Model>) -> JobUuid {
        let job = self.job(Job::plus().iterations(3).file_paths(&RESTART_FILES));
        let report_id = self.job_report(job);
        let mut conn = self.server.db_conn();
        diesel::insert_into(schema::report_warning::table)
            .values((
                schema::report_warning::report_id.eq(report_id),
                schema::report_warning::resource.eq(ReportWarningResource::Measure),
                schema::report_warning::action.eq(ReportWarningAction::Ignore),
                schema::report_warning::count.eq(1),
            ))
            .execute(&mut conn)
            .expect("Failed to insert the submit's warning");
        let Some(model) = model else {
            return job;
        };
        let (head_id, version_id, branch_id, testbed_id): (i32, i32, i32, i32) =
            schema::report::table
                .inner_join(schema::head::table)
                .filter(schema::report::id.eq(report_id))
                .select((
                    schema::report::head_id,
                    schema::report::version_id,
                    schema::head::branch_id,
                    schema::report::testbed_id,
                ))
                .first(&mut conn)
                .expect("Failed to get the report's branch");
        // The detector reads a branch's history through the versions of its head.
        diesel::insert_into(schema::head_version::table)
            .values((
                schema::head_version::head_id.eq(head_id),
                schema::head_version::version_id.eq(version_id),
            ))
            .execute(&mut conn)
            .expect("Failed to put the report's version on its head");
        let measure_uuid = MeasureUuid::new();
        diesel::insert_into(schema::measure::table)
            .values((
                schema::measure::uuid.eq(measure_uuid),
                schema::measure::project_id.eq(self.project_id),
                schema::measure::name.eq("latency"),
                schema::measure::slug.eq("latency"),
                schema::measure::units.eq("ns"),
                schema::measure::scale.eq("[]"),
                schema::measure::created.eq(DateTime::TEST),
                schema::measure::modified.eq(DateTime::TEST),
            ))
            .execute(&mut conn)
            .expect("Failed to insert the measure");
        let measure_id: i32 = schema::measure::table
            .filter(schema::measure::uuid.eq(measure_uuid))
            .select(schema::measure::id)
            .first(&mut conn)
            .expect("Failed to get the measure");
        let threshold_uuid = ThresholdUuid::new();
        diesel::insert_into(schema::threshold::table)
            .values((
                schema::threshold::uuid.eq(threshold_uuid),
                schema::threshold::project_id.eq(self.project_id),
                schema::threshold::branch_id.eq(branch_id),
                schema::threshold::testbed_id.eq(testbed_id),
                schema::threshold::measure_id.eq(measure_id),
                schema::threshold::created.eq(DateTime::TEST),
                schema::threshold::modified.eq(DateTime::TEST),
            ))
            .execute(&mut conn)
            .expect("Failed to insert the threshold");
        let threshold_id: i32 = schema::threshold::table
            .filter(schema::threshold::uuid.eq(threshold_uuid))
            .select(schema::threshold::id)
            .first(&mut conn)
            .expect("Failed to get the threshold");
        let model_uuid = ModelUuid::new();
        diesel::insert_into(schema::model::table)
            .values((
                schema::model::uuid.eq(model_uuid),
                schema::model::threshold_id.eq(threshold_id),
                schema::model::test.eq(model.test),
                schema::model::min_sample_size.eq(model.min_sample_size),
                schema::model::upper_boundary.eq(Some(model.upper_boundary)),
                schema::model::created.eq(DateTime::TEST),
            ))
            .execute(&mut conn)
            .expect("Failed to insert the model");
        let model_id: i32 = schema::model::table
            .filter(schema::model::uuid.eq(model_uuid))
            .select(schema::model::id)
            .first(&mut conn)
            .expect("Failed to get the model");
        diesel::update(schema::threshold::table.filter(schema::threshold::id.eq(threshold_id)))
            .set(schema::threshold::model_id.eq(model_id))
            .execute(&mut conn)
            .expect("Failed to set the threshold's model");
        job
    }

    /// Run each of the job's 3 executions while its status cannot change at `stop`, so the last
    /// result fails and the server closes the channel, as a stop there leaves the job.
    #[expect(clippy::expect_used, reason = "test helper")]
    async fn run_until_stopped(&self, runner: &mut FakeRunner, stop: Stop) {
        let (last, runs) = RESTART_VALUES
            .split_last()
            .expect("A restart test runs its job");
        for value in runs {
            run_restart(runner, *value).await;
        }
        let execution = runner.claim().await;
        runner.running().await;
        self.stop_at(stop, true);
        runner
            .send_only(RunnerMessage::Completed {
                job: execution.uuid,
                results: vec![restart_run(*last)],
            })
            .await;
        runner.closed().await;
        self.stop_at(stop, false);
    }

    /// Make every insert into `table` fail, or stop that.
    #[expect(clippy::expect_used, reason = "test helper")]
    fn fail_inserts(&self, table: &str, fail: bool) {
        let sql = if fail {
            format!(
                "CREATE TRIGGER fail_{table} BEFORE INSERT ON {table}
                    BEGIN SELECT RAISE(ABORT, 'injected failure'); END"
            )
        } else {
            format!("DROP TRIGGER fail_{table}")
        };
        diesel::sql_query(sql)
            .execute(&mut self.server.db_conn())
            .expect("Failed to toggle the trigger");
    }

    /// Make every change to an alert's time fail, or stop that.
    #[expect(clippy::expect_used, reason = "test helper")]
    fn fail_alert_dates(&self, fail: bool) {
        let sql = if fail {
            "CREATE TRIGGER fail_alert_dates BEFORE UPDATE OF created ON alert
                BEGIN SELECT RAISE(ABORT, 'injected failure'); END"
        } else {
            "DROP TRIGGER fail_alert_dates"
        };
        diesel::sql_query(sql)
            .execute(&mut self.server.db_conn())
            .expect("Failed to toggle the trigger");
    }

    /// Make the job status change at `stop` fail, or stop that.
    #[expect(clippy::expect_used, reason = "test helper")]
    fn stop_at(&self, stop: Stop, fail: bool) {
        let sql = match (stop, fail) {
            (Stop::BeforeCompleted, true) => {
                "CREATE TRIGGER stop_at BEFORE UPDATE OF status ON job
                    WHEN NEW.status = 3 AND OLD.status <> 3
                    BEGIN SELECT RAISE(ABORT, 'stopped before the job completed'); END"
            },
            (Stop::AfterProcessing, true) => {
                "CREATE TRIGGER stop_at BEFORE UPDATE OF status ON job
                    WHEN OLD.status = 3 AND NEW.status <> 3
                    BEGIN SELECT RAISE(ABORT, 'stopped after processing'); END"
            },
            (_, false) => "DROP TRIGGER stop_at",
        };
        diesel::sql_query(sql)
            .execute(&mut self.server.db_conn())
            .expect("Failed to toggle the trigger");
    }

    /// Write `values` as the first iterations of the job's results, each in its own transaction,
    /// as processing writes them before a stop.
    #[expect(clippy::expect_used, reason = "test helper")]
    async fn write_iterations(&self, job: JobUuid, values: &[f64]) {
        let report_id = self.job_report(job);
        let (report, branch_id, organization_id) = {
            let mut conn = self.server.db_conn();
            let report: QueryReport = schema::report::table
                .filter(schema::report::id.eq(report_id))
                .first(&mut conn)
                .expect("Failed to get the report");
            let branch_id: BranchId = schema::head::table
                .filter(schema::head::id.eq(report.head_id))
                .select(schema::head::branch_id)
                .first(&mut conn)
                .expect("Failed to get the report's branch");
            let organization_id: OrganizationId = schema::project::table
                .filter(schema::project::id.eq(self.project_id))
                .select(schema::project::organization_id)
                .first(&mut conn)
                .expect("Failed to get the organization");
            (report, branch_id, organization_id)
        };
        let earlier = bmf_text(RESTART_REPLACED);
        let payloads: Vec<String> = values.iter().copied().map(bmf_text).collect();
        let iterations: Vec<Vec<&str>> = payloads
            .iter()
            .map(|later| vec![earlier.as_str(), later.as_str()])
            .collect();
        let settings = JsonReportSettings {
            adapter: Some(report.adapter),
            ..JsonReportSettings::default()
        };
        let version = ReportBmfVersion::job(report.bmf_version, None);
        let log = slog::Logger::root(slog::Discard, slog::o!());
        let now = self.server.context().clock.now();
        let mut report_results = ReportResults::new(&report, now, branch_id, organization_id);
        // A job's report is queued for the changepoint task only once it is whole.
        report_results.queue_each_iteration = false;
        report_results
            .process(
                &log,
                self.server.context(),
                &iterations,
                report.adapter,
                settings,
                version,
                &mut ReportWarnings::default(),
                &mut 0,
            )
            .await
            .expect("Failed to write the iterations");
    }

    /// The job is `Failed` with its refusal recorded, and its report holds none of its results.
    #[expect(clippy::expect_used, reason = "test helper")]
    async fn assert_failed_without_results(&self, job: JobUuid) {
        assert_eq!(
            get_status(&self.server, job),
            JobStatus::Failed,
            "the job fails"
        );
        let error = self
            .output(job)
            .await
            .expect("the job's output is stored")
            .error
            .expect("the job's error");
        assert!(error.starts_with("Invalid Boundary"), "{error}");
        let report_id = self.job_report(job);
        let mut conn = self.server.db_conn();
        let mut count = |table: &str| -> i64 {
            #[derive(diesel::QueryableByName)]
            struct Row {
                #[diesel(sql_type = diesel::sql_types::BigInt)]
                count: i64,
            }
            diesel::sql_query(format!(
                "SELECT COUNT(*) AS count FROM {table} WHERE report_id = ?"
            ))
            .bind::<diesel::sql_types::Integer, _>(report_id)
            .get_result::<Row>(&mut conn)
            .expect("Failed to count the report's rows")
            .count
        };
        let rows = [
            "report_benchmark",
            "metric_count_by_report",
            "alert",
            "job_duration_by_report",
        ]
        .map(|table| (table, count(table)));
        assert_eq!(rows.map(|(_, count)| count), [0; 4], "{rows:?}");
        let metrics: i64 = schema::metric::table
            .count()
            .get_result(&mut conn)
            .expect("Failed to count the metrics");
        let boundaries: i64 = schema::boundary::table
            .count()
            .get_result(&mut conn)
            .expect("Failed to count the boundaries");
        assert_eq!(
            (metrics, boundaries),
            (0, 0),
            "the lab holds no other report"
        );
        drop(conn);
        assert_eq!(
            self.results(job).warnings,
            vec![(
                ReportWarningResource::Measure,
                ReportWarningAction::Ignore,
                1
            )],
            "only the submit's warning"
        );
    }

    #[expect(clippy::expect_used, reason = "test helper")]
    fn set_processing_tries(&self, job: JobUuid, tries: i32) {
        diesel::update(schema::job::table.filter(schema::job::uuid.eq(job)))
            .set(schema::job::processing_tries.eq(tries))
            .execute(&mut self.server.db_conn())
            .expect("Failed to set the job's tries");
    }

    fn processing_tries(&self, job: JobUuid) -> i32 {
        self.tries_reader(job)()
    }

    /// Reads the job's committed count of tries on a connection of its own.
    #[expect(clippy::expect_used, reason = "test helper")]
    fn tries_reader(&self, job: JobUuid) -> impl Fn() -> i32 + Send + Sync + 'static {
        let conn = Mutex::new(self.server.db_conn());
        move || {
            schema::job::table
                .filter(schema::job::uuid.eq(job))
                .select(schema::job::processing_tries)
                .first(&mut *conn.lock().unwrap_or_else(PoisonError::into_inner))
                .expect("Failed to read the job's tries")
        }
    }

    #[expect(clippy::expect_used, reason = "test helper")]
    fn job_id(&self, job: JobUuid) -> JobId {
        schema::job::table
            .filter(schema::job::uuid.eq(job))
            .select(schema::job::id)
            .first(&mut self.server.db_conn())
            .expect("Failed to get the job's ID")
    }

    /// The files the lab stores under `part` of its storage.
    #[expect(clippy::expect_used, reason = "test helper")]
    fn stored_files(&self, part: &str) -> Vec<Utf8PathBuf> {
        let root = Utf8Path::from_path(self.server.db_path())
            .and_then(Utf8Path::parent)
            .expect("The database has a UTF-8 directory")
            .to_owned();
        let mut files = Vec::new();
        let mut dirs = vec![root];
        while let Some(dir) = dirs.pop() {
            for entry in dir.read_dir_utf8().expect("Failed to read a directory") {
                let path = entry.expect("Failed to read an entry").into_path();
                if path.is_dir() {
                    dirs.push(path);
                } else if path.as_str().contains(part) {
                    files.push(path);
                }
            }
        }
        assert_ne!(files, Vec::<Utf8PathBuf>::new(), "the lab stores {part}");
        files
    }

    /// Replace the execution's stored output with a pipe that has no writer, so each read of it waits,
    /// as for a slow store, until the output drops.
    #[expect(clippy::expect_used, reason = "test helper")]
    fn slow_down_reads(&self, execution: JobUuid) -> SlowOutput {
        let [pipe] = self
            .stored_files(&execution.to_string())
            .try_into()
            .expect("1 file");
        std::fs::remove_file(&pipe).expect("Failed to remove the stored output");
        let made = std::process::Command::new("mkfifo")
            .arg(&pipe)
            .status()
            .expect("Failed to run mkfifo");
        assert!(made.success(), "{made}");
        SlowOutput(pipe)
    }

    /// Remove every file the lab stores under `part`, as a store that never happened leaves it.
    #[expect(clippy::expect_used, reason = "test helper")]
    fn remove_stored(&self, part: &str) {
        for file in self.stored_files(part) {
            std::fs::remove_file(file).expect("Failed to remove a stored file");
        }
    }

    /// Make every file the lab stores under `part` unreadable as output.
    #[expect(clippy::expect_used, reason = "test helper")]
    fn corrupt_stored(&self, part: &str) {
        for file in self.stored_files(part) {
            std::fs::write(file, b"not json").expect("Failed to corrupt a stored file");
        }
    }

    /// The job as its reader reads it.
    #[expect(clippy::expect_used, reason = "test helper")]
    async fn read_job(&self, job: JobUuid) -> JsonJob {
        let response = self
            .server
            .client
            .get(
                self.server
                    .api_url(&format!("/v0/projects/{}/jobs/{job}", self.project_uuid)),
            )
            .header(
                bencher_json::AUTHORIZATION,
                bencher_json::bearer_header(&self.admin.token),
            )
            .send()
            .await
            .expect("Request failed");
        assert!(response.status().is_success(), "{}", response.status());
        response.json().await.expect("Failed to parse the job")
    }

    /// Make every delete of a report's results fail, or stop that.
    #[expect(clippy::expect_used, reason = "test helper")]
    fn fail_result_deletes(&self, fail: bool) {
        let sql = if fail {
            "CREATE TRIGGER fail_result_delete BEFORE DELETE ON report_benchmark
                BEGIN SELECT RAISE(ABORT, 'injected failure'); END"
        } else {
            "DROP TRIGGER fail_result_delete"
        };
        diesel::sql_query(sql)
            .execute(&mut self.server.db_conn())
            .expect("Failed to toggle the trigger");
    }

    /// Hide the job durations, whose row shows that a report is whole, so every read of one fails, or
    /// show them again.
    #[expect(clippy::expect_used, reason = "test helper")]
    fn hide_job_durations(&self, hide: bool) {
        let sql = if hide {
            "ALTER TABLE job_duration_by_report RENAME TO job_duration_hidden"
        } else {
            "ALTER TABLE job_duration_hidden RENAME TO job_duration_by_report"
        };
        self.server
            .db_conn()
            .batch_execute(sql)
            .expect("Failed to rename the durations table");
    }

    /// Make every count of a job's tries fail, or stop that.
    #[expect(clippy::expect_used, reason = "test helper")]
    fn fail_counts_of_tries(&self, fail: bool) {
        let sql = if fail {
            "CREATE TRIGGER fail_count BEFORE UPDATE OF processing_tries ON job
                BEGIN SELECT RAISE(ABORT, 'injected failure'); END"
        } else {
            "DROP TRIGGER fail_count"
        };
        diesel::sql_query(sql)
            .execute(&mut self.server.db_conn())
            .expect("Failed to toggle the trigger");
    }

    /// Record a parse on the job's report, as an earlier try did.
    #[expect(clippy::expect_used, reason = "test helper")]
    fn set_parse(&self, job: JobUuid, parse: (Option<Adapter>, Option<ParseOutcome>)) {
        let (resolved_adapter, parse_outcome) = parse;
        diesel::update(schema::report::table.filter(schema::report::id.eq(self.job_report(job))))
            .set((
                schema::report::resolved_adapter.eq(resolved_adapter),
                schema::report::parse_outcome.eq(parse_outcome),
            ))
            .execute(&mut self.server.db_conn())
            .expect("Failed to record the parse");
    }

    /// Make the lab's project private, which its organization has no plan for.
    #[expect(clippy::expect_used, reason = "test helper")]
    fn make_private(&self) {
        diesel::update(schema::project::table.filter(schema::project::id.eq(self.project_id)))
            .set(schema::project::visibility.eq(Visibility::Private))
            .execute(&mut self.server.db_conn())
            .expect("Failed to make the project private");
    }

    /// A job of 1 run that reports `value`, `Completed` with its output stored, as a server that
    /// stops before it processes the job leaves it.
    #[expect(clippy::expect_used, reason = "test helper")]
    async fn completed_job(&self, value: f64) -> JobUuid {
        let job = self.job(Job::plus().iterations(1));
        set_job_status(&self.server, job, JobStatus::Completed);
        let output = JsonJobOutput {
            results: vec![bmf(value)],
            error: None,
            missing_profile: None,
            profile_exit_code: None,
        };
        self.server
            .context()
            .oci_storage()
            .job_output()
            .put(self.project_uuid, job, &output)
            .await
            .expect("Failed to store the job's output");
        job
    }

    /// Run the next job's first 2 iterations, each with the same output, as if the first had stored
    /// so many bytes that the 2 hold `total`.
    #[expect(clippy::expect_used, reason = "test helper")]
    async fn run_twice(&self, runner: &mut FakeRunner, total: i64) {
        let first = runner.claim().await.uuid;
        runner.run(first, 1.0).await;
        let size = self.output_size(first).expect("the output has a size");
        let [stored] = self
            .stored_files(&first.to_string())
            .try_into()
            .expect("1 file");
        let len = stored
            .metadata()
            .expect("Failed to read a file's size")
            .len();
        assert_eq!(
            u64::try_from(size),
            Ok(len),
            "the size of the stored output"
        );
        self.set_output_size(first, Some(total - size));

        let second = runner.claim().await.uuid;
        runner.run(second, 1.0).await;
        assert_eq!(
            self.output_size(second),
            Some(size),
            "the size of the same output"
        );
    }

    /// Replace the execution's stored output with one of just over a third of what a job may store.
    #[expect(clippy::expect_used, reason = "test helper")]
    async fn store_a_third_of_the_limit(&self, execution: JobUuid) {
        let len = usize::try_from(MAX_JOB_OUTPUT_BYTES)
            .expect("the limit fits")
            .div_ceil(3);
        let output = JsonJobOutput {
            results: vec![JsonIterationOutput {
                stdout: Some("a".repeat(len)),
                ..bmf(1.0)
            }],
            error: None,
            missing_profile: None,
            profile_exit_code: None,
        };
        self.server
            .context()
            .oci_storage()
            .job_output()
            .put_execution(self.project_uuid, execution, &output)
            .await
            .expect("Failed to store the execution's output");
    }

    #[expect(clippy::expect_used, reason = "test helper")]
    fn execution_uuids(&self, job: JobUuid) -> Vec<JobUuid> {
        schema::job_execution::table
            .filter(schema::job_execution::job_id.eq(self.job_id(job)))
            .order(schema::job_execution::iteration.asc())
            .select(schema::job_execution::uuid)
            .load(&mut self.server.db_conn())
            .expect("Failed to load the executions")
    }

    #[expect(clippy::expect_used, reason = "test helper")]
    fn output_size(&self, execution: JobUuid) -> Option<i64> {
        schema::job_execution::table
            .filter(schema::job_execution::uuid.eq(execution))
            .select(schema::job_execution::output_size)
            .first(&mut self.server.db_conn())
            .expect("Failed to read the execution's output size")
    }

    #[expect(clippy::expect_used, reason = "test helper")]
    fn set_output_size(&self, execution: JobUuid, size: Option<i64>) {
        diesel::update(
            schema::job_execution::table.filter(schema::job_execution::uuid.eq(execution)),
        )
        .set(schema::job_execution::output_size.eq(size))
        .execute(&mut self.server.db_conn())
        .expect("Failed to set the execution's output size");
    }

    /// Fail whichever of the 2 jobs is still `Completed` once the other is `Processed`.
    #[expect(clippy::expect_used, reason = "test helper")]
    fn fail_the_other_once_one_is_processed(&self, jobs: [JobId; 2]) {
        let [first, second] = jobs.map(i32::from);
        diesel::sql_query(format!(
            "CREATE TRIGGER fail_the_other AFTER UPDATE OF status ON job
                WHEN NEW.status = 4 AND NEW.id IN ({first}, {second})
                BEGIN UPDATE job SET status = 5
                    WHERE id IN ({first}, {second}) AND id != NEW.id AND status = 3; END"
        ))
        .execute(&mut self.server.db_conn())
        .expect("Failed to create the trigger");
    }

    /// Forget the tries of whichever of the 2 jobs is still `Completed` once the other is not, as the
    /// return of a try at it does.
    #[expect(clippy::expect_used, reason = "test helper")]
    fn forget_the_tries_of_the_other_once_one_has_its_outcome(&self, jobs: [JobId; 2]) {
        let [first, second] = jobs.map(i32::from);
        diesel::sql_query(format!(
            "CREATE TRIGGER forget_the_other AFTER UPDATE OF status ON job
                WHEN OLD.status = 3 AND NEW.id IN ({first}, {second})
                BEGIN UPDATE job SET processing_tries = 0
                    WHERE id IN ({first}, {second}) AND id != NEW.id AND status = 3; END"
        ))
        .execute(&mut self.server.db_conn())
        .expect("Failed to create the trigger");
    }

    /// Store the job's output again with an error an earlier try left on it.
    #[expect(clippy::expect_used, reason = "test helper")]
    async fn store_stale_error(&self, job: JobUuid) {
        let mut stale = self.output(job).await.expect("the job's output is stored");
        stale.error = Some("Unclaimed organization has exceeded the daily rate limit".to_owned());
        self.server
            .context()
            .oci_storage()
            .job_output()
            .put(self.project_uuid, job, &stale)
            .await
            .expect("Failed to store the stale error");
    }

    /// Set the mode of every file the lab stores under `part`, and of each one's directory.
    #[expect(clippy::expect_used, reason = "test helper")]
    fn set_stored_mode(&self, part: &str, (file, dir): (u32, u32)) {
        use std::os::unix::fs::PermissionsExt as _;

        let files = self.stored_files(part);
        let dirs: std::collections::BTreeSet<Utf8PathBuf> = files
            .iter()
            .filter_map(|path| path.parent().map(Utf8Path::to_owned))
            .collect();
        for path in files {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(file))
                .expect("Failed to set a file's mode");
        }
        for path in dirs {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(dir))
                .expect("Failed to set a directory's mode");
        }
    }

    /// Make the first delete of a report's results fail, and every later one succeed.
    #[expect(clippy::expect_used, reason = "test helper")]
    fn fail_the_first_result_delete(&self) {
        // A `FAIL` keeps the changes its statement made before it, so the count of tries stays.
        self.server
            .db_conn()
            .batch_execute(
                "CREATE TABLE result_delete_try (id INTEGER PRIMARY KEY);
                CREATE TRIGGER fail_the_first_result_delete BEFORE DELETE ON report_benchmark
                BEGIN
                    INSERT INTO result_delete_try (id) VALUES (NULL);
                    SELECT RAISE(FAIL, 'injected failure')
                        WHERE (SELECT COUNT(*) FROM result_delete_try) = 1;
                END;",
            )
            .expect("Failed to create the trigger");
    }

    /// Hide the executions table, so every read of a job's executions fails, or show it again.
    #[expect(clippy::expect_used, reason = "test helper")]
    fn hide_executions(&self, hide: bool) {
        let sql = if hide {
            "ALTER TABLE job_execution RENAME TO job_execution_hidden"
        } else {
            "ALTER TABLE job_execution_hidden RENAME TO job_execution"
        };
        self.server
            .db_conn()
            .batch_execute(sql)
            .expect("Failed to rename the executions table");
    }

    /// The job is `Failed`, and its reader reads an error that holds `why`. It has no code, which
    /// only a failure that the runner sent can have.
    async fn assert_failed_for(&self, job: JobUuid, why: &str) {
        let read = self.read_job(job).await;
        assert_eq!(read.status, JobStatus::Failed, "the job fails");
        assert_eq!(read.error_code, None, "nobody refused its image");
        let error = read.output.and_then(|output| output.error);
        assert!(
            error.as_deref().is_some_and(|error| error.contains(why)),
            "{error:?}"
        );
    }

    /// The IDs of the job's report's rows, in order.
    #[expect(clippy::expect_used, reason = "test helper")]
    fn report_benchmarks(&self, job: JobUuid) -> Vec<i32> {
        schema::report_benchmark::table
            .filter(schema::report_benchmark::report_id.eq(self.job_report(job)))
            .select(schema::report_benchmark::id)
            .order(schema::report_benchmark::id)
            .load(&mut self.server.db_conn())
            .expect("Failed to load the report's rows")
    }

    /// What the job's report holds.
    #[expect(clippy::expect_used, reason = "test helper")]
    fn results(&self, job: JobUuid) -> StoredResults {
        let report_id = self.job_report(job);
        let mut conn = self.server.db_conn();
        let values = self.stored(job);
        let boundaries = schema::boundary::table
            .inner_join(schema::metric::table.inner_join(schema::report_benchmark::table))
            .filter(schema::report_benchmark::report_id.eq(report_id))
            .select((
                schema::report_benchmark::iteration,
                schema::boundary::baseline,
                schema::boundary::lower_limit,
                schema::boundary::upper_limit,
            ))
            .order(schema::report_benchmark::iteration)
            .load(&mut conn)
            .expect("Failed to load the boundaries");
        let alerts = schema::alert::table
            .inner_join(
                schema::boundary::table
                    .inner_join(schema::metric::table.inner_join(schema::report_benchmark::table)),
            )
            .filter(schema::alert::report_id.eq(report_id))
            .select((
                schema::report_benchmark::iteration,
                schema::alert::boundary_limit,
                schema::alert::status,
            ))
            .order(schema::report_benchmark::iteration)
            .load(&mut conn)
            .expect("Failed to load the alerts");
        let metric_count = schema::metric_count_by_report::table
            .filter(schema::metric_count_by_report::report_id.eq(report_id))
            .select(schema::metric_count_by_report::metric_count)
            .first(&mut conn)
            .optional()
            .expect("Failed to load the metric count");
        let warnings = schema::report_warning::table
            .filter(schema::report_warning::report_id.eq(report_id))
            .select((
                schema::report_warning::resource,
                schema::report_warning::action,
                schema::report_warning::count,
            ))
            .order((
                schema::report_warning::resource,
                schema::report_warning::action,
            ))
            .load(&mut conn)
            .expect("Failed to load the warnings");
        let parse = schema::report::table
            .filter(schema::report::id.eq(report_id))
            .select((
                schema::report::resolved_adapter,
                schema::report::parse_outcome,
            ))
            .first(&mut conn)
            .expect("Failed to load the report's parse");
        drop(conn);
        StoredResults {
            values,
            boundaries,
            alerts,
            metric_count,
            warnings,
            parse,
            job_duration: self.job_duration(job),
        }
    }
}

/// Wait, up to 10 seconds, until `read` finds the output of the job or execution that `whose` names.
#[expect(clippy::panic, reason = "test helper")]
async fn until_stored<T>(whose: &str, read: impl AsyncFn() -> Option<T>) {
    for _ in 0..1000 {
        if read().await.is_some() {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!("The {whose}'s output was never stored");
}

fn nothing_at_clock_reads() -> AtClockReads {
    Arc::new(Mutex::new(Arc::new(|| {})))
}

/// A lab server's options: its clock reads `time` and runs `at_clock_reads`.
fn server_options(
    time: &Arc<AtomicI64>,
    at_clock_reads: &AtClockReads,
    heartbeat_timeout: Option<std::time::Duration>,
    grace_period: Option<std::time::Duration>,
    poll_tick: Option<std::time::Duration>,
    changepoints_held: bool,
) -> TestServerOptions {
    let time = Arc::clone(time);
    let at_clock_reads = Arc::clone(at_clock_reads);
    let clock = bencher_json::Clock::Custom(Arc::new(move || {
        let at_read = Arc::clone(
            &at_clock_reads
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
        );
        at_read();
        DateTime::try_from(time.load(Ordering::Relaxed)).unwrap_or(DateTime::TEST)
    }));
    TestServerOptions {
        upload_timeout: Some(3600),
        max_body_size: Some(MAX_MESSAGE_BYTES as u64),
        clock: Some(clock),
        heartbeat_timeout,
        grace_period,
        poll_tick,
        changepoints_held,
        ..TestServerOptions::default()
    }
}

/// A runner that speaks the channel protocol by hand.
struct FakeRunner {
    ws: WsStream,
    uuid: RunnerUuid,
    key: String,
    id: i32,
    /// What its `Ready` says it is.
    metadata: Option<JsonRunnerMetadata>,
}

#[expect(
    clippy::multiple_inherent_impl,
    reason = "the profile's tests add their own helpers"
)]
impl FakeRunner {
    /// Send `Ready` and return the job the server sends, if any, within 1 tick.
    #[expect(clippy::panic, reason = "test helper")]
    async fn poll(&mut self) -> Option<JsonClaimedJob> {
        self.ready(1).await;
        match self.recv().await {
            ServerMessage::Job(job) => Some(*job),
            ServerMessage::NoJob => None,
            other @ (ServerMessage::Ack { .. }
            | ServerMessage::Cancel
            | ServerMessage::Update { .. }) => panic!("Expected Job or NoJob, got: {other:?}"),
        }
    }

    #[expect(clippy::expect_used, reason = "test helper")]
    async fn claim(&mut self) -> JsonClaimedJob {
        self.poll().await.expect("Expected a job")
    }

    /// Send `Ready` with a poll of `ticks` ticks, and do not wait for the reply.
    #[expect(clippy::expect_used, reason = "test helper")]
    async fn ready(&mut self, ticks: u32) {
        let ready = RunnerMessage::Ready(JsonReady::new(
            Some(PollTimeout::try_from(ticks).expect("Invalid poll timeout")),
            self.metadata.clone(),
        ));
        self.send_only(ready).await;
    }

    async fn send(&mut self, msg: RunnerMessage) -> ServerMessage {
        self.send_only(msg).await;
        self.recv().await
    }

    async fn send_only(&mut self, msg: RunnerMessage) {
        send_runner_msg(&mut self.ws, &msg).await;
    }

    async fn recv(&mut self) -> ServerMessage {
        recv_server_msg(&mut self.ws).await
    }

    async fn running(&mut self) {
        let ack = self.send(RunnerMessage::Running).await;
        assert!(matches!(ack, ServerMessage::Ack { .. }), "{ack:?}");
    }

    async fn complete(&mut self, execution: JobUuid, value: f64) {
        let ack = self
            .send(RunnerMessage::Completed {
                job: execution,
                results: vec![bmf(value)],
            })
            .await;
        assert!(matches!(ack, ServerMessage::Ack { .. }), "{ack:?}");
    }

    async fn run(&mut self, execution: JobUuid, value: f64) {
        self.running().await;
        self.complete(execution, value).await;
    }

    /// Send a result outside of an execution, as a runner does after it reconnects.
    async fn resend(&mut self, msg: RunnerMessage) {
        let ack = self.send(msg).await;
        assert!(matches!(ack, ServerMessage::Ack { .. }), "{ack:?}");
    }

    /// Send a result with the value 1 as a message of exactly `bytes` bytes.
    #[expect(clippy::expect_used, reason = "test helper")]
    async fn send_result_of(&mut self, bytes: usize, execution: JobUuid) {
        let message = |padding: usize| {
            let mut run = bmf(1.0);
            run.stderr = Some(" ".repeat(padding));
            serde_json::to_string(&RunnerMessage::Completed {
                job: execution,
                results: vec![run],
            })
            .expect("Failed to serialize")
        };
        let message = message(bytes - message(0).len());
        assert_eq!(message.len(), bytes, "the message has another size");
        // The server can close the channel before it has read the whole message.
        drop(self.ws.send(Message::Text(message.into())).await);
    }

    /// Send a result with 1 byte more than the server takes, which ends the channel with no answer.
    async fn send_too_large(&mut self, execution: JobUuid) {
        self.send_result_of(MAX_MESSAGE_BYTES + 1, execution).await;
        self.closed().await;
    }

    /// Claim and run every job there is, and return the job of each execution in turn.
    async fn run_all(&mut self, lab: &Lab) -> Vec<JobUuid> {
        let mut jobs = Vec::new();
        while let Some(execution) = self.poll().await {
            jobs.push(lab.execution_job(execution.uuid));
            self.run(execution.uuid, 1.0).await;
        }
        jobs
    }

    /// Send nothing, until the server's heartbeat timeout closes the channel.
    async fn go_silent(&mut self) {
        tokio::time::pause();
        tokio::time::advance(HEARTBEAT_TIMEOUT).await;
        tokio::time::resume();
        self.closed().await;
    }

    /// Prove the server read every message so far and sent no other reply: the next frame is the
    /// answer to a `Ping` sent now.
    #[expect(clippy::expect_used, reason = "test helper")]
    async fn ping(&mut self) {
        self.ws
            .send(Message::Ping(Vec::new().into()))
            .await
            .expect("Failed to send a ping");
        let next = tokio::time::timeout(std::time::Duration::from_secs(10), self.ws.next()).await;
        assert!(
            matches!(next, Ok(Some(Ok(Message::Pong(_))))),
            "Expected a Pong, got: {next:?}"
        );
    }

    /// Wait, up to 10 seconds, until the server closes the channel.
    async fn closed(&mut self) {
        let next = tokio::time::timeout(std::time::Duration::from_secs(10), self.ws.next()).await;
        assert!(
            matches!(next, Ok(None | Some(Ok(Message::Close(_)) | Err(_)))),
            "Expected the channel to close, got: {next:?}"
        );
    }

    #[expect(clippy::expect_used, reason = "test helper")]
    async fn disconnect(&mut self) {
        self.ws.close(None).await.expect("Failed to close");
    }

    /// Break the connection with no close, so the server's next send on it fails.
    #[expect(clippy::expect_used, clippy::panic, reason = "test helper")]
    fn reset(self) {
        let tokio_tungstenite::MaybeTlsStream::Plain(stream) = self.ws.get_ref() else {
            panic!("The channel has no TLS");
        };
        stream
            .set_zero_linger()
            .expect("Failed to set the linger time");
    }

    /// The same runner on a new channel, once the connection of this one broke.
    async fn back(self, lab: &Lab) -> Self {
        self.reconnect(lab).await
    }

    /// A new channel for the same runner.
    async fn reconnect(&self, lab: &Lab) -> Self {
        Self {
            ws: connect_channel_ws(&lab.server, self.uuid, &self.key).await,
            uuid: self.uuid,
            key: self.key.clone(),
            id: self.id,
            metadata: self.metadata.clone(),
        }
    }
}

/// A stored output that is a pipe with no writer. A test cannot end while a read of it waits, so its
/// drop ends those with nothing read, and leaves nothing for a later one to wait for.
struct SlowOutput(Utf8PathBuf);

impl Drop for SlowOutput {
    #[expect(clippy::expect_used, reason = "test helper")]
    fn drop(&mut self) {
        let Self(pipe) = self;
        // For reading too, since an open for writing alone waits for a reader.
        let writer = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&*pipe)
            .expect("Failed to open the pipe");
        std::fs::remove_file(pipe).expect("Failed to remove the pipe");
        drop(writer);
    }
}

fn discard() -> slog::Logger {
    slog::Logger::root(slog::Discard, slog::o!())
}

/// A log that panics at each record with this message, as the work of the task that logs it.
struct PanicAt(&'static str);

impl slog::Drain for PanicAt {
    type Ok = ();
    type Err = slog::Never;

    #[expect(
        clippy::panic_in_result_fn,
        reason = "test helper that injects a panic"
    )]
    fn log(
        &self,
        record: &slog::Record<'_>,
        _values: &slog::OwnedKVList,
    ) -> Result<Self::Ok, Self::Err> {
        assert!(record.msg().to_string() != self.0, "injected panic");
        Ok(())
    }
}

/// A run's BMF output on stdout: one benchmark with one value.
fn bmf(value: f64) -> JsonIterationOutput {
    JsonIterationOutput {
        exit_code: 0,
        stdout: Some(bmf_text(value)),
        stderr: None,
        output: None,
        failed_artifacts: None,
        counters: None,
    }
}

/// A count of a run's guest less an empty VM's.
fn counter(value: i64) -> JsonCounter {
    JsonCounter {
        event: CounterEvent::Instructions,
        ring: CounterRing::User,
        value: CounterValue(value),
        raw: BigInt(value.unsigned_abs() + 1),
        baseline: BigInt(1),
    }
}

fn bmf_text(value: f64) -> String {
    serde_json::json!({ "bench": { "latency": { "value": value } } }).to_string()
}

/// The deviation of every libtest bench event, which `rust_bench` stores as its range.
const LIBTEST_DEVIATION: f64 = 0.5;

/// A clean run whose stdout is 1 bench event of nightly libtest's `--format json`.
fn libtest_bench(median: f64) -> JsonIterationOutput {
    let event = serde_json::json!({
        "type": "bench",
        "name": "fib_10",
        "median": median,
        "deviation": LIBTEST_DEVIATION,
    });
    JsonIterationOutput {
        exit_code: 0,
        stdout: Some(event.to_string()),
        stderr: None,
        output: None,
        failed_artifacts: None,
        counters: None,
    }
}

/// Output that no adapter reads.
const UNREADABLE: &str = "this is not benchmark output";

/// A clean run whose stdout Bencher cannot read.
fn unreadable() -> JsonIterationOutput {
    JsonIterationOutput {
        exit_code: 0,
        stdout: Some(UNREADABLE.to_owned()),
        stderr: None,
        output: None,
        failed_artifacts: None,
        counters: None,
    }
}

/// A clean run that wrote these files.
fn files(files: &[(&str, String)]) -> JsonIterationOutput {
    JsonIterationOutput {
        exit_code: 0,
        stdout: None,
        stderr: None,
        output: Some(
            files
                .iter()
                .map(|(path, contents)| ((*path).into(), contents.clone()))
                .collect(),
        ),
        failed_artifacts: None,
        counters: None,
    }
}

fn exit(code: i32) -> JsonIterationOutput {
    JsonIterationOutput {
        exit_code: code,
        stdout: None,
        stderr: None,
        output: None,
        failed_artifacts: None,
        counters: None,
    }
}
