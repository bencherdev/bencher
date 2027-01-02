//! A job that asks for a profile runs once more after its iterations. That execution's results enter
//! no report, and whatever becomes of it, the job's measured results stand.

use bencher_json::{
    ArtifactUuid, JsonArtifact, JsonArtifactUpload, JsonClaimedArtifacts, JsonReport,
    OrganizationUuid, ReportUuid, Sha256, UpdateChannel,
    runner::{ArtifactFailureReason, JsonFailedArtifact, JsonMissingProfile, MissingProfileReason},
};
use bencher_schema::{
    context::{ArtifactLimit, ArtifactLimits},
    model::runner::settle_until_shutdown,
};
use futures::FutureExt as _;
use hegel::{TestCase, generators as gs};
use http::StatusCode;
use tokio::sync::oneshot;

use super::*;
use crate::jobs::common::{assert_no_callback, insert_whole_job_execution, set_job_runner_id};

const PROFILE: &str = "profile.pprof";

/// What only the statement that ends an execution by its own ID holds.
const END_OF_PROFILE: &str = "`ended` = ? WHERE ((`job_execution`.`id`";

/// The longest a job waits for a runner to take its profile, in seconds.
pub(super) const LONGEST_WAIT: i64 = 300;

/// The profile goes out as 1 more execution once every iteration ran, marked, with no file, no
/// declared artifact, and no counts to take, and with a token to upload under its own number. The
/// report holds only the iterations, the callback comes once and after it, and no reason is given
/// for a profile that is stored.
///
/// Kills: a profile taken before the last iteration or never, a marker on an iteration, an
/// execution that asks its runner for counts or files, and results of the profile's run that are
/// parsed, stored, or counted as an iteration.
#[tokio::test]
async fn the_profile_is_1_more_execution_after_the_iterations() {
    let lab = Lab::new("profile").await;
    let job = lab.job(
        Job::plus()
            .iterations(2)
            .profile(true)
            .file_paths(&["/output/a.json"]),
    );
    declare_artifacts(&lab, job, &["a.bin"]);
    insert_pending_callback(&lab.server, job);
    let mut runner = profiler(&lab, "Runner").await;

    for (iteration, value) in [(0, 1.0), (1, 2.0)] {
        let execution = runner.claim().await;
        assert_eq!(execution.take_profile, None, "an iteration");
        assert_eq!(execution.config.profile, Some(true), "it is counted");
        assert_eq!(uploads(&execution).iteration.0, iteration);
        runner.run(execution.uuid, value).await;
    }
    assert_eq!(get_status(&lab.server, job), JobStatus::Running);
    assert_no_callback(&lab.server, job).await;
}

/// Reads the profile execution's message.
#[tokio::test]
async fn the_profile_execution_carries_only_its_marker_and_its_upload() {
    let lab = Lab::new("profile-message").await;
    let job = lab.job(
        Job::plus()
            .iterations(2)
            .profile(true)
            .file_paths(&["/output/a.json"]),
    );
    declare_artifacts(&lab, job, &["a.bin"]);
    insert_pending_callback(&lab.server, job);
    let mut runner = profiler(&lab, "Runner").await;
    runner.measure(&[1.0, 2.0]).await;

    let profile = runner.claim().await;
    assert_eq!(profile.take_profile, Some(true));
    assert_eq!(profile.config.profile, None, "it is not counted");
    assert_eq!(profile.config.file_paths, None);
    assert_eq!(profile.config.artifact_paths, None);
    assert_eq!(profile.config.iter.map(u32::from), Some(1));
    assert_eq!(uploads(&profile).iteration.0, 2);
    runner.running().await;
    let (status, body) = lab.upload(&profile, PROFILE, b"samples").await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(parse::<JsonArtifact>(&body).profile, Some(true));
    let mut run = unreadable();
    run.counters = Some(vec![counter(30)]);
    runner.finish(profile.uuid, vec![run]).await;

    assert_eq!(get_status(&lab.server, job), JobStatus::Processed);
    assert_eq!(lab.stored(job), vec![(0, 1.0), (1, 2.0)]);
    assert_eq!(lab.parse_outcome(job), Some(ParseOutcome::Parsed));
    let output = lab.read_output(job).await;
    assert_eq!(output.results.len(), 2, "only the iterations");
    assert_eq!(output.missing_profile, None);
    assert_eq!(output.error, None);
    for run in &output.results {
        let failed: Vec<_> = run.failed_artifacts.iter().flatten().collect();
        assert_eq!(failed.len(), 1, "the iteration's own a.bin: {failed:?}");
    }
    let artifacts = lab.artifacts(job).await;
    assert_eq!(artifacts.len(), 1);
    assert_eq!(
        (
            artifacts[0].path.as_ref(),
            artifacts[0].iteration.0,
            artifacts[0].profile
        ),
        (PROFILE, 2, Some(true))
    );
    assert_one_callback(&lab.server, job, "processed").await;
    assert!(runner.poll().await.is_none(), "nothing more to send");
}

/// However the profile's run ends, the job is processed with its measured results, once, and its
/// output says why it has no profile.
///
/// Kills: a job that a failed, empty, canceled, or unreadable profile run fails, cancels, or leaves
/// without a reason, one that takes the profile again, and a command that failed as the reason, which
/// costs no job its profile.
#[tokio::test]
async fn a_profile_run_that_fails_ends_only_itself() {
    let lab = Lab::without_heartbeat_timeout("profile-fails").await;
    let mut runner = profiler(&lab, "Runner").await;
    let failed = |error: &str| JsonMissingProfile {
        reason: MissingProfileReason::ExecutionFailed,
        error: Some(error.to_owned()),
    };
    let listed = |reason, error: &str| {
        let mut run = bmf(9.0);
        run.failed_artifacts = Some(vec![JsonFailedArtifact {
            path: PROFILE.parse().expect("Path"),
            error: error.to_owned(),
            reason,
        }]);
        run
    };
    for (allow_failure, (result, missing)) in [false, true].into_iter().flat_map(|allow_failure| {
        [
            (
                Finish::Failed("the runner stopped"),
                failed("the runner stopped"),
            ),
            (Finish::Completed(vec![exit(1)]), not_uploaded()),
            (
                Finish::Completed(Vec::new()),
                failed("The runner reported no result for the run"),
            ),
            (Finish::Canceled, failed("It ended with no result")),
            (Finish::Completed(vec![unreadable()]), not_uploaded()),
            (
                Finish::Completed(vec![listed(
                    Some(ArtifactFailureReason::NoFile),
                    "no profiler",
                )]),
                failed("no profiler"),
            ),
            (
                Finish::Completed(vec![listed(
                    Some(ArtifactFailureReason::UploadFailed),
                    "no answer",
                )]),
                JsonMissingProfile {
                    reason: MissingProfileReason::UploadFailed,
                    error: Some("no answer".to_owned()),
                },
            ),
            (
                Finish::Completed(vec![listed(
                    Some(ArtifactFailureReason::ArtifactLimit),
                    "over 1 GB",
                )]),
                JsonMissingProfile {
                    reason: MissingProfileReason::ArtifactLimit,
                    error: Some("over 1 GB".to_owned()),
                },
            ),
        ]
        .map(|ending| (allow_failure, ending))
    }) {
        let mut spec = Job::plus().iterations(2).profile(true);
        spec.allow_failure = allow_failure;
        let job = lab.job(spec);
        runner.measure(&[1.0, 2.0]).await;
        let profile = runner.claim().await;
        assert_eq!(profile.take_profile, Some(true));
        runner.running().await;
        runner.end(profile.uuid, result).await;

        lab.assert_measured(job, &[1.0, 2.0], Some(missing)).await;
        assert!(runner.poll().await.is_none(), "it is not tried again");
    }
}

/// Kills: a runner's reason of any length in the job's output.
#[tokio::test]
async fn a_runners_reason_is_capped() {
    let lab = Lab::new("profile-cap").await;
    let job = lab.job(Job::plus().profile(true));
    let mut runner = profiler(&lab, "Runner").await;
    runner.measure(&[1.0]).await;
    let profile = runner.claim().await;
    runner.running().await;
    runner
        .resend(RunnerMessage::Failed {
            job: profile.uuid,
            results: Vec::new(),
            error: "é".repeat(4000),
            error_code: None,
        })
        .await;

    let error = lab
        .read_output(job)
        .await
        .missing_profile
        .and_then(|missing| missing.error)
        .expect("a reason");
    assert!((1000..=1024).contains(&error.len()), "{}", error.len());
}

/// A profile stored by a run that then fails is a profile all the same.
///
/// Kills: a reason that follows the run's exit code rather than what is stored.
#[tokio::test]
async fn a_stored_profile_is_never_missing() {
    let lab = Lab::new("profile-stored").await;
    let job = lab.job(Job::plus().profile(true));
    let mut runner = profiler(&lab, "Runner").await;
    runner.measure(&[1.0]).await;
    let profile = runner.claim().await;
    runner.running().await;
    let (status, body) = lab.upload(&profile, PROFILE, b"samples").await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    runner
        .end(profile.uuid, Finish::Failed("exited with 1"))
        .await;

    lab.assert_measured(job, &[1.0], None).await;
    let stored = lab.output(job).await.expect("the output is stored");
    assert_eq!(stored.missing_profile, None);
}

/// A command that fails while it is profiled is said to, beside the profile that is stored, and the
/// job ends as it does without that. The profile is the base of the next one all the same.
///
/// Kills: an exit code that is lost, that fails the job, that is given for a run that ended with 0 or
/// for a profile that is not stored, one that a job whose iterations fail too does not get, and a
/// search for a base that skips the profile of a command that failed.
#[tokio::test]
async fn a_stored_profile_has_the_exit_code_of_a_command_that_failed() {
    let lab = Lab::new("profile-exit").await;
    let mut runner = profiler(&lab, "Runner").await;
    lab.hold_version();
    let mut newest = None;
    for (exit_code, is_stored, first_fails, expected) in [
        (0, true, false, None),
        (3, true, false, Some(3)),
        (139, true, false, Some(139)),
        (3, true, true, Some(3)),
        (3, false, false, None),
    ] {
        let mut spec = Job::plus().iterations(2).profile(true);
        spec.allow_failure = first_fails;
        let job = lab.job(spec);
        if first_fails {
            let execution = runner.claim().await;
            runner.running().await;
            runner.finish(execution.uuid, vec![exit(1)]).await;
        } else {
            runner.measure(&[1.0]).await;
        }
        runner.measure(&[2.0]).await;
        let profile = runner.claim().await;
        runner.running().await;
        if is_stored {
            let (status, body) = lab.upload(&profile, PROFILE, b"samples").await;
            assert_eq!(status, StatusCode::CREATED, "{body}");
        }
        runner.finish(profile.uuid, vec![exit(exit_code)]).await;

        let case = format!("{exit_code}, stored: {is_stored}, first fails: {first_fails}");
        assert_eq!(get_status(&lab.server, job), JobStatus::Processed, "{case}");
        let output = lab.read_output(job).await;
        assert_eq!(output.profile_exit_code, expected, "{case}");
        let missing = (!is_stored).then(not_uploaded);
        assert_eq!(output.missing_profile, missing, "{case}");
        assert_eq!(output.error, None, "{case}");
        assert_eq!(output.results.len(), 2, "{case}");
        let profile = lab.report(job).await.profile;
        assert_eq!(profile.is_some(), is_stored, "{case}");
        if let Some(profile) = profile {
            let base = profile.base.map(|base| base.report);
            assert_eq!(base, newest.replace(lab.report_uuid(job)), "{case}");
        }
    }
}

/// A profile whose row its finish writes only after the job was processed is stored, not missing,
/// whenever the job is read.
///
/// Kills: a reason that outlives the row that proves it wrong, and an exit code that the row does not
/// bring back.
#[tokio::test]
async fn a_profile_stored_after_the_outcome_drops_its_reason() {
    let lab = Lab::new("profile-race").await;
    let job = lab.job(Job::plus().profile(true));
    let mut runner = profiler(&lab, "Runner").await;
    runner.measure(&[1.0]).await;
    let profile = runner.claim().await;
    runner.running().await;
    runner.finish(profile.uuid, vec![exit(3)]).await;
    let output = lab.read_output(job).await;
    assert_eq!(output.missing_profile, Some(not_uploaded()));
    assert_eq!(output.profile_exit_code, None);

    lab.insert_artifact(job, profile.uuid, 1);
    let output = lab.read_output(job).await;
    assert_eq!(output.missing_profile, None);
    assert_eq!(output.profile_exit_code, Some(3));
}

/// A profile run past its deadline is canceled at its heartbeat, and only it: the job is processed
/// with its measured results.
///
/// Kills: a deadline that cancels the job, one that leaves it in progress, and one that has the job's
/// results wait out the grace period too.
#[tokio::test]
async fn an_overrun_profile_ends_only_itself() {
    let lab = Lab::without_heartbeat_timeout("profile-overrun").await;
    let job = lab.job(Job::plus().timeout(100).profile(true));
    insert_pending_callback(&lab.server, job);
    let mut runner = profiler(&lab, "Runner").await;
    runner.running_for(&lab, 40, 1.0).await;
    let profile = runner.claim().await;
    assert_eq!(u32::from(profile.timeout), 60, "what the iteration left");
    runner.running().await;

    lab.advance(65);
    let answer = runner.send(RunnerMessage::Heartbeat).await;
    assert!(matches!(answer, ServerMessage::Ack { .. }), "{answer:?}");
    lab.advance(1);
    let answer = runner.send(RunnerMessage::Heartbeat).await;
    assert!(matches!(answer, ServerMessage::Cancel), "{answer:?}");
    lab.assert_measured(job, &[1.0], Some(ended_with_no_result()))
        .await;
    runner
        .resend(RunnerMessage::Canceled { job: profile.uuid })
        .await;
    assert_eq!(get_status(&lab.server, job), JobStatus::Processed);
    assert_one_callback(&lab.server, job, "processed").await;
}

/// A runner lost with the profile holds the job for at most 5 minutes. The execution then ends at
/// its last sign of life, so the job is billed for no silence.
///
/// Kills: a lost profile that cancels its job, one that holds it until the job's own time is up,
/// and a bill for the time until the server finds it silent, or until it ends.
#[tokio::test]
async fn a_lost_profile_ends_only_itself() {
    let lab = Lab::new("profile-lost").await;
    let job = lab.job(Job::plus().timeout(1000).profile(true));
    insert_pending_callback(&lab.server, job);
    let mut runner = profiler(&lab, "Runner").await;
    runner.running_for(&lab, 40, 1.0).await;
    runner.claim().await;
    runner.running().await;
    lab.advance(5);
    runner.send(RunnerMessage::Heartbeat).await;
    lab.advance(100);
    runner.go_silent().await;
    assert_eq!(get_status(&lab.server, job), JobStatus::Unknown);
    assert_eq!(lab.billed_minutes(job), Some(1), "40 measured and 5 alive");

    // Where the restart's timeout task gives up on it.
    lab.advance(200);
    lab.restart().await;
    lab.until_nothing_is_in_flight(job).await;
    lab.settle().await;

    lab.assert_measured(job, &[1.0], Some(ended_with_no_result()))
        .await;
    assert_eq!(lab.job_duration(job), Some(45), "40 measured and 5 alive");
    assert_eq!(lab.billed_minutes(job), Some(1));
    assert_one_callback(&lab.server, job, "processed").await;
    let mut runner = runner.reconnect(&lab).await;
    assert!(runner.poll().await.is_none(), "it is not tried again");
}

/// The channel itself finds a silent profile past its deadline, and ends only it.
///
/// Kills: a heartbeat timeout that cancels the job of an overrun profile, and one that bills the
/// silence before it.
#[tokio::test]
async fn a_silent_profile_past_its_deadline_ends_only_itself() {
    let lab = Lab::new("profile-silent").await;
    let job = lab.job(Job::plus().timeout(100).profile(true));
    let mut runner = profiler(&lab, "Runner").await;
    runner.running_for(&lab, 40, 1.0).await;
    runner.claim().await;
    runner.running().await;
    lab.advance(161);
    runner.go_silent().await;

    lab.assert_measured(job, &[1.0], Some(ended_with_no_result()))
        .await;
    assert_eq!(lab.billed_minutes(job), Some(1), "the 40 measured");
}

/// The end of a profile's execution alone that panics is rolled back.
///
/// Kills: an end of a profile that leaves its transaction open on the writer connection, which every
/// later write joins and none commits.
#[tokio::test]
async fn an_end_of_a_profile_that_panics_is_rolled_back() {
    let lab = Lab::new("profile-panic").await;
    let job = lab.job(Job::plus().timeout(100).profile(true));
    let mut runner = profiler(&lab, "Runner").await;
    runner.running_for(&lab, 40, 1.0).await;
    let profile = runner.claim().await.uuid;
    runner.running().await;

    // Past the 60 that the iteration left, plus the 5 of grace.
    lab.advance(66);
    lab.panic_at_the_next(END_OF_PROFILE).await;
    runner.send_only(RunnerMessage::Heartbeat).await;
    runner.closed().await;
    lab.assert_rolled_back(job, JobStatus::Running).await;
    assert_eq!(lab.execution_status(profile), Some(ExecutionState::RUNNING));
}

/// What a profile's execution leaves takes nothing of what the job's outputs may hold in total.
///
/// Kills: a job that fails at the output limit for its profile, with all its iterations measured.
#[tokio::test]
async fn a_profile_past_the_output_limit_ends_only_itself() {
    let lab = Lab::new("profile-output-limit").await;
    let job = lab.job(Job::plus().profile(true));
    let mut runner = profiler(&lab, "Runner").await;
    let iteration = runner.claim().await.uuid;
    runner.run(iteration, 1.0).await;
    lab.set_output_size(iteration, Some(MAX_JOB_OUTPUT_BYTES));

    let profile = runner.claim().await;
    assert_eq!(profile.take_profile, Some(true));
    runner.run(profile.uuid, 9.0).await;

    assert!(lab.output_size(profile.uuid).is_some_and(|size| size > 0));
    let missing = JsonMissingProfile {
        reason: MissingProfileReason::UploadFailed,
        error: Some("The runner did not upload the file.".to_owned()),
    };
    lab.assert_measured(job, &[1.0], Some(missing)).await;
}

/// Kills: a job that fails, with all its iterations measured, since the server refuses the result of
/// its profile's run by its size.
#[tokio::test]
async fn a_profile_over_the_message_limit_ends_only_itself() {
    let lab = Lab::without_heartbeat_timeout("profile-message-limit").await;
    for reconnects in [false, true] {
        let job = lab.job(Job::plus().profile(true));
        let mut runner = profiler(&lab, &format!("Runner {reconnects}")).await;
        runner.measure(&[1.0]).await;
        let profile = runner.claim().await;
        assert_eq!(profile.take_profile, Some(true));
        runner.running().await;
        if reconnects {
            runner = runner.back(&lab).await;
        }
        runner.send_too_large(profile.uuid).await;

        let missing = JsonMissingProfile {
            reason: MissingProfileReason::ExecutionFailed,
            error: Some(TOO_LARGE.to_owned()),
        };
        lab.assert_measured(job, &[1.0], Some(missing)).await;
    }
}

/// Wherever the runner is lost, the job is processed before `bencher run`, which waits for twice
/// the job's timeout and asks every 5 seconds, gives up on it, and within 5 minutes of the loss.
///
/// Kills: a lost profile that holds the results until its deadline and the grace period, a wait for
/// a runner or in the queue whose time comes on top, and one that ends only with the job's own time.
#[tokio::test]
async fn a_lost_profile_never_outlasts_the_wait_of_bencher_run() {
    let lab = Lab::without_heartbeat_timeout("profile-lost-in-time").await;
    // The job's timeout, then the seconds it was in the queue, measured, waited for a runner, and was
    // profiled.
    for (case, (timeout, queued, used, wait, alive)) in [
        (30, 0, 14, 0, 0),
        (30, 0, 14, 0, 16),
        (60, 0, 5, 0, 0),
        (60, 0, 0, 50, 0),
        (60, 0, 0, 50, 50),
        (100, 0, 10, 60, 0),
        (100, 0, 20, 78, 80),
        (100, 95, 20, 0, 65),
        (3600, 0, 10, 299, 0),
        (3600, 0, 10, 0, 1000),
    ]
    .into_iter()
    .enumerate()
    {
        let submitted = lab.time.load(Ordering::Relaxed);
        let job = lab.job(Job::plus().timeout(timeout).profile(true));
        let mut runner = profiler(&lab, &format!("Runner {case}")).await;
        lab.advance(queued);
        runner.running_for(&lab, used, 1.0).await;
        lab.advance(wait);
        runner.claim().await;
        runner.running().await;
        lab.advance(alive);
        let answer = runner.send(RunnerMessage::Heartbeat).await;
        assert!(matches!(answer, ServerMessage::Ack { .. }), "{answer:?}");
        runner.disconnect().await;

        let gives_up =
            (i64::from(timeout) * 2 - 5).min(queued + used + wait + alive + LONGEST_WAIT + 5);
        while get_status(&lab.server, job) != JobStatus::Processed {
            lab.advance(5);
            lab.settle().await;
            let held = lab.time.load(Ordering::Relaxed) - submitted;
            assert!(
                held <= gives_up,
                "case {case}: held for {held} of {gives_up}"
            );
        }
        lab.assert_measured(job, &[1.0], Some(ended_with_no_result()))
            .await;
    }
}

/// The same of a runner that is not lost and never ends the profile, as one with an image that takes
/// long to unpack.
///
/// Kills: a grace period for a profile whose runner is alive.
#[tokio::test]
async fn an_endless_profile_never_outlasts_the_wait_of_bencher_run() {
    let lab = Lab::without_heartbeat_timeout("profile-endless").await;
    // The job's timeout, then the seconds it was in the queue, measured, and waited for a runner.
    for (case, (timeout, queued, used, wait)) in [(30, 0, 14, 0), (60, 0, 0, 50), (100, 95, 20, 0)]
        .into_iter()
        .enumerate()
    {
        let submitted = lab.time.load(Ordering::Relaxed);
        let job = lab.job(Job::plus().timeout(timeout).profile(true));
        let mut runner = profiler(&lab, &format!("Runner {case}")).await;
        lab.advance(queued);
        runner.running_for(&lab, used, 1.0).await;
        lab.advance(wait);
        runner.claim().await;
        runner.running().await;

        while matches!(
            runner.send(RunnerMessage::Heartbeat).await,
            ServerMessage::Ack { .. }
        ) {
            lab.advance(1);
        }

        let held = lab.time.load(Ordering::Relaxed) - submitted;
        assert!(
            held <= i64::from(timeout) * 2 - 5,
            "case {case}: held for {held} of a wait of twice {timeout}"
        );
        lab.assert_measured(job, &[1.0], Some(ended_with_no_result()))
            .await;
        runner.disconnect().await;
    }
}

/// A runner whose connection breaks before it answers its claim, and that never comes back, leaves an
/// execution that may have started: the server marks it unknown, as any whose runner is gone, and a
/// profile then ends alone.
///
/// Kills: a claim that nothing ends until the server restarts.
#[tokio::test]
async fn an_unanswered_claim_whose_runner_stays_away_ends() {
    let lab = Lab::new("profile-unsent").await;
    for profile in [false, true] {
        let job = lab.job(Job::plus().timeout(1000).profile(profile));
        let mut runner = profiler(&lab, &format!("Runner {profile}")).await;
        if profile {
            runner.measure(&[1.0]).await;
        }
        runner.claim().await;
        drop(runner);
        lab.advance(10);
        lab.until(job, "the execution is unknown", |status| {
            status == ExecutionState::UNKNOWN
        })
        .await;
        assert_eq!(get_status(&lab.server, job), JobStatus::Unknown);

        if profile {
            lab.advance(LONGEST_WAIT);
            lab.settle().await;
            lab.assert_measured(job, &[1.0], Some(ended_with_no_result()))
                .await;
        }
    }
}

/// An outage of the store when the wait ends, or when the profile does, costs the job nothing: it
/// stays in progress, and is processed once the store is back.
///
/// Kills: a job that fails for a store that could not be read.
#[tokio::test]
async fn an_outage_of_the_store_costs_no_result() {
    let lab = Lab::without_heartbeat_timeout("profile-outage").await;
    let mut runner = profiler(&lab, "Runner").await;
    for taken in [false, true] {
        let job = lab.job(Job::plus().timeout(1000).profile(true));
        runner.measure(&[1.0]).await;
        let missing = if taken {
            runner.claim().await;
            runner.running().await;
            lab.advance(1061);
            lab.set_stored_mode(EXECUTION_OUTPUTS, NO_ACCESS);
            let answer = runner.send(RunnerMessage::Heartbeat).await;
            assert!(matches!(answer, ServerMessage::Cancel), "{answer:?}");
            ended_with_no_result()
        } else {
            lab.advance(LONGEST_WAIT);
            lab.set_stored_mode(EXECUTION_OUTPUTS, NO_ACCESS);
            MissingProfileReason::NoRunner.into()
        };
        lab.settle().await;
        assert_eq!(get_status(&lab.server, job), JobStatus::Running);

        lab.set_stored_mode(EXECUTION_OUTPUTS, WRITABLE);
        lab.settle().await;
        lab.assert_measured(job, &[1.0], Some(missing)).await;
    }
}

/// A profile goes out before a job of its tier that never ran, since measured results wait for it,
/// and after a job of a higher tier.
///
/// Kills: a queue that keeps a profile waiting until its job gives up on it.
#[tokio::test]
async fn a_profile_goes_before_the_queue_of_its_tier() {
    let lab = Lab::new("profile-queue").await;
    let mut runner = profiler(&lab, "Runner").await;
    for (job, waiting, profile_first) in [
        (Job::plus(), Job::plus(), true),
        (Job::free(), Job::plus(), false),
    ] {
        let job = lab.job(job.profile(true));
        runner.measure(&[1.0]).await;
        let waiting = lab.job(waiting);
        let order = if profile_first {
            vec![job, waiting]
        } else {
            vec![waiting, job]
        };
        assert_eq!(runner.run_all(&lab).await, order);
    }
}

/// A claim that waited for the database while the job's wait ended sends no profile, and completes the
/// job instead.
///
/// Kills: a claim that ignores the end of the wait, and one that reads its clock before it has the
/// lock.
#[tokio::test]
async fn a_claim_held_past_the_wait_sends_no_profile() {
    let lab = Lab::with_poll_tick("profile-held-claim", std::time::Duration::from_millis(20)).await;
    let job = lab.job(Job::plus().profile(true));
    let mut runner = profiler(&lab, "Runner").await;
    runner.measure(&[1.0]).await;
    // Nothing to claim, until the claim that waits for the lock.
    lab.set_executions(job, ExecutionState::RUNNING);
    runner.ready(100).await;
    runner.ping().await;
    let lock = lab.server.context().database.connection.lock().await;
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    lab.set_executions(job, ExecutionState::COMPLETED);
    lab.advance(LONGEST_WAIT);
    drop(lock);

    let answer = runner.recv().await;
    assert!(matches!(answer, ServerMessage::NoJob), "{answer:?}");
    lab.assert_measured(job, &[1.0], Some(MissingProfileReason::NoRunner.into()))
        .await;
}

/// A profile sent while the server completes its job, once the job's output is stored, holds the job
/// after all.
///
/// Kills: a job completed with an execution in flight, which nothing then ends, and one completed
/// before its output is stored, which a server that stops in between leaves for its next start.
#[tokio::test]
async fn a_job_with_its_profile_in_flight_is_never_completed() {
    let lab = Lab::without_heartbeat_timeout("profile-overtaken").await;
    let job = lab.job(Job::plus().profile(true));
    let mut runner = profiler(&lab, "Runner").await;
    runner.measure(&[1.0]).await;
    lab.advance(LONGEST_WAIT);

    let (sender, held) = oneshot::channel();
    lab.lock_during_try(job, 1, |lock| drop(sender.send(lock)));
    let settle = async {
        lab.settle().await;
        // A look that counted no try ends the wait for the lock.
        lab.at_clock_reads(|| {});
    };
    let overtake = async {
        let lock = held.await.expect("the look counts its try at the job");
        lab.wait_for_output(job).await;
        lab.send_profile(job, runner.id);
        drop(lock);
    };
    futures::future::join(settle, overtake).await;
    assert_eq!(get_status(&lab.server, job), JobStatus::Running);

    lab.advance(LONGEST_WAIT);
    lab.settle().await;
    lab.assert_measured(job, &[1.0], Some(ended_with_no_result()))
        .await;
}

/// The server's own look at its jobs goes on past a lost profile whose end panics, and the next look
/// ends the profile alone.
///
/// Kills: a panic that ends the server.
#[tokio::test]
async fn a_look_goes_on_past_a_profile_whose_end_panics() {
    let lab = Lab::without_heartbeat_timeout("profile-look-panics").await;
    let job = lab.job(Job::plus().profile(true));
    let mut runner = profiler(&lab, "Runner").await;
    runner.measure(&[1.0]).await;
    let profile = runner.claim().await.uuid;
    runner.running().await;
    lab.advance(LONGEST_WAIT);

    lab.panic_at_the_next(END_OF_PROFILE).await;
    lab.settle().await;
    lab.assert_rolled_back(job, JobStatus::Running).await;
    assert_eq!(lab.execution_status(profile), Some(ExecutionState::RUNNING));

    lab.settle().await;
    lab.assert_measured(job, &[1.0], Some(ended_with_no_result()))
        .await;
}

/// A look whose end of a lost profile leaves a transaction open ends with an error.
///
/// Kills: a server that goes on after it, and commits no later write.
#[tokio::test]
async fn a_transaction_that_a_profiles_end_leaves_open_ends_the_look() {
    let lab = Lab::without_heartbeat_timeout("profile-look-open").await;
    lab.job(Job::plus().profile(true));
    let mut runner = profiler(&lab, "Runner").await;
    runner.measure(&[1.0]).await;
    runner.claim().await;
    runner.running().await;
    lab.advance(LONGEST_WAIT);

    lab.assert_a_look_leaves_open(END_OF_PROFILE, 1).await;
}

/// A job whose lost profile's end panics at every look is given up once its tries are used up, and its
/// profile ends with it.
///
/// Kills: a panic there that uses up no try, so every look tries again for good.
#[tokio::test]
async fn a_look_gives_up_a_job_whose_profiles_end_panics() {
    let lab = Lab::without_heartbeat_timeout("profile-look-gives-up").await;
    let job = lab.job(Job::plus().profile(true));
    let mut runner = profiler(&lab, "Runner").await;
    runner.measure(&[1.0]).await;
    let profile = runner.claim().await.uuid;
    runner.running().await;
    lab.advance(LONGEST_WAIT);

    for tries in 1..3 {
        lab.panic_at_the_next(END_OF_PROFILE).await;
        lab.settle().await;
        assert_eq!(get_status(&lab.server, job), JobStatus::Running);
        assert_eq!(lab.processing_tries(job), tries);
    }
    lab.panic_at_the_next(END_OF_PROFILE).await;
    lab.settle().await;
    lab.assert_failed_for(job, "None of 3 tries").await;
    assert_ne!(lab.execution_status(profile), Some(ExecutionState::RUNNING));
}

/// The end of a lost profile whose runner went silent is 1 write: a panic between the end of its
/// execution and the status of its job undoes both, and the next look ends the profile.
///
/// Kills: a job left `Unknown` with nothing in flight, which neither a look nor a start reads.
#[tokio::test]
async fn the_end_of_a_silent_profile_is_whole_or_not_at_all() {
    let lab = Lab::new("profile-silent-end").await;
    let job = lab.job(Job::plus().profile(true));
    let mut runner = profiler(&lab, "Runner").await;
    runner.measure(&[1.0]).await;
    let profile = runner.claim().await.uuid;
    runner.running().await;
    runner.go_silent().await;
    lab.advance(LONGEST_WAIT);

    lab.panic_at_the_next("UPDATE `job` SET").await;
    lab.settle().await;
    lab.assert_rolled_back(job, JobStatus::Unknown).await;
    assert_eq!(lab.execution_status(profile), Some(ExecutionState::UNKNOWN));

    lab.settle().await;
    lab.assert_measured(job, &[1.0], Some(ended_with_no_result()))
        .await;
}

/// A profile that is heard from, or ends, while the server waits for its database to give up on it
/// is not given up on.
///
/// Kills: a profile ended for what the server read before it had the lock.
#[tokio::test]
async fn a_profile_heard_from_at_the_last_moment_goes_on() {
    let lab = Lab::without_heartbeat_timeout("profile-heard").await;
    for (then, job_status) in [
        (ExecutionState::RUNNING, JobStatus::Running),
        (ExecutionState::COMPLETED, JobStatus::Processed),
    ] {
        let job = lab.job(Job::plus().profile(true));
        let mut runner = profiler(&lab, &format!("Runner {then}")).await;
        runner.measure(&[1.0]).await;
        let profile = runner.claim().await;
        runner.running().await;
        lab.advance(LONGEST_WAIT);

        let lock = lab.server.context().database.connection.lock().await;
        let overtake = async {
            // The server finds the profile silent, and waits for the lock.
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            lab.hear_from(profile.uuid, then);
            drop(lock);
        };
        futures::future::join(lab.settle(), overtake).await;
        assert_eq!(lab.execution_status(profile.uuid), Some(then));
        assert_eq!(get_status(&lab.server, job), job_status);
        runner.disconnect().await;
    }
}

/// A server that shuts down leaves the jobs it has not begun to settle to its next start.
///
/// Kills: a shutdown that waits for every job that is due.
#[tokio::test]
async fn a_shutdown_begins_no_other_job() {
    let lab = Lab::new("profile-shutdown").await;
    let job = lab.job(Job::plus().profile(true));
    let mut runner = profiler(&lab, "Runner").await;
    runner.measure(&[1.0]).await;
    runner.disconnect().await;
    lab.advance(LONGEST_WAIT);
    lab.server.context().shutdown.cancel();

    lab.settle().await;
    assert_eq!(get_status(&lab.server, job), JobStatus::Running);
}

/// A job whose results fail to process still says what became of its profile.
///
/// Kills: a reader's output rebuilt from the job's error alone.
#[tokio::test]
async fn a_job_that_fails_in_processing_keeps_what_its_profile_left() {
    for (is_stored, missing, exit_code) in [
        (false, Some(MissingProfileReason::UploadFailed), None),
        (true, None, Some(3)),
    ] {
        let lab = Lab::new("profile-refused").await;
        let job = lab.job(Job::plus().profile(true));
        let mut runner = profiler(&lab, "Runner").await;
        runner.measure(&[1.0]).await;
        let profile = runner.claim().await;
        runner.running().await;
        if is_stored {
            let (status, body) = lab.upload(&profile, PROFILE, b"samples").await;
            assert_eq!(status, StatusCode::CREATED, "{body}");
        }
        lab.make_private();
        runner.finish(profile.uuid, vec![exit(3)]).await;

        assert_eq!(get_status(&lab.server, job), JobStatus::Failed);
        let output = lab.read_output(job).await;
        assert!(output.error.is_some());
        assert_eq!(output.missing_profile.map(|it| it.reason), missing);
        assert_eq!(output.profile_exit_code, exit_code);
    }
}

/// The result of a silent profile lands until 5 seconds after its budget and is late after that, and
/// the job's results stand either way.
///
/// Kills: a late result that cancels the job, and one taken after the server would have given up on
/// the profile.
#[tokio::test]
async fn a_silent_profile_resent_ends_only_itself() {
    let lab = Lab::new("profile-resent").await;
    for (after, error) in [
        (105, "the runner stopped"),
        (106, "It ended with no result"),
    ] {
        let job = lab.job(Job::plus().timeout(100).profile(true));
        let mut runner = profiler(&lab, &format!("Runner {after}")).await;
        runner.measure(&[1.0]).await;
        let profile = runner.claim().await;
        runner.running().await;
        runner.go_silent().await;
        lab.advance(after);
        let mut runner = runner.reconnect(&lab).await;
        runner
            .resend(RunnerMessage::Failed {
                job: profile.uuid,
                results: Vec::new(),
                error: "the runner stopped".to_owned(),
                error_code: None,
            })
            .await;

        lab.assert_measured(
            job,
            &[1.0],
            Some(JsonMissingProfile {
                reason: MissingProfileReason::ExecutionFailed,
                error: Some(error.to_owned()),
            }),
        )
        .await;
        runner.disconnect().await;
    }
}

/// A job whose iterations used its time, or all but the second that a runner keeps for the result,
/// completes at once with no profile.
///
/// Kills: a job that fails as out of time for its profile, or waits for a runner it has no time for, and
/// a profile sent with no time to take it.
#[tokio::test]
async fn no_time_left_skips_the_profile() {
    let lab = Lab::new("profile-no-time").await;
    let mut runner = profiler(&lab, "Runner").await;
    for used in [99, 100] {
        let job = lab.job(Job::plus().timeout(100).profile(true));
        runner.running_for(&lab, used, 1.0).await;

        assert!(runner.poll().await.is_none(), "nothing more to send");
        lab.assert_measured(job, &[1.0], Some(MissingProfileReason::NoTimeLeft.into()))
            .await;
    }
}

/// Only a runner whose version takes profiles gets the execution. With none, the job waits while a
/// profile could still be taken in its time left, and at most 5 minutes, and then completes with no
/// profile.
///
/// Kills: a profile sent to a runner that would run the image for nothing, a wait with no end, and a
/// wait past the job's own time.
#[tokio::test]
async fn a_job_waits_a_bounded_time_for_a_runner_that_takes_profiles() {
    let lab = Lab::new("profile-no-runner").await;
    for (timeout, wait) in [(100, 59), (3600, LONGEST_WAIT)] {
        for metadata in [None, Some(canary("0.6.20"))] {
            let job = lab.job(Job::plus().timeout(timeout).profile(true));
            let mut old = lab
                .runner(&format!("Old {timeout} {}", metadata.is_some()))
                .await;
            old.metadata = metadata;
            old.running_for(&lab, 40, 1.0).await;

            assert!(old.poll().await.is_none(), "not for this runner");
            lab.advance(wait - 1);
            lab.settle().await;
            assert_eq!(get_status(&lab.server, job), JobStatus::Running, "it waits");
            lab.advance(1);
            lab.settle().await;

            lab.assert_measured(job, &[1.0], Some(MissingProfileReason::NoRunner.into()))
                .await;
            assert_eq!(lab.job_duration(job), Some(40), "the wait is not billed");
            old.disconnect().await;
        }
    }
}

/// A job that was long in the queue is processed without its profile rather than after `bencher run`
/// gives up on it, and one with some time left gives its profile only that.
///
/// Kills: a profile that costs a job its place in the wait of `bencher run`.
#[tokio::test]
async fn a_long_queue_leaves_less_time_for_the_profile() {
    let lab = Lab::new("profile-queued").await;
    let mut runner = profiler(&lab, "Runner").await;
    for (queued, budget) in [(150, Some(20)), (170, None)] {
        let job = lab.job(Job::plus().timeout(100).profile(true));
        lab.advance(queued);
        runner.running_for(&lab, 10, 1.0).await;
        let profile = runner.poll().await;
        assert_eq!(
            profile.as_ref().map(|profile| u32::from(profile.timeout)),
            budget
        );
        if let Some(profile) = profile {
            runner.run(profile.uuid, 9.0).await;
        } else {
            lab.assert_measured(job, &[1.0], Some(MissingProfileReason::NoTimeLeft.into()))
                .await;
        }
    }
}

/// The server's own task completes a job no runner asks about, and stops at the shutdown.
///
/// Kills: a job that only a runner's poll completes.
#[tokio::test]
async fn the_server_completes_a_job_no_runner_takes() {
    let lab = Lab::new("profile-task").await;
    let job = lab.job(Job::plus().profile(true));
    let mut runner = profiler(&lab, "Runner").await;
    runner.measure(&[1.0]).await;
    runner.disconnect().await;
    lab.advance(LONGEST_WAIT);

    let context = lab.server.context();
    let log = discard();
    tokio::time::pause();
    let settling = settle_until_shutdown(&log, context);
    let watching = async {
        for _ in 0..60 {
            if get_status(&lab.server, job) == JobStatus::Processed {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        }
        context.shutdown.cancel();
    };
    tokio::time::timeout(
        std::time::Duration::from_mins(5),
        futures::future::join(settling, watching),
    )
    .await
    .expect("the shutdown ends the task")
    .0
    .expect("the server goes on");
    tokio::time::resume();
    assert_eq!(get_status(&lab.server, job), JobStatus::Processed);
}

/// A stop of the server while its own task works on a job lets the task finish the job.
///
/// Kills: a stop that drops the work there with its try counted, so a few restarts in a row fail a
/// healthy job.
#[tokio::test]
async fn a_stop_lets_the_servers_task_finish_its_job() {
    let lab = Lab::new("profile-task-stopped").await;
    let (job, _) = lab.job_with_its_profile_left(1.0).await;
    lab.advance(LONGEST_WAIT);
    lab.stop_during_try(job, 1);

    tokio::time::pause();
    tokio::time::timeout(
        std::time::Duration::from_mins(5),
        settle_until_shutdown(&discard(), lab.server.context()),
    )
    .await
    .expect("the shutdown ends the task")
    .expect("the server goes on");
    tokio::time::resume();

    lab.assert_stopped();
    assert_eq!(get_status(&lab.server, job), JobStatus::Processed);
    assert_eq!(lab.processing_tries(job), 0);
}

/// A job whose output the store is slow to give holds up no other: the server's task works on the jobs
/// beside it, and goes on to look for more, as for one that is ready only later.
///
/// Kills: a task that works on 1 job at a time, and one that looks again only once the last of the jobs
/// it found is done.
#[tokio::test]
async fn a_slow_job_holds_up_no_other() {
    let lab = Lab::new("profile-task-slow").await;
    let (slow, execution) = lab.job_with_its_profile_left(1.0).await;
    let (beside, _) = lab.job_with_its_profile_left(2.0).await;
    lab.advance(LONGEST_WAIT);
    let (later, _) = lab.job_with_its_profile_left(3.0).await;
    let store = lab.slow_down_reads(execution);

    let context = lab.server.context();
    let watching = async {
        let processed = |job| get_status(&lab.server, job) == JobStatus::Processed;
        pass_time_until(|| processed(beside)).await;
        lab.advance(LONGEST_WAIT);
        pass_time_until(|| processed(later)).await;
        let statuses = [slow, beside, later].map(|job| get_status(&lab.server, job));
        drop(store);
        context.shutdown.cancel();
        statuses
    };
    tokio::time::pause();
    let (settled, statuses) =
        futures::future::join(settle_until_shutdown(&discard(), context), watching).await;
    tokio::time::resume();

    settled.expect("the server goes on");
    assert_eq!(
        statuses,
        [
            JobStatus::Running,
            JobStatus::Processed,
            JobStatus::Processed
        ]
    );
}

/// The server's task works on 2 jobs at the same time and begins the next one once it is done with one
/// of them.
///
/// Kills: the outputs of every job in progress in memory at once.
#[tokio::test]
async fn the_servers_task_works_on_2_jobs_at_once() {
    let lab = Lab::new("profile-task-many").await;
    let mut jobs = Vec::new();
    let mut stores = Vec::new();
    for value in [1.0, 2.0, 3.0] {
        let (job, execution) = lab.job_with_its_profile_left(value).await;
        jobs.push(job);
        stores.push((job, lab.slow_down_reads(execution)));
    }
    lab.advance(LONGEST_WAIT);

    let context = lab.server.context();
    let in_hand = || -> Vec<JobUuid> {
        let tried = |job: &JobUuid| lab.processing_tries(*job) == 1;
        jobs.iter().copied().filter(tried).collect()
    };
    let watching = async {
        pass_time_until(|| in_hand().len() == 2).await;
        // Time for more looks.
        pass_time(16).await;
        let first = in_hand();
        let (done, waiting): (Vec<_>, Vec<_>) = stores
            .into_iter()
            .partition(|(job, _)| Some(job) == first.first());
        drop(done);
        pass_time_until(|| in_hand().len() == 2 && in_hand() != first).await;
        let second = in_hand();
        drop(waiting);
        context.shutdown.cancel();
        (first, second)
    };
    tokio::time::pause();
    let (settled, (first, second)) =
        futures::future::join(settle_until_shutdown(&discard(), context), watching).await;
    tokio::time::resume();

    settled.expect("the server goes on");
    assert_eq!(first.len(), 2);
    assert_eq!(second.len(), 2);
    assert_ne!(first, second);
}

/// A stop of the server waits 3 seconds for the jobs whose outputs the store is slow to give, begins no
/// other, and leaves each to the next start with its tries as they were.
///
/// Kills: a stop that waits as long as the store takes, so the platform kills the server, one that
/// waits for each job in turn, and one that counts as a try that never returned.
#[tokio::test]
async fn a_stop_waits_only_so_long_for_slow_jobs() {
    let lab = Lab::new("profile-task-slow-stop").await;
    let mut jobs = Vec::new();
    let mut stores = Vec::new();
    for value in [1.0, 2.0, 3.0] {
        let (job, execution) = lab.job_with_its_profile_left(value).await;
        lab.set_processing_tries(job, 1);
        jobs.push(job);
        stores.push(lab.slow_down_reads(execution));
    }
    lab.advance(LONGEST_WAIT);

    let context = lab.server.context();
    let tries = || -> i32 { jobs.iter().map(|job| lab.processing_tries(*job)).sum() };
    let ended = std::cell::Cell::new(false);
    let settling = async {
        let settled = settle_until_shutdown(&discard(), context).await;
        ended.set(true);
        settled
    };
    let stopping = async {
        pass_time_until(|| tries() == 5).await;
        context.shutdown.cancel();
        let stopped = tokio::time::Instant::now();
        pass_time_until(|| ended.get()).await;
        let waited = stopped.elapsed();
        drop(stores);
        waited
    };
    tokio::time::pause();
    let (settled, waited) = futures::future::join(settling, stopping).await;
    tokio::time::resume();

    settled.expect("the server goes on");
    assert!((3..=4).contains(&waited.as_secs()), "{waited:?}");
    for job in &jobs {
        assert_eq!(get_status(&lab.server, *job), JobStatus::Running);
        assert_eq!(lab.processing_tries(*job), 1);
    }
}

/// Let the paused clock run in steps of 1 second until `done`.
async fn pass_time_until(done: impl Fn() -> bool) {
    let mut secs = 0;
    while !done() {
        assert!(secs < 1000, "not done after {secs} seconds");
        secs += 1;
        pass_time(1).await;
    }
}

/// Let the paused clock run for so many seconds. A wait for a thread that reads or parses keeps the
/// clock from running on its own, and in each second that thread has some real time.
#[expect(clippy::expect_used, reason = "test helper")]
async fn pass_time(secs: u32) {
    for _ in 0..secs {
        tokio::task::spawn_blocking(|| std::thread::sleep(std::time::Duration::from_millis(5)))
            .await
            .expect("the sleep ends");
        tokio::time::advance(std::time::Duration::from_secs(1)).await;
    }
}

/// With `allow_failure`, the profile is taken as long as 1 iteration did not fail. Without it, the
/// failed iteration fails the job, which takes none and gives no reason.
///
/// Kills: a profile of a job with nothing measured, and one skipped for a single gap.
#[tokio::test]
async fn a_profile_needs_1_iteration_that_did_not_fail() {
    let lab = Lab::new("profile-gaps").await;
    let mut runner = profiler(&lab, "Runner").await;

    let some = lab.job(Job::plus().iterations(2).allow_failure().profile(true));
    let execution = runner.claim().await;
    runner.running().await;
    runner.finish(execution.uuid, vec![exit(1)]).await;
    runner.measure(&[2.0]).await;
    let profile = runner.claim().await;
    assert_eq!(profile.take_profile, Some(true));
    runner.run(profile.uuid, 9.0).await;
    assert_eq!(get_status(&lab.server, some), JobStatus::Processed);
    assert_eq!(lab.stored(some), vec![(1, 2.0)]);

    let all = lab.job(Job::plus().iterations(2).allow_failure().profile(true));
    for _ in 0..2 {
        let execution = runner.claim().await;
        runner.running().await;
        runner.finish(execution.uuid, vec![exit(1)]).await;
    }
    lab.assert_measured(
        all,
        &[],
        Some(MissingProfileReason::IterationsFailed.into()),
    )
    .await;

    let fails = lab.job(Job::plus().profile(true));
    let execution = runner.claim().await;
    runner.running().await;
    runner
        .end(execution.uuid, Finish::Failed("exited with 1"))
        .await;
    assert_eq!(get_status(&lab.server, fails), JobStatus::Failed);
    assert_eq!(lab.missing(fails).await, None);
    assert!(runner.poll().await.is_none(), "nothing more to send");
}

/// A job of an unclaimed project keeps its counts, runs no profile, and says how to claim it.
///
/// Kills: an execution for a profile that no upload could store, and a reason that says twice that the
/// project is not claimed.
#[tokio::test]
async fn an_unclaimed_project_gets_its_counts_and_no_profile() {
    let lab = Lab::new("profile-unclaimed").await;
    lab.unclaim();
    let job = lab.job(Job::unclaimed().profile(true));
    let mut runner = profiler(&lab, "Runner").await;
    let execution = runner.claim().await;
    runner.running().await;
    let mut counted = bmf(1.0);
    counted.counters = Some(vec![counter(30)]);
    runner.finish(execution.uuid, vec![counted]).await;

    assert_eq!(get_status(&lab.server, job), JobStatus::Processed);
    let mut stored = lab.stored(job);
    stored.sort_by(|a, b| a.partial_cmp(b).expect("no stored value is NaN"));
    assert_eq!(stored, vec![(0, 1.0), (0, 30.0)]);
    let missing = lab
        .output(job)
        .await
        .and_then(|output| output.missing_profile)
        .expect("a reason");
    assert_eq!(missing.reason, MissingProfileReason::Unclaimed);
    let said = missing.to_string();
    let (why, link) = said.split_once("/auth/signup?claim=").expect("a link");
    assert_eq!(
        why.split("http").next(),
        Some("the project is not claimed: Claim the project: "),
        "{said}"
    );
    assert!(link.parse::<OrganizationUuid>().is_ok(), "{said}");
    assert!(runner.poll().await.is_none(), "no profile is taken");
}

/// A project that is claimed after the submit keeps the reason of its job, which says no more how to
/// claim it.
///
/// Kills: a link to claim a project that has an owner.
#[tokio::test]
async fn a_project_claimed_since_is_not_told_to_claim() {
    let lab = Lab::new("profile-claimed").await;
    lab.unclaim();
    let job = lab.job(Job::unclaimed().profile(true));
    let mut runner = profiler(&lab, "Runner").await;
    let execution = runner.claim().await;
    lab.claim_project();
    runner.running().await;
    runner.finish(execution.uuid, vec![bmf(1.0)]).await;

    lab.assert_measured(
        job,
        &[1.0],
        Some(JsonMissingProfile {
            reason: MissingProfileReason::Unclaimed,
            error: None,
        }),
    )
    .await;
}

/// A job canceled while its profile runs stays canceled: its measured results are not processed, as
/// for any canceled job, and its runner is told to stop.
///
/// Kills: a cancel that the profile's end turns into a processed job.
#[tokio::test]
async fn a_canceled_job_stays_canceled() {
    let lab = Lab::new("profile-cancel").await;
    let job = lab.job(Job::plus().profile(true));
    let mut runner = profiler(&lab, "Runner").await;
    runner.measure(&[1.0]).await;
    let profile = runner.claim().await;
    runner.running().await;

    set_job_status(&lab.server, job, JobStatus::Canceled);
    let answer = runner.send(RunnerMessage::Heartbeat).await;
    assert!(matches!(answer, ServerMessage::Cancel), "{answer:?}");
    runner
        .resend(RunnerMessage::Canceled { job: profile.uuid })
        .await;
    lab.settle().await;

    assert_eq!(get_status(&lab.server, job), JobStatus::Canceled);
    assert_eq!(lab.stored(job), Vec::new());
}

/// The report spans the iterations alone, and the job is billed for the profile too.
///
/// Kills: a report that ends with the profile, and a profile that is not billed.
#[tokio::test]
async fn the_profile_is_billed_and_does_not_move_the_report() {
    let lab = Lab::new("profile-clock").await;
    let job = lab.job(Job::plus().profile(true));
    let mut runner = profiler(&lab, "Runner").await;
    let start = lab.time.load(Ordering::Relaxed);
    runner.running_for(&lab, 40, 1.0).await;
    lab.advance(7);
    runner.running_for(&lab, 50, 9.0).await;

    assert_eq!(get_status(&lab.server, job), JobStatus::Processed);
    let report = lab.report(job).await;
    assert_eq!(report.start_time.timestamp(), start);
    assert_eq!(report.end_time.timestamp(), start + 40);
    assert_eq!(lab.job_duration(job), Some(90));
    assert_eq!(lab.billed_minutes(job), Some(2));
}

/// A server restart before the profile is sent, while it runs, and between its end and the job's
/// keeps the job's 1 outcome, with the profile taken once.
///
/// Kills: a restart that completes the job without its profile, sends it twice, or leaves the job
/// in progress.
#[tokio::test]
async fn a_restart_at_each_step_keeps_the_results_and_takes_1_profile() {
    let lab = Lab::new("profile-restart").await;
    let job = lab.job(Job::plus().profile(true));
    insert_pending_callback(&lab.server, job);
    let mut runner = profiler(&lab, "Runner").await;
    runner.measure(&[1.0]).await;

    runner.disconnect().await;
    let lab = lab.reboot().await;
    assert_eq!(get_status(&lab.server, job), JobStatus::Running, "it waits");
    let mut runner = runner.reconnect(&lab).await;
    let profile = runner.claim().await;
    assert_eq!(profile.take_profile, Some(true));
    runner.running().await;

    runner.disconnect().await;
    let lab = lab.reboot().await;
    assert_eq!(get_status(&lab.server, job), JobStatus::Running, "it runs");
    let mut runner = runner.reconnect(&lab).await;
    // The execution gets its result, and the server stops before the job gets its outcome.
    lab.fail_job_status_changes(true);
    runner
        .send_only(RunnerMessage::Failed {
            job: profile.uuid,
            results: Vec::new(),
            error: "exited with 1".to_owned(),
            error_code: None,
        })
        .await;
    runner.closed().await;
    lab.fail_job_status_changes(false);
    assert_eq!(get_status(&lab.server, job), JobStatus::Running);
    assert_eq!(lab.executions(job).len(), 2);

    let lab = lab.reboot().await;
    lab.assert_measured(
        job,
        &[1.0],
        Some(JsonMissingProfile {
            reason: MissingProfileReason::ExecutionFailed,
            error: Some("exited with 1".to_owned()),
        }),
    )
    .await;
    assert_one_callback(&lab.server, job, "processed").await;
    let mut runner = runner.reconnect(&lab).await;
    assert!(runner.poll().await.is_none(), "it is not taken again");
}

/// A restart after the wait ended completes the job at startup, with its reason.
#[tokio::test]
async fn a_restart_after_the_wait_completes_the_job() {
    let lab = Lab::new("profile-restart-wait").await;
    let job = lab.job(Job::plus().profile(true));
    let mut runner = profiler(&lab, "Runner").await;
    runner.measure(&[1.0]).await;
    runner.disconnect().await;
    lab.advance(LONGEST_WAIT);
    let lab = lab.reboot().await;

    lab.assert_measured(job, &[1.0], Some(MissingProfileReason::NoRunner.into()))
        .await;
}

/// A job whose output is lost before it was processed is rebuilt from its iterations alone, with the
/// reason its profile is missing.
///
/// Kills: a rebuild that counts the profile's run as an iteration, or forgets the reason.
#[tokio::test]
async fn a_rebuilt_output_leaves_the_profile_out() {
    let lab = Lab::new("profile-rebuild").await;
    let job = lab.job(Job::plus().profile(true));
    let mut runner = profiler(&lab, "Runner").await;
    runner.measure(&[1.0]).await;
    let profile = runner.claim().await;
    runner.running().await;
    runner
        .end(profile.uuid, Finish::Failed("exited with 1"))
        .await;
    set_job_status(&lab.server, job, JobStatus::Completed);
    diesel::delete(
        schema::job_duration_by_report::table
            .filter(schema::job_duration_by_report::report_id.eq(lab.job_report(job))),
    )
    .execute(&mut lab.server.db_conn())
    .expect("Failed to unmake the report whole");
    lab.remove_stored(JOB_OUTPUTS);
    lab.restart().await;

    lab.assert_measured(
        job,
        &[1.0],
        Some(JsonMissingProfile {
            reason: MissingProfileReason::ExecutionFailed,
            error: Some("exited with 1".to_owned()),
        }),
    )
    .await;
}

/// A store that lost what the profile's run left never costs the job its results.
///
/// Kills: a job that fails because its profile's output cannot be read.
#[tokio::test]
async fn a_lost_profile_output_keeps_the_results() {
    let lab = Lab::new("profile-output-lost").await;
    let job = lab.job(Job::plus().profile(true));
    let mut runner = profiler(&lab, "Runner").await;
    runner.measure(&[1.0]).await;
    let measured = lab.stored_files(EXECUTION_OUTPUTS);
    let profile = runner.claim().await;
    runner.running().await;
    lab.fail_job_status_changes(true);
    runner
        .send_only(RunnerMessage::Failed {
            job: profile.uuid,
            results: Vec::new(),
            error: "exited with 1".to_owned(),
            error_code: None,
        })
        .await;
    runner.closed().await;
    lab.fail_job_status_changes(false);
    for file in lab.stored_files(EXECUTION_OUTPUTS) {
        if !measured.contains(&file) {
            std::fs::write(file, b"not json").expect("Failed to corrupt the profile's output");
        }
    }
    // The output the server assembled before it stopped, which holds the reason.
    lab.remove_stored(JOB_OUTPUTS);
    lab.restart().await;

    lab.assert_measured(job, &[1.0], Some(ended_with_no_result()))
        .await;
}

/// A restart in the middle of the profile's upload keeps it: the upload goes on, and its row is
/// written once.
#[tokio::test]
async fn a_restart_during_the_profiles_upload_keeps_it() {
    let lab = Lab::new("profile-upload").await;
    let job = lab.job(Job::plus().profile(true));
    let mut runner = profiler(&lab, "Runner").await;
    runner.measure(&[1.0]).await;
    let profile = runner.claim().await;
    runner.running().await;
    let (token, report) = token_of(&profile);
    let data = b"before after";
    let (status, body) = lab.start(&token, report, 1, PROFILE, data.len()).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let upload = parse::<JsonArtifactUpload>(&body).upload;
    let (first, rest) = data.split_at(7);
    let (status, body) = lab.patch(&token, report, upload, 0, first).await;
    assert_eq!(status, StatusCode::OK, "{body}");

    runner.disconnect().await;
    let lab = lab.reboot().await;
    let (status, body) = lab.patch(&token, report, upload, 7, rest).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    for _ in 0..2 {
        let (status, body) = lab.finish(&token, report, upload, data).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        assert_eq!(parse::<JsonArtifact>(&body).profile, Some(true));
    }
    let mut runner = runner.reconnect(&lab).await;
    runner
        .resend(RunnerMessage::Completed {
            job: profile.uuid,
            results: vec![exit(3)],
        })
        .await;

    lab.assert_measured(job, &[1.0], None).await;
    assert_eq!(lab.artifacts(job).await.len(), 1);
    assert_eq!(lab.read_output(job).await.profile_exit_code, Some(3));
}

/// A server that stops once it has what the profile's run left, but before the job has its outcome,
/// gives the job the same output after its restart.
///
/// Kills: an exit code that only the server that heard it knows.
#[tokio::test]
async fn a_restart_before_the_outcome_keeps_the_exit_code() {
    let lab = Lab::new("profile-exit-restart").await;
    let job = lab.job(Job::plus().profile(true));
    let mut runner = profiler(&lab, "Runner").await;
    runner.measure(&[1.0]).await;
    let profile = runner.claim().await;
    runner.running().await;
    let (status, body) = lab.upload(&profile, PROFILE, b"samples").await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    lab.fail_job_status_changes(true);
    runner
        .send_only(RunnerMessage::Completed {
            job: profile.uuid,
            results: vec![exit(3)],
        })
        .await;
    runner.closed().await;
    lab.fail_job_status_changes(false);
    lab.remove_stored(JOB_OUTPUTS);
    lab.restart().await;

    lab.assert_measured(job, &[1.0], None).await;
    assert_eq!(lab.read_output(job).await.profile_exit_code, Some(3));
}

/// The token of the profile's execution uploads the profile under its own number and nothing else,
/// and no iteration's token uploads one: neither under its own number, unless the job declared the
/// path, nor under the profile's.
///
/// Kills: a token that takes any path, and an iteration that forges the profile.
#[tokio::test]
async fn only_the_profiles_token_uploads_the_profile() {
    let lab = Lab::new("profile-token").await;
    let job = lab.job(Job::plus().profile(true));
    declare_artifacts(&lab, job, &["a.bin"]);
    let mut runner = profiler(&lab, "Runner").await;
    let execution = runner.claim().await;
    runner.running().await;
    let (token, report) = token_of(&execution);
    for iteration in [0, 1] {
        let (status, body) = lab.start(&token, report, iteration, PROFILE, 1).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "at {iteration}: {body}");
    }
    runner.complete(execution.uuid, 1.0).await;

    let profile = runner.claim().await;
    runner.running().await;
    let (token, report) = token_of(&profile);
    for (iteration, path) in [(1, "a.bin"), (1, "other.pprof"), (0, PROFILE), (2, PROFILE)] {
        let (status, body) = lab.start(&token, report, iteration, path, 1).await;
        assert_eq!(
            status,
            StatusCode::FORBIDDEN,
            "{path} at {iteration}: {body}"
        );
    }
    let (status, body) = lab.start(&token, report, 1, PROFILE, 1).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
}

/// Only the profile that Bencher took is marked as one: not a user's upload of the same path, also
/// under the profile's own number, and not a file of that path that the job declared and an
/// iteration left.
///
/// Kills: a mark that follows the path or the iteration that the uploader sends.
#[tokio::test]
async fn no_upload_but_the_profile_is_marked_as_one() {
    let lab = Lab::new("profile-forged").await;
    let job = lab.job(Job::plus().profile(true));
    declare_artifacts(&lab, job, &[PROFILE]);
    let mut runner = profiler(&lab, "Runner").await;
    let execution = runner.claim().await;
    runner.running().await;
    let (token, report) = token_of(&execution);
    for (who, token, iteration) in [
        ("an iteration", token.as_str(), 0),
        ("a user", lab.admin.token.as_ref(), 0),
        (
            "a user at the profile's number",
            lab.admin.token.as_ref(),
            1,
        ),
    ] {
        let (status, body) = lab
            .store(token, report, iteration, PROFILE, who.as_bytes())
            .await;
        assert_eq!(status, StatusCode::CREATED, "{who}: {body}");
        assert_eq!(parse::<JsonArtifact>(&body).profile, None, "{who}");
    }
    runner.complete(execution.uuid, 1.0).await;
    let profile = runner.claim().await;
    runner.running().await;
    let (status, body) = lab.upload(&profile, PROFILE, b"samples").await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    runner.finish(profile.uuid, vec![bmf(9.0)]).await;

    let artifacts = lab.artifacts(job).await;
    let marked: Vec<_> = artifacts
        .iter()
        .map(|artifact| (artifact.iteration.0, artifact.profile))
        .collect();
    assert_eq!(
        marked,
        [(0, None), (0, None), (1, None), (1, Some(true))],
        "in the order of their iterations and uploads"
    );
    let console: serde_json::Value = lab.console_report(job).await;
    let marked = console["artifacts"]
        .as_array()
        .expect("the console's artifacts")
        .iter()
        .filter(|artifact| artifact["profile"] == true)
        .count();
    assert_eq!(marked, 1, "{console}");
}

/// The plan's limit on the artifacts of 1 run holds for the profile.
#[tokio::test]
async fn the_limit_per_run_counts_the_profile() {
    let limit = ArtifactLimit {
        per_run: 10,
        total: 1000,
    };
    let lab = Lab::with_artifact_limits(
        "profile-limit",
        ArtifactLimits {
            free: limit,
            pro: limit,
        },
    )
    .await;
    let job = lab.job(Job::plus().profile(true));
    declare_artifacts(&lab, job, &["a.bin"]);
    let mut runner = profiler(&lab, "Runner").await;
    let execution = runner.claim().await;
    runner.running().await;
    let (status, body) = lab.upload(&execution, "a.bin", b"first!").await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    runner.complete(execution.uuid, 1.0).await;
    let profile = runner.claim().await;
    runner.running().await;
    let (status, body) = lab.upload(&profile, PROFILE, b"second").await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE, "{body}");
}

/// A job an older server sent whole has no execution for a profile, whatever its config says.
#[tokio::test]
async fn a_job_sent_whole_takes_no_profile() {
    let lab = Lab::new("profile-whole").await;
    let job = lab.job(Job::plus().profile(true));
    let mut runner = profiler(&lab, "Runner").await;
    set_job_status(&lab.server, job, JobStatus::Running);
    set_job_runner_id(&lab.server, job, runner.id);
    insert_whole_job_execution(&lab.server, job);
    runner
        .resend(RunnerMessage::Completed {
            job,
            results: vec![bmf(1.0)],
        })
        .await;

    lab.assert_measured(job, &[1.0], None).await;
    assert!(runner.poll().await.is_none(), "nothing more to send");
}

/// What a script does with 1 execution.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Turn {
    Clean,
    /// A run that exited with 1.
    Exits,
    /// A run with no result.
    Empty,
    /// Output Bencher cannot read.
    Unreadable,
    /// The runner's own `Failed`.
    Fails,
    /// An unasked `Canceled` of the runner.
    Cancels,
    /// A heartbeat past the deadline.
    Overruns,
    /// A runner lost until after the deadline.
    Lost,
    /// No runner takes it.
    NotTaken,
}

/// A turn, and whether the server restarts before it, and while it runs.
type Scripted = (Turn, bool, bool);

#[hegel::composite]
fn scripted(tc: &TestCase, turns: Vec<Turn>) -> Scripted {
    (
        tc.draw_named("turn", gs::sampled_from(turns)),
        tc.draw_named("restart_before", gs::booleans()),
        tc.draw_named("restart_during", gs::booleans()),
    )
}

/// For any order of results, failures, timeouts, and restarts, a job with a profile has the
/// outcome, the stored values, the output, and the report's times of the same job without one.
#[hegel::standalone_function]
#[hegel::explicit_test_case(allow_failure = false, iterations = vec![(Turn::Clean, false, false)], profile = (Turn::Fails, false, false), used = 10i64)]
#[hegel::explicit_test_case(allow_failure = true, iterations = vec![(Turn::Exits, false, false), (Turn::Clean, true, true)], profile = (Turn::Overruns, true, true), used = 10i64)]
#[hegel::explicit_test_case(allow_failure = false, iterations = vec![(Turn::Clean, false, false)], profile = (Turn::Lost, false, true), used = 50i64)]
#[hegel::explicit_test_case(allow_failure = false, iterations = vec![(Turn::Clean, false, false)], profile = (Turn::NotTaken, true, false), used = 99i64)]
#[hegel::explicit_test_case(allow_failure = false, iterations = vec![(Turn::Clean, false, false)], profile = (Turn::Clean, false, false), used = 100i64)]
// The last iteration starts with 1 second left.
#[hegel::explicit_test_case(allow_failure = false, iterations = vec![(Turn::Clean, false, false), (Turn::Clean, false, false)], profile = (Turn::Clean, false, false), used = 99i64)]
fn a_profile_changes_no_result(
    tc: TestCase,
    runtime: &tokio::runtime::Runtime,
    lab: &Lab,
    case: &mut u32,
) {
    let measured = vec![
        Turn::Clean,
        Turn::Clean,
        Turn::Clean,
        Turn::Exits,
        Turn::Empty,
        Turn::Unreadable,
        Turn::Fails,
        Turn::Cancels,
        Turn::Overruns,
    ];
    let allow_failure = tc.draw(gs::booleans());
    let iterations = tc.draw(gs::vecs(scripted(measured)).min_size(1).max_size(3));
    let profile = tc.draw(scripted(vec![
        Turn::Clean,
        Turn::Exits,
        Turn::Empty,
        Turn::Unreadable,
        Turn::Fails,
        Turn::Cancels,
        Turn::Overruns,
        Turn::Lost,
        Turn::NotTaken,
    ]));
    let used = tc.draw(gs::integers::<i64>().min_value(0).max_value(100));
    *case += 1;
    let case = *case;
    runtime.block_on(async {
        let mut outcomes = Vec::new();
        for flag in [false, true] {
            let mut job = Job::plus()
                .iterations(iterations.iter().map(|_| 1).sum())
                .timeout(100)
                .profile(flag);
            job.allow_failure = allow_failure;
            let name = format!("Runner {case} {flag}");
            let job = lab.job(job);
            lab.play(job, &name, &iterations, flag.then_some(profile), used)
                .await;
            outcomes.push(lab.outcome(job).await);
        }
        assert_eq!(
            outcomes.first(),
            outcomes.get(1),
            "{iterations:?} then {profile:?}, {used}s each, allow_failure: {allow_failure}"
        );
    });
}

#[test]
fn property_a_profile_changes_no_result() {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("Failed to build the runtime");
    let lab = runtime.block_on(Lab::without_heartbeat_timeout("profile-property"));
    a_profile_changes_no_result(&runtime, &lab, &mut 0);
}

/// How a server and the runner of the execution in flight lose each other.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Loss {
    /// The server stops, and starts again later.
    Outage,
    /// The runner's channel breaks.
    Disconnect,
    /// The runner sends nothing on a channel that stays open.
    Silence,
}

/// Whether a job asks for a profile, and whether its runner is lost with it.
const LOST_JOBS: [(bool, bool); 3] = [(false, false), (true, false), (true, true)];

/// The lab and the runner of [`only_silence_past_the_deadline_costs_a_result`], with the runtime that
/// holds them.
struct Lossy {
    runtime: tokio::runtime::Runtime,
    lab: Lab,
    runner: FakeRunner,
}

impl Lossy {
    #[expect(clippy::expect_used, reason = "test helper")]
    fn new() -> Self {
        // 1 thread, since only its clock can be paused.
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("Failed to build the runtime");
        let (lab, runner) = runtime.block_on(async {
            let lab = Lab::new("loss-property").await;
            let runner = profiler(&lab, "Runner").await;
            (lab, runner)
        });
        Self {
            runtime,
            lab,
            runner,
        }
    }
}

/// Whatever parts a server from the runner of an execution, and for however long, the server takes
/// the execution's result until the heartbeat timeout after the loss, or after the start that ends
/// an outage, and past that until the execution's budget and the grace period run out. Its look at
/// its jobs, here each second, changes none of it, with or without a profile, and what the job
/// already measured is never lost to its profile.
#[hegel::standalone_function]
// The iteration ended while the server was down for longer than all the time it had.
#[hegel::explicit_test_case(loss = Loss::Outage, down = 300i64, back = 5i64, heartbeat = 90i64, grace = 60i64, timeout = 60i32, used = 10i64, earlier = false, jobs = LOST_JOBS.to_vec())]
#[hegel::explicit_test_case(loss = Loss::Outage, down = 300i64, back = 5i64, heartbeat = 5i64, grace = 60i64, timeout = 60i32, used = 10i64, earlier = true, jobs = LOST_JOBS.to_vec())]
// Its time runs out just before the runner is back, and just after.
#[hegel::explicit_test_case(loss = Loss::Outage, down = 20i64, back = 30i64, heartbeat = 5i64, grace = 10i64, timeout = 50i32, used = 10i64, earlier = false, jobs = LOST_JOBS.to_vec())]
#[hegel::explicit_test_case(loss = Loss::Outage, down = 20i64, back = 31i64, heartbeat = 5i64, grace = 10i64, timeout = 50i32, used = 10i64, earlier = false, jobs = LOST_JOBS.to_vec())]
// Its time runs out on a channel that is still open.
#[hegel::explicit_test_case(loss = Loss::Silence, down = 0i64, back = 39i64, heartbeat = 40i64, grace = 0i64, timeout = 30i32, used = 10i64, earlier = false, jobs = LOST_JOBS.to_vec())]
#[hegel::explicit_test_case(loss = Loss::Disconnect, down = 0i64, back = 39i64, heartbeat = 40i64, grace = 0i64, timeout = 30i32, used = 10i64, earlier = true, jobs = LOST_JOBS.to_vec())]
// Its runner is back once the heartbeat timeout closed the silent channel, within the grace period,
// and past it. The second closes in the first second past, before the server's look ends a profile.
#[hegel::explicit_test_case(loss = Loss::Silence, down = 0i64, back = 5i64, heartbeat = 4i64, grace = 5i64, timeout = 30i32, used = 60i64, earlier = false, jobs = LOST_JOBS.to_vec())]
#[hegel::explicit_test_case(loss = Loss::Silence, down = 0i64, back = 6i64, heartbeat = 6i64, grace = 5i64, timeout = 30i32, used = 60i64, earlier = true, jobs = LOST_JOBS.to_vec())]
fn only_silence_past_the_deadline_costs_a_result(tc: TestCase, lossy: &mut Option<Lossy>) {
    let loss = tc.draw(gs::sampled_from(vec![
        Loss::Outage,
        Loss::Disconnect,
        Loss::Silence,
    ]));
    let down = tc.draw(gs::integers::<i64>().min_value(0).max_value(300));
    let back = tc.draw(gs::integers::<i64>().min_value(1).max_value(90));
    let heartbeat = tc.draw(gs::integers::<i64>().min_value(1).max_value(60));
    let grace = tc.draw(gs::integers::<i64>().min_value(0).max_value(60));
    let timeout = tc.draw(gs::integers::<i32>().min_value(20).max_value(60));
    let used = tc.draw(gs::integers::<i64>().min_value(0).max_value(60));
    let earlier = tc.draw(gs::booleans());
    // 1 job, since each may start a server.
    let jobs = tc.draw(gs::sampled_from(LOST_JOBS.map(|job| vec![job]).to_vec()));
    // A case that fails leaves nothing behind.
    let Lossy {
        runtime,
        mut lab,
        mut runner,
    } = lossy.take().unwrap_or_else(Lossy::new);
    lab.heartbeat_timeout = Some(secs(heartbeat));
    lab.grace_period = Some(secs(grace));
    let (lab, runner) = runtime.block_on(async {
        // A paused clock goes to its next timer while all wait for a reply, but not while a
        // blocking task runs.
        let (release, held) = oneshot::channel::<()>();
        let hold = tokio::task::spawn_blocking(move || held.blocking_recv());
        lab = Box::pin(lab.stop_and_start()).await;
        tokio::time::pause();

        for (profile, with_profile) in jobs {
            runner = runner.reconnect(&lab).await;
            let iterations = 1 + u32::from(earlier);
            let job = lab.job(
                Job::plus()
                    .iterations(iterations)
                    .timeout(timeout)
                    .profile(profile),
            );
            let recorded = if with_profile { iterations } else { iterations - 1 };
            for _ in 0..recorded {
                runner.running_for(&lab, 3, 1.0).await;
            }
            let execution = runner.claim().await;
            let budget = i64::from(u32::from(execution.timeout));
            let used = used.min(budget);
            runner.running().await;
            lab.advance(used);
            let answer = runner.send(RunnerMessage::Heartbeat).await;
            assert!(matches!(answer, ServerMessage::Ack { .. }), "{answer:?}");

            let mut elapsed = used + back;
            match loss {
                Loss::Outage => {
                    tokio::time::resume();
                    lab = Box::pin(lab.stop_and_start()).await;
                    tokio::time::pause();
                    lab.advance(down);
                    lab.restart().await;
                    elapsed += down;
                },
                Loss::Disconnect => runner.hang_up().await,
                Loss::Silence => {},
            }
            lab.pass(back).await;
            let closed = back >= heartbeat;
            if loss == Loss::Silence && closed {
                // The server closes the channel once it has processed what the job measured.
                runner.closed_by_now().await;
            }
            if loss != Loss::Silence || closed {
                runner = runner.reconnect(&lab).await;
            }
            runner
                .resend(RunnerMessage::Completed {
                    job: execution.uuid,
                    results: vec![bmf(1.0)],
                })
                .await;
            if profile {
                lab.advance(LONGEST_WAIT);
                lab.settle().await;
            }

            let taken = back < heartbeat || elapsed <= budget + grace;
            let expected = if taken || with_profile {
                (JobStatus::Processed, (0..).zip(vec![1.0; iterations as usize]).collect())
            } else {
                (JobStatus::Canceled, Vec::new())
            };
            assert_eq!(
                (get_status(&lab.server, job), lab.stored(job)),
                expected,
                "{loss:?}, profile: {profile}, lost with it: {with_profile}, {elapsed}s of {budget}s"
            );
        }

        tokio::time::resume();
        drop(release);
        assert!(hold.await.is_ok(), "the blocking task ends with the case");
        (lab, runner)
    });
    *lossy = Some(Lossy {
        runtime,
        lab,
        runner,
    });
}

#[test]
fn property_only_silence_past_the_deadline_costs_a_result() {
    only_silence_past_the_deadline_costs_a_result(&mut None);
}

#[expect(clippy::expect_used, reason = "test helper")]
fn secs(secs: i64) -> std::time::Duration {
    std::time::Duration::from_secs(secs.try_into().expect("A negative duration"))
}

/// How a runner ends an execution.
enum Finish {
    Completed(Vec<JsonIterationOutput>),
    Failed(&'static str),
    Canceled,
}

/// Of a profile that its runner neither uploaded nor said it could not.
fn not_uploaded() -> JsonMissingProfile {
    JsonMissingProfile {
        reason: MissingProfileReason::UploadFailed,
        error: Some("The runner did not upload the file.".to_owned()),
    }
}

fn ended_with_no_result() -> JsonMissingProfile {
    JsonMissingProfile {
        reason: MissingProfileReason::ExecutionFailed,
        error: Some("It ended with no result".to_owned()),
    }
}

/// A canary build of `version`, which is sent no update, since it names no checksum.
fn canary(version: &str) -> JsonRunnerMetadata {
    JsonRunnerMetadata {
        version: version.to_owned(),
        channel: Some(UpdateChannel::Canary),
        ..runner_metadata()
    }
}

/// A runner of the server's own build, which takes profiles.
pub(super) async fn profiler(lab: &Lab, name: &str) -> FakeRunner {
    let mut runner = lab.runner(name).await;
    runner.metadata = Some(canary(bencher_json::BENCHER_API_VERSION));
    runner
}

/// Declare the job's artifacts, as its submit does.
#[expect(clippy::expect_used, reason = "test helper")]
pub(super) fn declare_artifacts(lab: &Lab, job: JobUuid, paths: &[&str]) {
    diesel::sql_query(
        "UPDATE job SET config = json_set(config, '$.artifact_paths', json(?)) WHERE uuid = ?",
    )
    .bind::<diesel::sql_types::Text, _>(serde_json::json!(paths).to_string())
    .bind::<diesel::sql_types::Text, _>(job.to_string())
    .execute(&mut lab.server.db_conn())
    .expect("Failed to declare the artifacts");
}

#[expect(clippy::expect_used, reason = "test helper")]
fn uploads(claimed: &JsonClaimedJob) -> &JsonClaimedArtifacts {
    claimed.artifacts.as_ref().expect("The execution uploads")
}

pub(super) fn token_of(claimed: &JsonClaimedJob) -> (String, ReportUuid) {
    let uploads = uploads(claimed);
    (uploads.token.as_ref().to_owned(), uploads.report)
}

#[expect(clippy::expect_used, reason = "test helper")]
pub(super) fn parse<T: serde::de::DeserializeOwned>(body: &str) -> T {
    serde_json::from_str(body).expect("Failed to parse")
}

#[expect(
    clippy::multiple_inherent_impl,
    reason = "each file of the lab's tests adds its own helpers"
)]
impl FakeRunner {
    /// Claim and run 1 execution for each value.
    async fn measure(&mut self, values: &[f64]) {
        for value in values {
            let execution = self.claim().await;
            self.run(execution.uuid, *value).await;
        }
    }

    /// Claim an execution, run it for `secs`, and complete it.
    async fn running_for(&mut self, lab: &Lab, secs: i64, value: f64) {
        let execution = self.claim().await;
        self.running().await;
        lab.advance(secs);
        self.complete(execution.uuid, value).await;
    }

    /// Close the channel, and wait until the server has left it.
    async fn hang_up(&mut self) {
        self.disconnect().await;
        while let Some(Ok(_)) = self.ws.next().await {}
    }

    /// Wait, up to 10 seconds of the wall clock, until the server closes the channel with no more
    /// time on its timers, which are paused.
    async fn closed_by_now(&mut self) {
        let start = std::time::Instant::now();
        let next = loop {
            if let Some(next) = self.ws.next().now_or_never() {
                break next;
            }
            assert!(
                start.elapsed() < std::time::Duration::from_secs(10),
                "Expected the channel to close by now"
            );
            tokio::task::yield_now().await;
        };
        assert!(
            matches!(next, None | Some(Ok(Message::Close(_)) | Err(_))),
            "Expected the channel to close by now, got: {next:?}"
        );
    }

    async fn finish(&mut self, execution: JobUuid, results: Vec<JsonIterationOutput>) {
        self.end(execution, Finish::Completed(results)).await;
    }

    async fn end(&mut self, execution: JobUuid, finish: Finish) {
        let job = execution;
        self.resend(match finish {
            Finish::Completed(results) => RunnerMessage::Completed { job, results },
            Finish::Failed(error) => RunnerMessage::Failed {
                job,
                results: Vec::new(),
                error: error.to_owned(),
                error_code: Some(JobErrorCode::ImagePullRefused),
            },
            Finish::Canceled => RunnerMessage::Canceled { job },
        })
        .await;
    }
}

/// What a reader sees of a job's results.
#[derive(Debug, PartialEq)]
struct Outcome {
    status: JobStatus,
    results: StoredResults,
    output: serde_json::Value,
    /// The seconds the report spans.
    span: i64,
}

#[expect(
    clippy::multiple_inherent_impl,
    reason = "each file of the lab's tests adds its own helpers"
)]
impl Lab {
    async fn with_artifact_limits(label: &str, limits: ArtifactLimits) -> Self {
        let time = Arc::new(AtomicI64::new(DateTime::TEST.timestamp()));
        let at_clock_reads = nothing_at_clock_reads();
        let server = TestServer::new_with_options(TestServerOptions {
            artifact_limits: Some(limits),
            ..server_options(&time, &at_clock_reads, None, None, None, false)
        })
        .await;
        Self::on(server, time, at_clock_reads, label).await
    }

    /// The job is `Processed` with 1 value for each iteration, its output holds only them, and
    /// `missing` is why it has no profile.
    async fn assert_measured(
        &self,
        job: JobUuid,
        values: &[f64],
        missing: Option<JsonMissingProfile>,
    ) {
        assert_eq!(
            get_status(&self.server, job),
            JobStatus::Processed,
            "the results stand"
        );
        let expected: Vec<_> = (0..).zip(values.iter().copied()).collect();
        assert_eq!(self.stored(job), expected, "only the iterations are stored");
        let output = self.read_output(job).await;
        assert_eq!(output.error, None, "the job did not fail");
        assert_eq!(
            self.read_job(job).await.error_code,
            None,
            "the job did not fail"
        );
        assert_eq!(output.missing_profile, missing, "why it has no profile");
        if !values.is_empty() {
            assert_eq!(output.results.len(), values.len(), "only the iterations");
        }
    }

    /// The job's output as its reader reads it.
    #[expect(clippy::expect_used, reason = "test helper")]
    async fn read_output(&self, job: JobUuid) -> JsonJobOutput {
        self.read_job(job)
            .await
            .output
            .expect("A job that ran has its output")
    }

    async fn missing(&self, job: JobUuid) -> Option<MissingProfileReason> {
        self.read_output(job)
            .await
            .missing_profile
            .map(|missing| missing.reason)
    }

    #[expect(clippy::expect_used, reason = "test helper")]
    fn report_uuid(&self, job: JobUuid) -> ReportUuid {
        schema::report::table
            .filter(schema::report::id.eq(self.job_report(job)))
            .select(schema::report::uuid)
            .first(&mut self.server.db_conn())
            .expect("Failed to get the job's report")
    }

    async fn report(&self, job: JobUuid) -> JsonReport {
        let (status, body) = self
            .request(
                self.admin.token.as_ref(),
                self.server.client.get(self.server.api_url(&format!(
                    "/v0/projects/{}/reports/{}",
                    self.project_uuid,
                    self.report_uuid(job)
                ))),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        parse(&body)
    }

    async fn console_report(&self, job: JobUuid) -> serde_json::Value {
        let (status, body) = self
            .request(
                self.admin.token.as_ref(),
                self.server.client.get(self.server.api_url(&format!(
                    "/v0/console/projects/{}/reports/{}",
                    self.project_uuid,
                    self.report_uuid(job)
                ))),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        parse(&body)
    }

    pub(super) async fn artifacts(&self, job: JobUuid) -> Vec<JsonArtifact> {
        self.report(job).await.artifacts.unwrap_or_default()
    }

    /// Write the row of a profile that `execution` stored under `iteration`, as a finish that the
    /// job's outcome overtook does.
    #[expect(clippy::expect_used, reason = "test helper")]
    pub(super) fn insert_artifact(&self, job: JobUuid, execution: JobUuid, iteration: i32) {
        let mut conn = self.server.db_conn();
        let execution: i32 = schema::job_execution::table
            .filter(schema::job_execution::uuid.eq(execution))
            .select(schema::job_execution::id)
            .first(&mut conn)
            .expect("Failed to get the execution");
        diesel::insert_into(schema::artifact::table)
            .values((
                schema::artifact::uuid.eq(ArtifactUuid::new()),
                schema::artifact::report_id.eq(self.job_report(job)),
                schema::artifact::job_execution_id.eq(execution),
                schema::artifact::iteration.eq(iteration),
                schema::artifact::path.eq(PROFILE),
                schema::artifact::kind.eq("pprof"),
                schema::artifact::digest.eq(digest(b"samples")),
                schema::artifact::size.eq(7i64),
                schema::artifact::created.eq(DateTime::TEST),
            ))
            .execute(&mut conn)
            .expect("Failed to insert the artifact");
    }

    /// Leave the lab's organization with no member, as an unclaimed one has none.
    #[expect(clippy::expect_used, reason = "test helper")]
    fn unclaim(&self) {
        diesel::delete(
            schema::organization_role::table.filter(
                schema::organization_role::organization_id.eq_any(
                    schema::project::table
                        .filter(schema::project::id.eq(self.project_id))
                        .select(schema::project::organization_id),
                ),
            ),
        )
        .execute(&mut self.server.db_conn())
        .expect("Failed to unclaim the organization");
    }

    /// Have the head of the lab's reports hold their version, as a run does.
    #[expect(clippy::expect_used, reason = "test helper")]
    fn hold_version(&self) {
        diesel::sql_query(
            "INSERT INTO head_version (head_id, version_id) \
             SELECT head_id, version_id FROM report WHERE id = ?",
        )
        .bind::<diesel::sql_types::Integer, _>(self.report_id)
        .execute(&mut self.server.db_conn())
        .expect("Failed to hold the version");
    }

    /// Give the lab's organization an owner, as a claim does.
    #[expect(clippy::expect_used, reason = "test helper")]
    fn claim_project(&self) {
        diesel::sql_query(
            "INSERT INTO organization_role (user_id, organization_id, role, created, modified) \
             SELECT user.id, project.organization_id, 'leader', 0, 0 \
             FROM user, project WHERE user.uuid = ? AND project.id = ?",
        )
        .bind::<diesel::sql_types::Text, _>(self.admin.uuid.to_string())
        .bind::<diesel::sql_types::Integer, _>(self.project_id)
        .execute(&mut self.server.db_conn())
        .expect("Failed to claim the organization");
    }

    /// Let `secs` pass on the server's clock and on its timers, which are paused, with its look at
    /// its jobs each second.
    async fn pass(&self, secs: i64) {
        // Its tasks go on until each waits on its timer.
        let settle = async || {
            for _ in 0..20 {
                tokio::task::yield_now().await;
            }
        };
        for _ in 0..secs {
            settle().await;
            self.advance(1);
            // 1 millisecond more, since a timer rounds up to its next.
            tokio::time::advance(std::time::Duration::from_millis(1001)).await;
            settle().await;
            self.settle().await;
        }
    }

    /// Wait, as [`Self::until`] does, until the job has nothing in flight.
    pub(super) async fn until_nothing_is_in_flight(&self, job: JobUuid) {
        self.until(job, "nothing is in flight", |status| {
            ![0, ExecutionState::RUNNING, ExecutionState::UNKNOWN].contains(&status)
        })
        .await;
    }

    /// Wait, up to 20 seconds, until the status of the job's last execution `is` as asked. Only for
    /// a job whose runner is gone: the wait moves the server's timers through 10 seconds more in
    /// its first second, too fast for the heartbeats of a live runner.
    #[expect(clippy::panic, reason = "test helper")]
    async fn until(&self, job: JobUuid, what: &str, is: impl Fn(i32) -> bool) {
        for step in 0..2000 {
            if self
                .executions(job)
                .last()
                .is_some_and(|(_, _, status)| is(*status))
            {
                return;
            }
            if step < 100 {
                tokio::time::pause();
                tokio::time::advance(std::time::Duration::from_millis(100)).await;
                tokio::time::resume();
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        panic!("Timed out before {what}: {:?}", self.executions(job));
    }

    /// Write what a heartbeat of the execution's runner does now, and the execution's status.
    #[expect(clippy::expect_used, reason = "test helper")]
    fn hear_from(&self, execution: JobUuid, status: i32) {
        diesel::sql_query("UPDATE job_execution SET last_heartbeat = ?, status = ? WHERE uuid = ?")
            .bind::<diesel::sql_types::BigInt, _>(self.time.load(Ordering::Relaxed))
            .bind::<diesel::sql_types::Integer, _>(status)
            .bind::<diesel::sql_types::Text, _>(execution.to_string())
            .execute(&mut self.server.db_conn())
            .expect("Failed to write the heartbeat");
    }

    /// Set the status of every execution of the job.
    #[expect(clippy::expect_used, reason = "test helper")]
    fn set_executions(&self, job: JobUuid, status: i32) {
        diesel::sql_query(
            "UPDATE job_execution SET status = ?
                WHERE job_id = (SELECT id FROM job WHERE uuid = ?)",
        )
        .bind::<diesel::sql_types::Integer, _>(status)
        .bind::<diesel::sql_types::Text, _>(job.to_string())
        .execute(&mut self.server.db_conn())
        .expect("Failed to set the executions' status");
    }

    /// Write the row of the job's profile, sent to `runner_id` now, as a claim does.
    #[expect(clippy::expect_used, reason = "test helper")]
    fn send_profile(&self, job: JobUuid, runner_id: i32) {
        let now = DateTime::try_from(self.time.load(Ordering::Relaxed)).expect("Invalid timestamp");
        let mut conn = self.server.db_conn();
        let (job_id, report_id): (i32, i32) = schema::job::table
            .filter(schema::job::uuid.eq(job))
            .select((schema::job::id, schema::job::report_id))
            .first(&mut conn)
            .expect("Failed to get the job");
        diesel::insert_into(schema::job_execution::table)
            .values((
                schema::job_execution::uuid.eq(JobUuid::new()),
                schema::job_execution::job_id.eq(job_id),
                schema::job_execution::report_id.eq(report_id),
                schema::job_execution::iteration.eq(1),
                schema::job_execution::runner_id.eq(runner_id),
                schema::job_execution::timeout.eq(3600),
                schema::job_execution::status.eq(0),
                schema::job_execution::sent.eq(now),
                schema::job_execution::last_heartbeat.eq(now),
            ))
            .execute(&mut conn)
            .expect("Failed to insert the profile's execution");
    }

    #[expect(clippy::expect_used, reason = "test helper")]
    pub(super) async fn request(
        &self,
        token: &str,
        request: reqwest::RequestBuilder,
    ) -> (StatusCode, String) {
        let response = request
            .header(
                bencher_json::AUTHORIZATION,
                bencher_json::bearer_header(token),
            )
            .send()
            .await
            .expect("Request failed");
        (
            response.status(),
            response.text().await.expect("Failed to read"),
        )
    }

    pub(super) fn uploads_url(&self, report: ReportUuid) -> String {
        self.server.api_url(&format!(
            "/v0/projects/{}/reports/{report}/uploads",
            self.project_uuid
        ))
    }

    pub(super) async fn start(
        &self,
        token: &str,
        report: ReportUuid,
        iteration: u32,
        path: &str,
        size: usize,
    ) -> (StatusCode, String) {
        let body = serde_json::json!({ "iteration": iteration, "path": path, "size": size });
        self.request(
            token,
            self.server
                .client
                .post(self.uploads_url(report))
                .json(&body),
        )
        .await
    }

    pub(super) async fn patch(
        &self,
        token: &str,
        report: ReportUuid,
        upload: ArtifactUuid,
        offset: usize,
        data: &[u8],
    ) -> (StatusCode, String) {
        self.request(
            token,
            self.server
                .client
                .patch(format!("{}/{upload}", self.uploads_url(report)))
                .query(&[("offset", offset)])
                .header(http::header::CONTENT_TYPE, "application/octet-stream")
                .body(data.to_vec()),
        )
        .await
    }

    pub(super) async fn finish(
        &self,
        token: &str,
        report: ReportUuid,
        upload: ArtifactUuid,
        data: &[u8],
    ) -> (StatusCode, String) {
        self.request(
            token,
            self.server
                .client
                .put(format!("{}/{upload}", self.uploads_url(report)))
                .json(&serde_json::json!({ "digest": digest(data) })),
        )
        .await
    }

    /// Upload `data` in 1 chunk, and return the first answer that refuses it, or the finish's.
    async fn store(
        &self,
        token: &str,
        report: ReportUuid,
        iteration: u32,
        path: &str,
        data: &[u8],
    ) -> (StatusCode, String) {
        let (status, body) = self.start(token, report, iteration, path, data.len()).await;
        if status != StatusCode::CREATED {
            return (status, body);
        }
        let upload = parse::<JsonArtifactUpload>(&body).upload;
        let (status, body) = self.patch(token, report, upload, 0, data).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        self.finish(token, report, upload, data).await
    }

    /// Upload `data` as the execution's runner does.
    async fn upload(
        &self,
        claimed: &JsonClaimedJob,
        path: &str,
        data: &[u8],
    ) -> (StatusCode, String) {
        let (token, report) = token_of(claimed);
        let iteration = uploads(claimed).iteration.0;
        self.store(&token, report, iteration, path, data).await
    }

    /// Run the job by its script, with `used` seconds in each execution, until it has its outcome.
    async fn play(
        &self,
        job: JobUuid,
        name: &str,
        iterations: &[Scripted],
        profile: Option<Scripted>,
        used: i64,
    ) {
        let mut runner = profiler(self, name).await;
        for (turn, before, during) in iterations.iter().copied().chain(profile) {
            if get_status(&self.server, job).has_run() {
                break;
            }
            if before {
                self.restart().await;
            }
            if turn == Turn::NotTaken {
                self.advance(LONGEST_WAIT);
                break;
            }
            let Some(execution) = runner.poll().await else {
                break;
            };
            runner.running().await;
            self.advance(used);
            if during {
                self.restart().await;
            }
            runner = self.take_turn(runner, turn, execution.uuid).await;
        }
        self.settle().await;
        runner.disconnect().await;
    }

    /// End a running execution as its turn says, and return its runner, on a new channel if it was
    /// lost.
    async fn take_turn(
        &self,
        mut runner: FakeRunner,
        turn: Turn,
        execution: JobUuid,
    ) -> FakeRunner {
        let finish = match turn {
            Turn::Clean | Turn::NotTaken => Finish::Completed(vec![bmf(1.0)]),
            Turn::Exits => Finish::Completed(vec![exit(1)]),
            Turn::Empty => Finish::Completed(Vec::new()),
            Turn::Unreadable => Finish::Completed(vec![unreadable()]),
            Turn::Fails => Finish::Failed("stopped"),
            Turn::Cancels => Finish::Canceled,
            Turn::Overruns => {
                self.advance(200);
                let answer = runner.send(RunnerMessage::Heartbeat).await;
                assert!(matches!(answer, ServerMessage::Cancel), "{answer:?}");
                Finish::Canceled
            },
            Turn::Lost => {
                runner.disconnect().await;
                self.advance(200);
                runner = runner.reconnect(self).await;
                set_unknown(self, execution);
                Finish::Completed(vec![bmf(9.0)])
            },
        };
        runner.end(execution, finish).await;
        runner
    }

    async fn outcome(&self, job: JobUuid) -> Outcome {
        let mut output = serde_json::to_value(self.read_output_if_any(job).await)
            .unwrap_or(serde_json::Value::Null);
        if let Some(output) = output.as_object_mut() {
            output.remove("missing_profile");
            output.remove("profile_exit_code");
        }
        let report = self.report(job).await;
        let mut results = self.results(job);
        // The bill counts the profile.
        results.job_duration = None;
        Outcome {
            status: get_status(&self.server, job),
            results,
            output,
            span: report.end_time.timestamp() - report.start_time.timestamp(),
        }
    }

    async fn read_output_if_any(&self, job: JobUuid) -> Option<JsonJobOutput> {
        self.read_job(job).await.output
    }
}

/// Mark the execution as one whose runner went silent.
#[expect(clippy::expect_used, reason = "test helper")]
fn set_unknown(lab: &Lab, execution: JobUuid) {
    diesel::sql_query("UPDATE job_execution SET status = 5 WHERE uuid = ?")
        .bind::<diesel::sql_types::Text, _>(execution.to_string())
        .execute(&mut lab.server.db_conn())
        .expect("Failed to mark the execution unknown");
}

fn digest(data: &[u8]) -> String {
    format!("sha256:{}", Sha256::compute(data))
}
