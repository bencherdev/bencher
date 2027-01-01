//! A result whose message is larger than the server takes ends its execution at once, and only
//! that one.

use tokio::io::AsyncWriteExt as _;

use super::*;

/// The runner sends its result on the channel that its execution went out on, or on a new one, as
/// after a restart of the server.
///
/// Kills: a limit that refuses the largest message that it allows.
#[tokio::test]
async fn a_result_at_the_message_limit_is_processed() {
    let lab = Lab::without_heartbeat_timeout("limit-at").await;
    for reconnects in [false, true] {
        let job = lab.job(Job::plus());
        let mut runner = lab.runner(&format!("Runner {reconnects}")).await;
        let execution = runner.claim().await.uuid;
        runner.running().await;
        if reconnects {
            runner = runner.back(&lab).await;
        }
        runner.send_result_of(MAX_MESSAGE_BYTES, execution).await;
        let answer = runner.recv().await;
        assert!(matches!(answer, ServerMessage::Ack { .. }), "{answer:?}");

        assert_eq!(get_status(&lab.server, job), JobStatus::Processed);
        assert_eq!(lab.stored(job), vec![(0, 1.0)]);
    }
}

/// The job fails at once with the limit as its reason, its time is billed, and its callback comes.
/// The runner, which reads no answer, sends the result again, and then goes on to the next job.
///
/// Kills: a job that waits for its deadline and is then canceled with no reason, a run that is not
/// billed, a resend that changes the outcome or the bill, and a channel that is read again after the
/// refusal, which would answer the message.
#[tokio::test]
async fn a_result_over_the_message_limit_fails_its_job() {
    let lab = Lab::without_heartbeat_timeout("limit-over").await;
    let job = lab.job(Job::plus().iterations(2).allow_failure());
    insert_pending_callback(&lab.server, job);
    let mut runner = lab.runner("Runner").await;
    let execution = runner.claim().await.uuid;
    runner.running().await;
    lab.advance(90);
    runner.send_too_large(execution).await;
    lab.assert_too_large(job).await;
    assert_eq!(lab.billed_minutes(job), Some(2));
    assert_one_callback(&lab.server, job, "failed").await;

    lab.advance(90);
    let mut runner = runner.back(&lab).await;
    runner.send_too_large(execution).await;
    lab.assert_too_large(job).await;
    assert_eq!(lab.billed_minutes(job), Some(2));

    let next = lab.job(Job::plus());
    let mut runner = runner.back(&lab).await;
    assert_eq!(runner.run_all(&lab).await, [next]);
    assert_eq!(get_status(&lab.server, next), JobStatus::Processed);
}

/// The server restarts during a run, so it reads the result on a channel that sent no execution,
/// whether or not it read before that the run began.
///
/// Kills: a server that fails such a job only on the channel that it sent the job on.
#[tokio::test]
async fn a_result_over_the_message_limit_fails_its_job_after_a_reconnect() {
    let lab = Lab::without_heartbeat_timeout("limit-again").await;
    for answered in [true, false] {
        let job = lab.job(Job::plus());
        let mut runner = lab.runner(&format!("Runner {answered}")).await;
        let execution = runner.claim().await.uuid;
        if answered {
            runner.running().await;
        }
        let mut runner = runner.back(&lab).await;
        runner.send_too_large(execution).await;
        lab.assert_too_large(job).await;
    }
}

/// A runner that was killed in a job came back, and that job waits for its deadline. Each later
/// result over the limit ends the job that it is of.
///
/// Kills: a refusal on a channel between 2 jobs that ends the runner's only execution in flight,
/// though that is not the one it was sent last, and one that ends none beside a silent execution.
#[tokio::test]
async fn a_result_over_the_message_limit_leaves_a_silent_job_alone() {
    let lab = Lab::new("limit-silent").await;
    let silent = lab.job(Job::plus());
    let mut runner = lab.runner("Runner").await;
    runner.claim().await;
    runner.running().await;
    runner.go_silent().await;

    let mut runner = runner.back(&lab).await;
    let second = lab.job(Job::plus());
    let execution = runner.claim().await.uuid;
    runner.running().await;
    runner.send_too_large(execution).await;
    lab.assert_too_large(second).await;
    let mut runner = runner.back(&lab).await;
    runner.send_too_large(execution).await;
    assert_eq!(get_status(&lab.server, silent), JobStatus::Unknown);

    let mut runner = runner.back(&lab).await;
    let third = lab.job(Job::plus());
    let execution = runner.claim().await.uuid;
    runner.running().await;
    let mut runner = runner.back(&lab).await;
    runner.send_too_large(execution).await;
    lab.assert_too_large(third).await;
    assert_eq!(get_status(&lab.server, silent), JobStatus::Unknown);
}

/// 2 runners each come back in the middle of a job, and the one with the older job sends a result over
/// the limit.
///
/// Kills: a refusal on a channel between 2 jobs that ends the newest execution of any runner, whose job
/// can be of another organization.
#[tokio::test]
async fn a_result_over_the_message_limit_leaves_the_job_of_another_runner_alone() {
    let lab = Lab::without_heartbeat_timeout("limit-runners").await;
    let job = lab.job(Job::plus());
    let mut runner = lab.runner("Runner").await;
    let execution = runner.claim().await.uuid;
    runner.running().await;
    let other_job = lab.job(Job::plus());
    let mut other = lab.runner("Other Runner").await;
    let other_execution = other.claim().await.uuid;
    other.running().await;

    let mut runner = runner.back(&lab).await;
    let mut other = other.back(&lab).await;
    runner.send_too_large(execution).await;
    lab.assert_too_large(job).await;
    assert_eq!(get_status(&lab.server, other_job), JobStatus::Running);
    other.complete(other_execution, 1.0).await;
    assert_eq!(get_status(&lab.server, other_job), JobStatus::Processed);
}

/// A server that is slow reads a result on a channel that its runner gave up on, once the runner was
/// sent its next job on a newer one.
///
/// Kills: a refusal on an old channel that ends the runner's next job.
#[tokio::test]
async fn a_late_result_over_the_message_limit_leaves_the_next_job_alone() {
    let lab = Lab::without_heartbeat_timeout("limit-late").await;
    let mut old = lab.runner("Runner").await;
    let job = lab.job(Job::plus());
    let mut runner = old.reconnect(&lab).await;
    let execution = runner.claim().await.uuid;
    runner.running().await;

    // The server cannot read which execution a message that it refuses names.
    old.send_too_large(JobUuid::new()).await;
    assert_eq!(get_status(&lab.server, job), JobStatus::Running);
    runner.complete(execution, 1.0).await;
    assert_eq!(get_status(&lab.server, job), JobStatus::Processed);
}

/// The server cannot store the end of a run whose result it refused, and never read that the run
/// began. No runner is sent the job again, and the next refusal fails it.
///
/// Kills: a job that runs twice, though its first run ended.
#[tokio::test]
async fn a_result_over_the_message_limit_shows_that_its_execution_ran() {
    let lab = Lab::without_heartbeat_timeout("limit-not-stored").await;
    for reconnects in [false, true] {
        let job = lab.job(Job::plus());
        let mut runner = lab.runner(&format!("Runner {reconnects}")).await;
        let execution = runner.claim().await.uuid;
        if reconnects {
            runner = runner.back(&lab).await;
        }
        lab.fail_job_status_changes(true);
        runner.send_too_large(execution).await;
        lab.fail_job_status_changes(false);
        assert_eq!(get_status(&lab.server, job), JobStatus::Claimed);

        let mut runner = runner.back(&lab).await;
        assert!(runner.poll().await.is_none(), "reconnects: {reconnects}");
        runner.send_too_large(execution).await;
        lab.assert_too_large(job).await;
    }
}

/// The line breaks in the middle of a result, which the runner then sends again.
///
/// Kills: a server that takes every failed read of a result for a refusal, and fails a job whose
/// result is on its way.
#[tokio::test]
async fn a_result_that_breaks_off_does_not_fail_its_job() {
    let lab = Lab::without_heartbeat_timeout("limit-broken").await;
    let job = lab.job(Job::plus());
    let mut runner = lab.runner("Runner").await;
    let execution = runner.claim().await.uuid;
    runner.running().await;
    runner.break_off_in_a_message().await;
    assert_eq!(get_status(&lab.server, job), JobStatus::Running);

    let mut runner = runner.back(&lab).await;
    runner.complete(execution, 1.0).await;
    assert_eq!(get_status(&lab.server, job), JobStatus::Processed);
}

#[expect(
    clippy::multiple_inherent_impl,
    reason = "helpers of the tests in this file alone"
)]
impl Lab {
    async fn assert_too_large(&self, job: JobUuid) {
        self.assert_failed_for(job, TOO_LARGE).await;
    }
}

#[expect(
    clippy::multiple_inherent_impl,
    reason = "helpers of the tests in this file alone"
)]
impl FakeRunner {
    /// Send the start of a message that the server takes, break the connection, and wait until the
    /// server has ended the channel.
    #[expect(clippy::expect_used, reason = "test helper")]
    async fn break_off_in_a_message(&mut self) {
        // The header of a masked text frame of 100 bytes, its mask, and its first bytes.
        let mut frame = vec![0x81, 0xe4, 0, 0, 0, 0];
        frame.extend(b"{\"event\":\"");
        let stream = self.ws.get_mut();
        stream.write_all(&frame).await.expect("Failed to send");
        stream.shutdown().await.expect("Failed to shut down");
        self.closed().await;
    }
}
