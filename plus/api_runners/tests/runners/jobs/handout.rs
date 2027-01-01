//! An execution that its runner never started goes back to the queue, and one that its runner may
//! have started never does.

use bencher_json::{ArtifactUuid, JsonArtifactUpload, ReportUuid};
use bencher_schema::model::runner::{end_job_canceled, return_execution};
use http::StatusCode;

use super::{
    super::common::insert_whole_job_execution,
    profile::{LONGEST_WAIT, declare_artifacts, parse, token_of},
    *,
};

/// What a job has left to run when it is handed to a runner that never starts it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Next {
    FirstIteration,
    SecondIteration,
    Profile,
}

/// What the server logs once it waits for the runner of a channel that ended.
const WAITS: &str = "spawning heartbeat timeout";

/// What the server logs once it no longer gives an execution back.
const LEAVES: &str = "Leaving an execution to its deadline";

/// A file that an execution uploads, and what it holds.
const FILE: &str = "a.txt";
const CONTENT: &[u8] = b"content";

const EACH_NEXT: [Next; 3] = [Next::FirstIteration, Next::SecondIteration, Next::Profile];

/// How a runner that was sent an execution leaves before it answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Leaves {
    /// It stops, and closes its channel.
    Closes,
    /// Its connection breaks as the server sends to it.
    Resets,
}

/// A runner that leaves before it answers leaves its execution to the next runner at once, whether
/// that is an iteration or a profile, and the job ends as if it had gone there first. The execution
/// that never started adds nothing to the bill.
///
/// Kills: a job that waits for its deadline and is then canceled, an iteration that is skipped, and
/// a bill for a runner that never ran.
#[tokio::test]
async fn an_execution_whose_runner_left_goes_to_the_next_at_once() {
    let lab = Lab::without_heartbeat_timeout("handout-left").await;
    for leaves in [Leaves::Closes, Leaves::Resets] {
        for next in EACH_NEXT {
            let case = format!("{leaves:?} {next:?}");
            let job = lab.handed_out(next).await;
            let left = || {
                (
                    lab.executions(job),
                    lab.billed_minutes(job),
                    lab.job_runner(job),
                )
            };
            let before = left();

            let mut leaving = profiler(&lab, &format!("Leaving {case}")).await;
            match leaves {
                Leaves::Closes => {
                    leaving.claim().await;
                    lab.advance(30);
                    leaving.disconnect().await;
                },
                Leaves::Resets => lab.reset_in_send(&leaving).await,
            }
            lab.until_back(job).await;
            assert_eq!(left(), before, "{case}: nothing is left of it");
            assert_eq!(
                get_status(&lab.server, job),
                if next == Next::FirstIteration {
                    JobStatus::Pending
                } else {
                    JobStatus::Running
                },
                "{case}"
            );

            let mut taking = profiler(&lab, &format!("Taking {case}")).await;
            lab.finish_with(&mut taking, job, next).await;
        }
    }
}

/// A runner that asks for a job while the server holds one for it has not answered that one.
///
/// Kills: a `Ready` that counts as word of a run, and keeps the job from the next runner.
#[tokio::test]
async fn a_ready_is_no_answer() {
    let lab = Lab::without_heartbeat_timeout("handout-ready").await;
    let job = lab.job(Job::plus());
    let mut runner = lab.runner("Runner").await;
    runner.claim().await;
    runner.ready(1).await;
    let answer = runner.recv().await;
    assert!(matches!(answer, ServerMessage::Ack { .. }), "{answer:?}");
    runner.disconnect().await;
    lab.until_back(job).await;
}

/// A job that went back before it ever ran is as it was before its claim.
///
/// Kills: a pending job that still names a runner, or the time of a claim.
#[tokio::test]
async fn a_job_back_in_the_queue_names_no_runner() {
    let lab = Lab::new("handout-fields").await;
    let job = lab.job(Job::plus());
    let before = lab.claim_fields(job);
    let mut runner = lab.runner("Runner").await;
    runner.claim().await;
    assert_ne!(lab.claim_fields(job), before);

    runner.disconnect().await;
    lab.until_back(job).await;
    assert_eq!(lab.claim_fields(job), before);
}

/// The runner leaves while the server still handles its `Ready`, and a job is there by the time the
/// server gets to it. However the runner left, the server sees it and claims nothing.
///
/// Kills: a claim for a channel whose end has already arrived, also behind another message.
#[tokio::test]
async fn a_runner_that_left_before_the_claim_is_sent_nothing() {
    let lab = Lab::without_heartbeat_timeout("handout-gone").await;
    for closes in [true, false] {
        let mut leaving = lab.runner(&format!("Leaving {closes}")).await;
        let lock = lab.server.context().database.connection.lock().await;
        leaving.ready(1).await;
        leaving.send_ping().await;
        let job = lab.job(Job::plus());
        if closes {
            leaving.disconnect().await;
        }
        drop(leaving);
        // The server reads `Ready`, and waits for the lock.
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        lab.log_claims();
        drop(lock);

        let mut taking = lab.runner(&format!("Taking {closes}")).await;
        let execution = taking.claim().await;
        taking.run(execution.uuid, 1.0).await;
        assert_eq!(get_status(&lab.server, job), JobStatus::Processed);
        assert_eq!(lab.claims_logged(), 1, "closes: {closes}");
    }
}

/// How a channel ends without a word from its runner, which may be running what it was sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Lost {
    /// The connection breaks with no close, as when the runner is killed or a proxy restarts.
    Breaks,
    /// Nothing more arrives, and the server gives up on the channel.
    Silent,
    /// The server restarts.
    Restart,
}

/// What the runner says once it is back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Back {
    Ready,
    Paused,
}

/// A channel that ends without a word leaves the execution with its runner, since the runner may
/// have started it. The same runner's next `Ready`, or `Paused`, says that it did not, and the
/// execution goes back at once.
///
/// Kills: a job sent to a second runner while the first may be running it, a `Ready` that leaves the
/// job to its deadline, and a paused runner that keeps its job.
#[tokio::test]
async fn a_lost_execution_goes_back_once_its_runner_is_ready() {
    let mut lab = Lab::new("handout-lost").await;
    for lost in [Lost::Breaks, Lost::Silent, Lost::Restart] {
        for back in [Back::Ready, Back::Paused] {
            for next in EACH_NEXT {
                let case = format!("{lost:?} {back:?} {next:?}");
                let job = lab.handed_out(next).await;
                let before = lab.executions(job);
                let mut runner = profiler(&lab, &format!("Runner {case}")).await;
                let sent = runner.claim().await;
                let mut runner = match lost {
                    Lost::Breaks => {
                        let gone = runner.drop_connection();
                        gone.reconnect(&lab).await
                    },
                    Lost::Silent => {
                        runner.go_silent().await;
                        assert_eq!(
                            lab.execution_status(sent.uuid),
                            Some(ExecutionState::UNKNOWN)
                        );
                        runner.reconnect(&lab).await
                    },
                    Lost::Restart => {
                        lab = Box::pin(lab.reboot()).await;
                        runner.reconnect(&lab).await
                    },
                };
                let mut other = profiler(&lab, &format!("Other {case}")).await;
                assert!(
                    other.poll().await.is_none(),
                    "{case}: its runner may run it"
                );
                assert!(lab.execution_status(sent.uuid).is_some(), "{case}");

                let mut taking = match back {
                    // Its own `Ready` gets it.
                    Back::Ready => runner,
                    Back::Paused => {
                        runner.pause().await;
                        assert_eq!(lab.executions(job), before, "{case}");
                        other
                    },
                };
                lab.finish_with(&mut taking, job, next).await;
                assert_eq!(lab.execution_status(sent.uuid), None, "{case}: it is gone");
            }
        }
    }
}

/// An execution that its runner reported running is never sent again, however its runner left and
/// whatever it says once it is back, and its result is still taken.
///
/// Kills: a job that runs twice.
#[tokio::test]
async fn a_started_execution_never_goes_back() {
    let mut lab = Lab::new("handout-started").await;
    for closes in [true, false] {
        for restart in [true, false] {
            let case = format!("closes {closes}, restart {restart}");
            let job = lab.job(Job::plus());
            let mut runner = lab.runner(&format!("Runner {case}")).await;
            let execution = runner.claim().await;
            runner.running().await;
            if closes {
                runner.disconnect().await;
            }
            let runner = runner.drop_connection();
            if restart {
                lab = Box::pin(lab.reboot()).await;
            }

            let mut again = runner.reconnect(&lab).await;
            assert!(again.poll().await.is_none(), "{case}: the same runner");
            let mut other = lab.runner(&format!("Other {case}")).await;
            assert!(other.poll().await.is_none(), "{case}: another runner");
            assert_eq!(lab.executions(job).len(), 1, "{case}");

            again
                .resend(RunnerMessage::Completed {
                    job: execution.uuid,
                    results: vec![bmf(1.0)],
                })
                .await;
            assert_eq!(get_status(&lab.server, job), JobStatus::Processed, "{case}");
            assert_eq!(lab.stored(job), vec![(0, 1.0)], "{case}");
        }
    }
}

/// A runner that started its execution closes its channel. The start is stored, so there is nothing
/// to warn of.
///
/// Kills: a warning that a stored start is not stored, for each runner that stops during a run.
#[tokio::test]
async fn a_stored_start_is_no_warning() {
    let (lab, capture) = Lab::captured("handout-stored").await;
    lab.job(Job::plus());
    let mut runner = lab.runner("Runner").await;
    runner.claim().await;
    runner.running().await;
    runner.disconnect().await;
    until_logged(&capture, WAITS).await;
    let mut lines = capture.lines();
    lines.retain(|line| line.contains(LEAVES));
    assert_eq!(lines, Vec::<String>::new());
}

/// A result that the server took and could not store shows that its execution ran, also one of a run
/// that failed. Once its runner has given up on sending it and is ready for more, the job does not run
/// again, though the server restarted in between, and the run is billed.
///
/// Kills: a start that is recorded only with the result, only in memory, or only for a run that
/// completed.
#[tokio::test]
async fn a_result_that_could_not_be_stored_runs_no_second_time() {
    let mut lab = Lab::without_heartbeat_timeout("handout-unstored").await;
    let mut runner = lab.runner("Runner").await;
    // The store makes its directory for the first output.
    lab.job(Job::plus());
    runner.run_all(&lab).await;

    for completes in [true, false] {
        let job = lab.job(Job::plus());
        let execution = runner.claim().await;
        let results = vec![bmf(1.0)];
        let (result, ends) = if completes {
            let completed = RunnerMessage::Completed {
                job: execution.uuid,
                results,
            };
            (completed, JobStatus::Processed)
        } else {
            let failed = RunnerMessage::Failed {
                job: execution.uuid,
                results,
                error: "the runner stopped".to_owned(),
                error_code: None,
            };
            (failed, JobStatus::Failed)
        };
        lab.advance(90);
        lab.set_stored_mode(EXECUTION_OUTPUTS, READ_ONLY);
        runner = runner.drop_connection().reconnect(&lab).await;
        runner.send_only(result.clone()).await;
        runner.closed().await;
        lab.set_stored_mode(EXECUTION_OUTPUTS, WRITABLE);
        assert_eq!(
            lab.execution_status(execution.uuid),
            Some(ExecutionState::RUNNING),
            "completes: {completes}"
        );
        assert_eq!(get_status(&lab.server, job), JobStatus::Running);

        lab = Box::pin(lab.reboot()).await;
        runner = runner.reconnect(&lab).await;
        assert!(runner.poll().await.is_none(), "it ran already");
        runner.resend(result).await;
        assert_eq!(get_status(&lab.server, job), ends);
        assert_eq!(lab.billed_minutes(job), Some(2), "completes: {completes}");
    }
}

/// The server reads that a run goes on, and its database refuses to store it. The run goes on, and
/// whatever its runner does then, as when it is killed and comes back ready, no runner is sent the
/// job again, and the run's result is still taken.
///
/// Kills: a job that runs twice because of a fault of the database.
#[tokio::test]
async fn a_run_whose_start_could_not_be_stored_runs_no_second_time() {
    let lab = Lab::without_heartbeat_timeout("handout-start").await;
    for message in [RunnerMessage::Running, RunnerMessage::Heartbeat] {
        let case = format!("{message:?}");
        let job = lab.job(Job::plus());
        let mut runner = lab.runner(&format!("Runner {case}")).await;
        let execution = runner.claim().await;
        lab.fail_execution_changes(true);
        runner.send_only(message).await;
        runner.closed().await;
        lab.fail_execution_changes(false);
        assert_eq!(lab.execution_status(execution.uuid), Some(0), "{case}");

        let mut runner = runner.reconnect(&lab).await;
        assert!(runner.poll().await.is_none(), "{case}: the same runner");
        assert!(runner.poll().await.is_none(), "{case}: and once more");
        let mut other = lab.runner(&format!("Other {case}")).await;
        assert!(other.poll().await.is_none(), "{case}: another runner");

        runner
            .resend(RunnerMessage::Completed {
                job: execution.uuid,
                results: vec![bmf(1.0)],
            })
            .await;
        assert_eq!(get_status(&lab.server, job), JobStatus::Processed, "{case}");
        assert_eq!(lab.stored(job), vec![(0, 1.0)], "{case}");
    }
}

/// What the server cannot do with a result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Refuses {
    /// The database takes no change of the execution.
    Database,
    /// The store takes no output.
    Store,
}

/// The server never read a run's `Running`, and cannot store its result. Its runner gives up on
/// sending it, and says that it is ready. However the run ended, the job does not run again.
///
/// Kills: a job that runs twice after a result that nobody stored.
#[tokio::test]
async fn an_ended_run_that_was_never_stored_runs_no_second_time() {
    let lab = Lab::without_heartbeat_timeout("handout-ended").await;
    let mut runner = lab.runner("Runner").await;
    // The store makes its directory for the first output.
    lab.job(Job::plus());
    runner.run_all(&lab).await;

    let results = [
        (true, vec![bmf(1.0)]),
        (false, vec![bmf(1.0)]),
        (false, Vec::new()),
    ];
    for refuses in [Refuses::Database, Refuses::Store] {
        for (completes, results) in results.clone() {
            let case = format!(
                "{refuses:?}, completes {completes}, {} results",
                results.len()
            );
            let job = lab.job(Job::plus());
            let execution = runner.claim().await;
            let result = if completes {
                RunnerMessage::Completed {
                    job: execution.uuid,
                    results,
                }
            } else {
                RunnerMessage::Failed {
                    job: execution.uuid,
                    results,
                    error: "it ran out of time".to_owned(),
                    error_code: None,
                }
            };
            let refuse = |refuse: bool| match refuses {
                Refuses::Database => lab.fail_execution_changes(refuse),
                Refuses::Store => lab
                    .set_stored_mode(EXECUTION_OUTPUTS, if refuse { READ_ONLY } else { WRITABLE }),
            };

            refuse(true);
            runner = runner.drop_connection().reconnect(&lab).await;
            runner.send_only(result).await;
            runner.closed().await;
            refuse(false);

            runner = runner.reconnect(&lab).await;
            assert!(runner.poll().await.is_none(), "{case}");
            assert_eq!(lab.executions(job).len(), 1, "{case}");
            lab.cancel(job);
        }
    }
}

/// A channel that ends on a fault of the server leaves the execution with its runner, which may be
/// running it.
///
/// Kills: a job sent to a second runner because the server failed.
#[tokio::test]
async fn an_execution_whose_channel_failed_stays_with_its_runner() {
    let lab = Lab::new("handout-fault").await;
    let job = lab.job(Job::plus());
    let mut runner = lab.runner("Runner").await;
    let execution = runner.claim().await;
    // The server gives up on the silent channel, and cannot store that.
    lab.fail_execution_changes(true);
    runner.go_silent().await;
    lab.fail_execution_changes(false);

    let mut other = lab.runner("Other").await;
    assert!(other.poll().await.is_none(), "its runner may run it");
    runner
        .reconnect(&lab)
        .await
        .resend(RunnerMessage::Completed {
            job: execution.uuid,
            results: vec![bmf(1.0)],
        })
        .await;
    assert_eq!(get_status(&lab.server, job), JobStatus::Processed);
}

/// A job that an older server sent whole, and that its runner never started, goes back too, and then
/// goes out as this server sends it.
///
/// Kills: a job lost in the upgrade of the server.
#[tokio::test]
async fn a_job_sent_whole_goes_back() {
    let lab = Lab::new("handout-whole").await;
    let job = lab.job(Job::plus().iterations(2));
    let mut runner = lab.runner("Runner").await;
    lab.claim_whole(job, runner.id);

    for (iteration, value) in [(0, 1.0), (1, 2.0)] {
        let execution = runner.claim().await;
        assert_eq!(lab.executions(job).last(), Some(&(iteration, runner.id, 0)));
        assert_ne!(execution.uuid, job);
        runner.run(execution.uuid, value).await;
    }
    assert_eq!(get_status(&lab.server, job), JobStatus::Processed);
    assert_eq!(lab.stored(job), vec![(0, 1.0), (1, 2.0)]);
}

/// A stored artifact shows that its execution ran, though the server never read its `Running`, so the
/// execution does not go back.
///
/// Kills: a second run beside the artifacts of the first.
#[tokio::test]
async fn an_execution_that_stored_an_artifact_never_goes_back() {
    let lab = Lab::without_heartbeat_timeout("handout-artifact").await;
    let job = lab.job(Job::plus());
    let mut runner = lab.runner("Runner").await;
    let execution = runner.claim().await;
    lab.insert_artifact(job, execution.uuid, 0);

    let mut runner = runner.drop_connection().reconnect(&lab).await;
    assert!(runner.poll().await.is_none());
    assert_eq!(lab.execution_status(execution.uuid), Some(0));
}

/// A runner uploads only what a run left, so an upload that it began shows that the execution ran, though
/// the server never read its `Running`.
///
/// Kills: a second run of a job whose files were on their way.
#[tokio::test]
async fn an_execution_that_began_an_upload_never_goes_back() {
    let lab = Lab::without_heartbeat_timeout("handout-upload").await;
    let job = lab.job(Job::plus());
    declare_artifacts(&lab, job, &[FILE]);
    let mut runner = lab.runner("Runner").await;
    let execution = runner.claim().await;
    let (token, report) = token_of(&execution);
    lab.begin_upload(&token, report).await;

    let mut runner = runner.drop_connection().reconnect(&lab).await;
    assert!(runner.poll().await.is_none());
    assert_eq!(lab.execution_status(execution.uuid), Some(0));
}

/// A return to the queue that panics between its 2 writes is rolled back, so the execution stays with
/// its runner until the runner's next `Ready`.
///
/// Kills: a return that leaves its transaction open on the writer connection, which every later write
/// joins and none commits.
#[tokio::test]
async fn a_return_that_panics_is_rolled_back() {
    let lab = Lab::without_heartbeat_timeout("handout-panic").await;
    let job = lab.job(Job::plus());
    let mut runner = lab.runner("Runner").await;
    let execution = runner.claim().await.uuid;

    let mut runner = runner.drop_connection().reconnect(&lab).await;
    lab.panic_at_the_next("UPDATE `job` SET").await;
    runner.ready(1).await;
    runner.closed().await;
    lab.assert_rolled_back(job, JobStatus::Claimed).await;
    assert_eq!(lab.execution_status(execution), Some(0), "it did not go");

    let mut runner = runner.drop_connection().reconnect(&lab).await;
    let again = runner.claim().await.uuid;
    assert_eq!(lab.execution_job(again), job);
    assert_eq!(lab.execution_status(execution), None, "it went back");
}

/// An execution goes back while the server finishes an upload of it, and another job's execution goes
/// out, under an ID of its own. The file is refused, and the other job is as if it never was.
///
/// Kills: a file stored as another job's, whose execution then never goes back, and an upload that is kept
/// though it can never finish.
#[tokio::test]
async fn a_file_of_an_execution_that_went_back_is_not_stored() {
    let lab = Lab::without_heartbeat_timeout("handout-finish").await;
    let lost = lab.job(Job::plus());
    declare_artifacts(&lab, lost, &[FILE]);
    let mut runner = lab.runner("Runner").await;
    let execution = runner.claim().await;
    let (token, report) = token_of(&execution);
    let upload = lab.begin_upload(&token, report).await;
    let (status, body) = lab.patch(&token, report, upload, 0, CONTENT).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let id = lab.execution_id(execution.uuid);

    // The finish waits for this once it has read the execution.
    let holds = lab.server.context().oci_storage.lock_artifact_holds().await;
    let finish = lab.finish(&token, report, upload, CONTENT);
    let next = lab.job(Job::plus());
    let mut other = lab.runner("Other").await;
    let goes_back = async {
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        lab.give_back(execution.uuid);
        lab.make_oldest(next);
        let execution = other.claim().await;
        assert_eq!(lab.execution_job(execution.uuid), next);
        assert_ne!(lab.execution_id(execution.uuid), id, "no ID is given again");
        drop(holds);
    };
    let ((status, body), ()) = tokio::join!(finish, goes_back);
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{body}");
    assert_eq!(lab.artifacts(lost).await, Vec::new());
    let upload_url = format!("{}/{upload}", lab.uploads_url(report));
    let admin = lab.admin.token.as_ref();
    let (status, body) = lab.request(admin, lab.server.client.get(upload_url)).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "the upload is over: {body}");

    // Nothing holds the other job's execution to its runner.
    let mut other = other.drop_connection().reconnect(&lab).await;
    let execution = other.claim().await;
    assert_eq!(lab.execution_job(execution.uuid), next);
}

/// A job that an older server ran whole, and that lost its output, waits for its runner to send the
/// result again. Whether that server ever recorded the job's start, the job completed, so its
/// runner's `Ready` does not run it again.
///
/// Kills: a second run of a job that completed.
#[tokio::test]
async fn a_job_that_completed_never_goes_back() {
    let lab = Lab::without_heartbeat_timeout("handout-completed").await;
    let job = lab.job(Job::plus());
    let mut runner = lab.runner("Runner").await;
    lab.complete_unstarted(job, runner.id);
    lab.restart().await;
    assert_eq!(get_status(&lab.server, job), JobStatus::Unknown);

    assert!(runner.poll().await.is_none());
    assert_eq!(get_status(&lab.server, job), JobStatus::Unknown);
}

/// The server never read a runner's `Running`, and the run went on. Its result, which the runner
/// sends once it is back, is taken and billed as any other, before and after the server has given up
/// on hearing from the runner, and the job does not run again.
///
/// Kills: a finished run that is refused until its runner drops it, and a job that runs a second time
/// after its result.
#[tokio::test]
async fn a_result_whose_running_was_lost_is_taken() {
    let mut lab = Lab::new("handout-result").await;
    for silent in [false, true] {
        let job = lab.job(Job::plus());
        let mut runner = lab.runner(&format!("Runner {silent}")).await;
        let execution = runner.claim().await;
        if silent {
            runner.go_silent().await;
        }
        lab = Box::pin(lab.reboot()).await;
        lab.advance(90);
        let mut runner = runner.reconnect(&lab).await;
        runner
            .resend(RunnerMessage::Completed {
                job: execution.uuid,
                results: vec![bmf(1.0)],
            })
            .await;

        assert_eq!(get_status(&lab.server, job), JobStatus::Processed);
        assert_eq!(lab.stored(job), vec![(0, 1.0)]);
        assert_eq!(lab.billed_minutes(job), Some(2), "silent: {silent}");
        assert_eq!(lab.job_duration(job), Some(90), "silent: {silent}");
        assert!(runner.poll().await.is_none(), "it is not run again");
    }
}

/// The server was down until after a job's deadline, and never read that the job's run began. The run's
/// result comes too late to be taken, so it costs nothing.
///
/// Kills: a bill for all the time since the job was sent, for a result that is thrown away.
#[tokio::test]
async fn a_result_too_late_to_be_taken_costs_nothing() {
    let lab = Lab::new("handout-too-late").await;
    let job = lab.job(Job::plus().timeout(100));
    let mut runner = lab.runner("Runner").await;
    let execution = runner.claim().await;
    let lab = Box::pin(lab.stop_and_start()).await;
    lab.advance(36_000);
    lab.restart().await;

    runner
        .reconnect(&lab)
        .await
        .resend(RunnerMessage::Completed {
            job: execution.uuid,
            results: vec![bmf(1.0)],
        })
        .await;
    assert_eq!(get_status(&lab.server, job), JobStatus::Canceled);
    assert_eq!(lab.stored(job), Vec::new());
    assert_eq!(lab.job_started(job), None);
    assert_eq!(lab.billed_minutes(job), None);
}

/// A later iteration's `Running` was lost, and its result is taken. The job still counts as started
/// when its first iteration started.
///
/// Kills: a job that moves its start each time a `Running` is lost.
#[tokio::test]
async fn a_lost_running_keeps_the_start_of_its_job() {
    let lab = Lab::without_heartbeat_timeout("handout-first-start").await;
    let job = lab.job(Job::plus().iterations(2));
    let mut runner = lab.runner("Runner").await;
    lab.advance(10);
    let first = runner.claim().await;
    runner.run(first.uuid, 1.0).await;
    let started = lab.job_started(job);
    assert!(started.is_some());

    lab.advance(10);
    let second = runner.claim().await;
    let mut runner = runner.drop_connection().reconnect(&lab).await;
    runner
        .resend(RunnerMessage::Completed {
            job: second.uuid,
            results: vec![bmf(2.0)],
        })
        .await;
    assert_eq!(get_status(&lab.server, job), JobStatus::Processed);
    assert_eq!(lab.job_started(job), started);
}

/// A runner that was paused as the job reached it says that the job failed, or that it canceled it, and
/// never ran it.
///
/// Kills: a bill for a run that never was.
#[tokio::test]
async fn a_job_that_ended_unrun_costs_nothing() {
    let lab = Lab::without_heartbeat_timeout("handout-unrun").await;
    let mut runner = lab.runner("Runner").await;
    for ends in [JobStatus::Failed, JobStatus::Canceled] {
        let job = lab.job(Job::plus());
        let execution = runner.claim().await;
        lab.advance(90);
        let result = if ends == JobStatus::Failed {
            RunnerMessage::Failed {
                job: execution.uuid,
                results: Vec::new(),
                error: "The runner was paused, so it ran no Job".to_owned(),
                error_code: None,
            }
        } else {
            RunnerMessage::Canceled {
                job: execution.uuid,
            }
        };
        runner.send(result).await;
        assert_eq!(get_status(&lab.server, job), ends);
        assert_eq!(lab.job_started(job), None, "{ends}");
        assert_eq!(lab.billed_minutes(job), None, "{ends}");
    }
}

/// A runner's `Ready` says nothing about what another runner was sent.
///
/// Kills: a `Ready` that takes back every execution without an answer.
#[tokio::test]
async fn another_runners_ready_takes_nothing_back() {
    let lab = Lab::new("handout-other").await;
    let job = lab.job(Job::plus());
    let mut first = lab.runner("First").await;
    let execution = first.claim().await;

    let mut second = lab.runner("Second").await;
    assert!(second.poll().await.is_none());

    first.run(execution.uuid, 1.0).await;
    assert_eq!(get_status(&lab.server, job), JobStatus::Processed);
}

/// A `Ready` that the server reads late, on a channel older than the one its runner was sent the
/// job on, does not take the job back.
///
/// Kills: a `Ready` read out of order that sends a job out twice.
#[tokio::test]
async fn a_ready_on_an_older_channel_takes_nothing_back() {
    let lab = Lab::new("handout-order").await;
    let mut old = lab.runner("Runner").await;
    let mut new = old.reconnect(&lab).await;
    let job = lab.job(Job::plus());
    let execution = new.claim().await;

    assert!(
        old.poll().await.is_none(),
        "the job is with the new channel"
    );
    new.run(execution.uuid, 1.0).await;
    assert_eq!(get_status(&lab.server, job), JobStatus::Processed);
}

/// A runner is back on a new channel while its old one still looks open and its poll there is still
/// held. A job that arrives goes to the new channel.
///
/// Kills: a claim for the channel that nobody reads.
#[tokio::test]
async fn a_job_goes_to_the_channel_its_runner_last_spoke_on() {
    // The old channel's poll outlasts the test.
    let lab = Lab::with_poll_tick("handout-newest", std::time::Duration::from_millis(20)).await;
    for case in 0..5 {
        let mut old = lab.runner(&format!("Runner {case}")).await;
        old.ready(900).await;
        old.ping().await;
        let mut new = old.reconnect(&lab).await;
        new.ready(900).await;
        new.ping().await;

        let job = lab.job(Job::plus());
        let ServerMessage::Job(execution) = new.recv().await else {
            panic!("Expected the job");
        };
        new.run(execution.uuid, 1.0).await;
        assert_eq!(get_status(&lab.server, job), JobStatus::Processed);
    }
}

/// A runner that was sent a job, went silent, and speaks again after the job went to another runner
/// is told to stop, and its result is dropped. The other runner's run is untouched, though SQLite
/// gives its execution the ID that the lost one had.
///
/// Kills: a late message that lands on the execution that took the lost one's place.
#[tokio::test]
async fn a_late_answer_touches_only_its_own_execution() {
    let lab = Lab::without_heartbeat_timeout("handout-late").await;
    let results = [
        RunnerMessage::Heartbeat,
        RunnerMessage::Running,
        RunnerMessage::Completed {
            job: JobUuid::new(),
            results: vec![bmf(9.0)],
        },
        RunnerMessage::Failed {
            job: JobUuid::new(),
            results: Vec::new(),
            error: "late".to_owned(),
            error_code: Some(JobErrorCode::ImagePullRefused),
        },
        RunnerMessage::Canceled {
            job: JobUuid::new(),
        },
    ];
    for (case, message) in results.into_iter().enumerate() {
        let job = lab.job(Job::plus());
        let mut frozen = lab.runner(&format!("Runner {case}")).await;
        let lost = frozen.claim().await;
        let mut back = frozen.reconnect(&lab).await;
        let execution = back.claim().await;
        assert_ne!(execution.uuid, lost.uuid);

        let stops = matches!(message, RunnerMessage::Heartbeat | RunnerMessage::Running);
        let answer = frozen.send(message.clone()).await;
        assert_eq!(
            matches!(answer, ServerMessage::Cancel),
            stops,
            "{message:?}: {answer:?}"
        );
        assert_eq!(lab.execution_status(execution.uuid), Some(0), "{message:?}");
        assert_eq!(get_status(&lab.server, job), JobStatus::Claimed);
        assert_eq!(lab.read_job(job).await.error_code, None, "{message:?}");

        back.run(execution.uuid, 1.0).await;
        assert_eq!(get_status(&lab.server, job), JobStatus::Processed);
        assert_eq!(lab.stored(job), vec![(0, 1.0)], "{message:?}");
    }
}

/// A job canceled between its claim and the loss of its runner stays canceled.
///
/// Kills: a job that comes back from its outcome.
#[tokio::test]
async fn a_job_canceled_in_between_stays_canceled() {
    let lab = Lab::new("handout-canceled").await;
    for closes in [true, false] {
        let job = lab.job(Job::plus());
        let mut runner = lab.runner(&format!("Runner {closes}")).await;
        let execution = runner.claim().await;
        lab.cancel(job);
        if closes {
            runner.disconnect().await;
        }
        let mut runner = runner.drop_connection().reconnect(&lab).await;
        assert!(runner.poll().await.is_none(), "closes: {closes}");
        assert_eq!(get_status(&lab.server, job), JobStatus::Canceled);
        assert_eq!(lab.execution_status(execution.uuid), Some(4));
    }
}

/// The execution leaves and its job returns to the queue in 1 commit. When the job's change fails,
/// the execution stays, and the deadline still ends it.
///
/// Kills: a job left claimed with nothing in flight, which no runner and no timeout moves.
#[tokio::test]
async fn an_execution_and_its_job_go_back_together() {
    let lab = Lab::new("handout-atomic").await;
    let job = lab.job(Job::plus());
    let mut runner = lab.runner("Runner").await;
    let execution = runner.claim().await;

    lab.fail_job_status_changes(true);
    let mut again = runner.reconnect(&lab).await;
    assert!(again.poll().await.is_none());
    lab.fail_job_status_changes(false);
    assert_eq!(lab.execution_status(execution.uuid), Some(0));
    assert_eq!(get_status(&lab.server, job), JobStatus::Claimed);

    let execution = again.claim().await;
    again.run(execution.uuid, 1.0).await;
    assert_eq!(get_status(&lab.server, job), JobStatus::Processed);
}

/// The runner leaves, and its execution cannot go back since the job's change fails. The server still
/// waits for the runner, and once the job's time is over it ends the job.
///
/// Kills: a job left claimed until the server restarts.
#[tokio::test]
async fn an_execution_that_could_not_go_back_ends_at_its_deadline() {
    let (lab, capture) = Lab::captured("handout-stays").await;
    let job = lab.job(Job::plus().timeout(100));
    let mut runner = lab.runner("Runner").await;
    let execution = runner.claim().await;
    lab.fail_job_status_changes(true);
    runner.disconnect().await;
    until_logged(&capture, WAITS).await;
    lab.fail_job_status_changes(false);
    assert_eq!(lab.execution_status(execution.uuid), Some(0));

    lab.advance(100_000);
    tokio::time::pause();
    tokio::time::advance(HEARTBEAT_TIMEOUT).await;
    tokio::time::resume();
    lab.until_nothing_is_in_flight(job).await;
    assert_eq!(get_status(&lab.server, job), JobStatus::Canceled);
}

/// A job that no runner ever answers, as one that breaks each runner that reads it, does not take
/// every runner's time: after 3 tries it stays with its last runner until its deadline, and the jobs
/// behind it go out. The server says so once, however often that runner asks for a job.
///
/// Kills: a job that is sent forever, ahead of every job that came after it, one that has fewer tries, and
/// a log line for each poll of a runner.
#[tokio::test]
async fn a_job_that_no_runner_answers_stops_going_back() {
    let (lab, capture) = Lab::captured("handout-loop").await;
    let breaks = lab.job(Job::plus());
    lab.advance(1);
    let waits = lab.job(Job::plus());
    let mut runner = lab.runner("Runner").await;

    let mut tries = 0;
    loop {
        let execution = runner.claim().await;
        if lab.execution_job(execution.uuid) == waits {
            runner.run(execution.uuid, 1.0).await;
            break;
        }
        tries += 1;
        assert!(tries < 20, "the job is sent forever");
        runner = runner.drop_connection().reconnect(&lab).await;
    }
    assert_eq!(get_status(&lab.server, waits), JobStatus::Processed);
    assert_eq!(tries, 3, "it went back twice");
    assert!(!lab.executions(breaks).is_empty(), "its deadline ends it");

    for _ in 0..3 {
        assert!(runner.poll().await.is_none());
    }
    let leaves = |line: &&String| line.contains(LEAVES);
    assert_eq!(capture.lines().iter().filter(leaves).count(), 1);
}

/// The server counts how often a job went back only until the job has its outcome.
///
/// Kills: a count of each job that ever went back, for as long as the server runs.
#[tokio::test]
async fn a_job_with_its_outcome_is_counted_no_longer() {
    let lab = Lab::new("handout-counted").await;
    let lost = async |job: Job| {
        let job = lab.job(job);
        let mut runner = lab.runner(&format!("Runner {job}")).await;
        let execution = runner.claim().await;
        assert_eq!(lab.execution_job(execution.uuid), job);
        runner.disconnect().await;
        lab.until_back(job).await;
        lab.job_id(job)
    };
    let counted = || {
        let mut jobs = lab.server.context().handouts.returned_jobs();
        jobs.sort_by_key(|job| i32::from(*job));
        jobs
    };
    let first = lost(Job::free()).await;
    // It goes out before the first.
    let second = lost(Job::plus()).await;
    assert_eq!(counted(), [first, second]);

    lab.runner("Taking").await.run_all(&lab).await;
    let third = lost(Job::plus()).await;
    assert_eq!(counted(), [third]);
}

/// The server stops waiting for a runner to answer an execution that went back.
///
/// Kills: a wait that outlives its execution, and then finds nothing, or another execution with its ID.
#[tokio::test]
async fn an_execution_that_went_back_is_no_longer_waited_for() {
    let (lab, capture) = Lab::captured("handout-wait").await;
    // Each wait holds the writer connection until it is over.
    let connection = &lab.server.context().database.connection;
    let holders = Arc::strong_count(connection);
    let job = lab.job(Job::plus());
    let mut runner = lab.runner("Runner").await;
    runner.claim().await;
    let runner = runner.drop_connection();
    until_logged(&capture, WAITS).await;
    assert_eq!(Arc::strong_count(connection), holders + 1, "it waits");

    runner.reconnect(&lab).await.pause().await;

    assert_eq!(lab.executions(job), Vec::new());
    // The runtime drops a task that was ended once it comes to it.
    tokio::task::yield_now().await;
    assert_eq!(Arc::strong_count(connection), holders, "the wait is over");
}

/// A long job keeps its tries: each answer starts the count over, also a result whose `Running` was
/// lost.
///
/// Kills: a job of many iterations that is given up on for runners it lost long ago.
#[tokio::test]
async fn an_answered_job_has_its_tries_back() {
    let lab = Lab::new("handout-tries").await;
    let mut runner = lab.runner("Runner").await;
    for says_running in [true, false] {
        let job = lab.job(Job::plus().iterations(3));
        for iteration in 0..3 {
            for _ in 0..2 {
                runner.claim().await;
                runner = runner.drop_connection().reconnect(&lab).await;
            }
            let Some(execution) = runner.poll().await else {
                panic!("says running {says_running}: iteration {iteration} was given up on");
            };
            if says_running {
                runner.running().await;
            }
            runner = runner.drop_connection().reconnect(&lab).await;
            runner
                .resend(RunnerMessage::Completed {
                    job: execution.uuid,
                    results: vec![bmf(1.0)],
                })
                .await;
        }
        assert_eq!(get_status(&lab.server, job), JobStatus::Processed);
    }
}

/// A job of the Free tier that went back no longer holds its organization.
///
/// Kills: a lost job that keeps the organization's next one waiting.
#[tokio::test]
async fn a_free_job_back_in_the_queue_holds_no_slot() {
    let lab = Lab::new("handout-free").await;
    let lost = lab.job(Job::free());
    lab.advance(1);
    let next = lab.job(Job::free());
    let mut runner = lab.runner("Runner").await;
    runner.claim().await;
    runner.disconnect().await;
    lab.until_back(lost).await;

    let mut runner = runner.reconnect(&lab).await;
    assert_eq!(runner.run_all(&lab).await, vec![lost, next]);
}

/// A profile that keeps coming back does not hold the job's results past the time they wait for it.
///
/// Kills: a wait that starts over each time the profile goes back.
#[tokio::test]
async fn a_profile_that_went_back_holds_no_results() {
    let lab = Lab::without_heartbeat_timeout("handout-profile").await;
    let job = lab.handed_out(Next::Profile).await;
    let mut runner = profiler(&lab, "Runner").await;
    runner.claim().await;
    lab.advance(LONGEST_WAIT);
    runner.disconnect().await;
    lab.until_back(job).await;

    lab.settle().await;
    assert_eq!(get_status(&lab.server, job), JobStatus::Processed);
    assert_eq!(lab.stored(job), vec![(0, 1.0)]);
}

/// Wait, up to 10 seconds, until the server has logged a line with `text`.
async fn until_logged(capture: &LogCapture, text: &str) {
    let logged = || capture.lines().iter().any(|line| line.contains(text));
    for _ in 0..500 {
        if logged() {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!(logged(), "never logged {text}: {:?}", capture.lines());
}

impl Lab {
    /// A lab with what its server logs.
    async fn captured(label: &str) -> (Self, LogCapture) {
        let capture = LogCapture::default();
        let time = Arc::new(AtomicI64::new(DateTime::TEST.timestamp()));
        let at_clock_reads = nothing_at_clock_reads();
        let server = TestServer::new_with_options(TestServerOptions {
            log: Some(capture.logger()),
            ..server_options(&time, &at_clock_reads, None, None, None, false)
        })
        .await;
        (Self::on(server, time, at_clock_reads, label).await, capture)
    }

    /// Make every change of an execution fail, or stop that.
    #[expect(clippy::expect_used, reason = "test helper")]
    fn fail_execution_changes(&self, fail: bool) {
        let sql = if fail {
            "CREATE TRIGGER fail_execution BEFORE UPDATE ON job_execution
                BEGIN SELECT RAISE(ABORT, 'injected failure'); END"
        } else {
            "DROP TRIGGER fail_execution"
        };
        diesel::sql_query(sql)
            .execute(&mut self.server.db_conn())
            .expect("Failed to toggle the trigger");
    }

    /// Begin the upload of [`FILE`] for a first iteration.
    async fn begin_upload(&self, token: &str, report: ReportUuid) -> ArtifactUuid {
        let (status, body) = self.start(token, report, 0, FILE, CONTENT.len()).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        parse::<JsonArtifactUpload>(&body).upload
    }

    /// Give the execution back to the queue, as its runner's `Ready` does.
    #[expect(clippy::expect_used, reason = "test helper")]
    fn give_back(&self, execution: JobUuid) {
        let returned = self
            .server
            .db_conn()
            .immediate_transaction(|conn| return_execution(conn, execution, DateTime::TEST))
            .expect("Failed to give back the execution");
        assert!(returned, "its runner answered it");
    }

    #[expect(clippy::expect_used, reason = "test helper")]
    fn execution_id(&self, execution: JobUuid) -> i32 {
        schema::job_execution::table
            .filter(schema::job_execution::uuid.eq(execution))
            .select(schema::job_execution::id)
            .first(&mut self.server.db_conn())
            .expect("Failed to get the execution's ID")
    }

    #[expect(clippy::expect_used, reason = "test helper")]
    fn job_started(&self, job: JobUuid) -> Option<DateTime> {
        schema::job::table
            .filter(schema::job::uuid.eq(job))
            .select(schema::job::started)
            .first(&mut self.server.db_conn())
            .expect("Failed to get the job's start")
    }

    /// A job of 100 seconds with only `next` left to run, and what came before it done.
    async fn handed_out(&self, next: Next) -> JobUuid {
        let job = Job::plus().timeout(100);
        let job = match next {
            Next::FirstIteration => self.job(job),
            Next::SecondIteration => self.job(job.iterations(2)),
            Next::Profile => self.job(job.profile(true)),
        };
        if next != Next::FirstIteration {
            let mut runner = profiler(self, &format!("Before {job}")).await;
            let execution = runner.claim().await;
            runner.run(execution.uuid, 1.0).await;
            runner.disconnect().await;
        }
        job
    }

    /// Run what [`handed_out`](Self::handed_out) left of the job, and check how the job ended.
    async fn finish_with(&self, runner: &mut FakeRunner, job: JobUuid, next: Next) {
        let execution = runner.claim().await;
        assert_eq!(self.execution_job(execution.uuid), job, "{next:?}");
        assert_eq!(
            execution.take_profile,
            (next == Next::Profile).then_some(true),
            "{next:?}"
        );
        assert_eq!(u32::from(execution.timeout), 100, "no time was used");
        runner.run(execution.uuid, 2.0).await;

        let (stored, runs) = match next {
            Next::FirstIteration => (vec![(0, 2.0)], 1),
            Next::SecondIteration => (vec![(0, 1.0), (1, 2.0)], 2),
            Next::Profile => (vec![(0, 1.0)], 2),
        };
        assert_eq!(
            get_status(&self.server, job),
            JobStatus::Processed,
            "{next:?}"
        );
        assert_eq!(self.stored(job), stored, "{next:?}");
        assert_eq!(self.executions(job).len(), runs, "{next:?}");
        assert_eq!(self.billed_minutes(job), Some(1), "{next:?}");
    }

    /// Wait, up to 20 seconds and far less than any deadline, until none of the job's executions is
    /// in flight.
    #[expect(clippy::panic, reason = "test helper")]
    async fn until_back(&self, job: JobUuid) {
        for _ in 0..1000 {
            if self
                .executions(job)
                .iter()
                .all(|(_, _, status)| *status == ExecutionState::COMPLETED)
            {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        panic!("The execution never went back: {:?}", self.executions(job));
    }

    /// Break the connection of a runner as the server claims the job for it, so the send fails.
    ///
    /// The server reads `Ready`, then waits for the lock of its database, which this holds until the
    /// break. Nothing is awaited in between, so the server's last look at the channel comes from
    /// before it. A break that it sees before it reads `Ready` claims nothing, so this tries again and
    /// waits longer.
    #[expect(clippy::panic, reason = "test helper")]
    async fn reset_in_send(&self, runner: &FakeRunner) {
        self.log_claims();
        for wait in [200, 1000, 5000] {
            let mut leaving = runner.reconnect(self).await;
            let lock = self.server.context().database.connection.lock().await;
            leaving.ready(1).await;
            tokio::time::sleep(std::time::Duration::from_millis(wait)).await;
            leaving.reset();
            drop(lock);
            for _ in 0..50 {
                if self.claims_logged() > 0 {
                    return;
                }
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        }
        panic!("The server never claimed the execution");
    }

    /// What a claim writes to its job.
    #[expect(clippy::expect_used, reason = "test helper")]
    fn claim_fields(
        &self,
        job: JobUuid,
    ) -> (JobStatus, Option<i32>, Option<DateTime>, Option<DateTime>) {
        schema::job::table
            .filter(schema::job::uuid.eq(job))
            .select((
                schema::job::status,
                schema::job::runner_id,
                schema::job::claimed,
                schema::job::last_heartbeat,
            ))
            .first(&mut self.server.db_conn())
            .expect("Failed to get the job")
    }

    /// Claim the job for `runner_id` as an older server did, which sent it whole.
    #[expect(clippy::expect_used, reason = "test helper")]
    fn claim_whole(&self, job: JobUuid, runner_id: i32) {
        diesel::update(schema::job::table.filter(schema::job::uuid.eq(job)))
            .set((
                schema::job::status.eq(JobStatus::Claimed),
                schema::job::runner_id.eq(runner_id),
                schema::job::claimed.eq(DateTime::TEST),
                schema::job::last_heartbeat.eq(DateTime::TEST),
            ))
            .execute(&mut self.server.db_conn())
            .expect("Failed to claim the job");
        insert_whole_job_execution(&self.server, job);
    }

    /// Make the job `Completed` by `runner_id`, with no start and no execution.
    #[expect(clippy::expect_used, reason = "test helper")]
    fn complete_unstarted(&self, job: JobUuid, runner_id: i32) {
        diesel::update(schema::job::table.filter(schema::job::uuid.eq(job)))
            .set((
                schema::job::status.eq(JobStatus::Completed),
                schema::job::runner_id.eq(runner_id),
                schema::job::claimed.eq(DateTime::TEST),
                schema::job::completed.eq(DateTime::TEST),
            ))
            .execute(&mut self.server.db_conn())
            .expect("Failed to complete the job");
    }

    /// End the job and its executions in flight as `Canceled`.
    #[expect(clippy::expect_used, reason = "test helper")]
    fn cancel(&self, job: JobUuid) {
        end_job_canceled(
            &mut self.server.db_conn(),
            self.job_id(job),
            None,
            DateTime::TEST,
        )
        .expect("Failed to cancel the job");
    }

    /// Log each claim from now on, for [`claims_logged`](Self::claims_logged).
    #[expect(clippy::expect_used, reason = "test helper")]
    fn log_claims(&self) {
        self.server
            .db_conn()
            .batch_execute(
                "CREATE TABLE IF NOT EXISTS claim_log (iteration INTEGER);
                DELETE FROM claim_log;
                CREATE TRIGGER IF NOT EXISTS log_claim AFTER INSERT ON job_execution
                    BEGIN INSERT INTO claim_log VALUES (NEW.iteration); END",
            )
            .expect("Failed to log the claims");
    }

    #[expect(clippy::expect_used, reason = "test helper")]
    fn claims_logged(&self) -> i64 {
        #[derive(diesel::QueryableByName)]
        struct Row {
            #[diesel(sql_type = diesel::sql_types::BigInt)]
            claims: i64,
        }
        diesel::sql_query("SELECT COUNT(*) AS claims FROM claim_log")
            .get_result::<Row>(&mut self.server.db_conn())
            .expect("Failed to count the claims")
            .claims
    }
}

/// A runner with no connection.
struct Disconnected {
    uuid: RunnerUuid,
    key: String,
    id: i32,
    metadata: Option<JsonRunnerMetadata>,
}

impl Disconnected {
    async fn reconnect(self, lab: &Lab) -> FakeRunner {
        let Self {
            uuid,
            key,
            id,
            metadata,
        } = self;
        FakeRunner {
            ws: connect_channel_ws(&lab.server, uuid, &key).await,
            uuid,
            key,
            id,
            metadata,
        }
    }
}

impl FakeRunner {
    /// Send a `Ping`, and do not wait for its answer.
    #[expect(clippy::expect_used, reason = "test helper")]
    async fn send_ping(&mut self) {
        self.ws
            .send(Message::Ping(Vec::new().into()))
            .await
            .expect("Failed to send a ping");
    }

    /// End the connection with no close, as the kernel does for a runner that was killed.
    fn drop_connection(self) -> Disconnected {
        let Self {
            ws: _,
            uuid,
            key,
            id,
            metadata,
        } = self;
        Disconnected {
            uuid,
            key,
            id,
            metadata,
        }
    }

    /// Say `Paused`, and wait for the `NoJob` that ends its poll.
    #[expect(clippy::expect_used, reason = "test helper")]
    async fn pause(&mut self) {
        let paused = RunnerMessage::Paused(JsonPaused {
            reasons: vec![PauseReason::Other],
            since: DateTime::TEST,
            ready: JsonReady::new(
                Some(PollTimeout::try_from(1).expect("Invalid poll timeout")),
                self.metadata.clone(),
            ),
        });
        let answer = self.send(paused).await;
        assert!(matches!(answer, ServerMessage::NoJob), "{answer:?}");
    }
}
