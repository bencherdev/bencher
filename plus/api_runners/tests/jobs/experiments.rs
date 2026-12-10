//! An experiment runs a control image beside the candidate in the same job. Each iteration runs
//! each side once, in an order a coin picks. The control's report is made at submit, at the
//! candidate head's start point, and gets its results only when the job succeeds, never checked
//! against a threshold.

use std::sync::{
    Arc,
    atomic::{AtomicI64, Ordering},
};

use api_runners::{RunnerMessage, ServerMessage};
use bencher_api_tests::{TestServer, TestServerOptions, TestUser};
use bencher_json::{
    DateTime, JobStatus, JobUuid, JsonClaimedJob, ModelTest, ModelUuid, PollTimeout, RunnerUuid,
    SpecUuid, ThresholdUuid,
    runner::{JsonIterationOutput, JsonReady},
};
use bencher_schema::schema;
use camino::{Utf8Path, Utf8PathBuf};
use diesel::{ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _};

use super::{
    common::{
        WsStream, associate_runner_spec, connect_channel_ws, create_runner, get_runner_id,
        insert_test_spec, recv_server_msg, runner_metadata, send_runner_msg,
    },
    get_status,
};

/// An experiment of 1 iteration sends 2 executions, 1 of each side, each with its own image and
/// options, and never both at once.
///
/// Kills: a server that ignores the control, sends both sides at once, sends the candidate's image
/// twice, or puts the control's config in the message.
#[tokio::test]
async fn an_experiment_runs_each_side_once_one_at_a_time() {
    let lab = Lab::new("each-side").await;
    let report = lab
        .run(
            Run::experiment("main")
                .job(serde_json::json!({
                    "entrypoint": ["/bin/candidate"],
                    "cmd": ["candidate", "--fast"],
                    "env": { "SIDE": "candidate" },
                    "file_paths": ["/output/candidate.json"],
                }))
                .control(serde_json::json!({
                    "entrypoint": ["/bin/control"],
                    "cmd": ["control", "--slow"],
                    "env": { "SIDE": "control" },
                    "file_paths": ["/output/control.json"],
                })),
        )
        .await;
    let mut first = lab.runner("First").await;
    let mut second = lab.runner("Second").await;

    // The candidate's run is 1, and the control's 2.
    let value = |side| match side {
        Side::Candidate => 1.0,
        Side::Control => 2.0,
    };
    let execution = first.claim().await;
    assert!(second.poll().await.is_none(), "1 execution at a time");
    let side = Side::of(&execution);
    first.run(execution.uuid, side.file(value(side))).await;
    let partner = second.claim().await;
    assert_eq!(Side::of(&partner), side.other(), "the other side follows");
    second
        .run(partner.uuid, side.other().file(value(side.other())))
        .await;
    assert!(first.poll().await.is_none(), "nothing more to send");

    for claimed in [&execution, &partner] {
        let config = serde_json::to_value(&claimed.config).expect("Failed to serialize");
        let expected = match Side::of(claimed) {
            Side::Candidate => serde_json::json!({
                "entrypoint": ["/bin/candidate"],
                "cmd": ["candidate", "--fast"],
                "env": { "SIDE": "candidate" },
                "file_paths": ["/output/candidate.json"],
            }),
            Side::Control => serde_json::json!({
                "entrypoint": ["/bin/control"],
                "cmd": ["control", "--slow"],
                "env": { "SIDE": "control" },
                "file_paths": ["/output/control.json"],
            }),
        };
        for key in ["entrypoint", "cmd", "env", "file_paths"] {
            assert_eq!(config[key], expected[key], "{key}");
        }
        assert_eq!(config["iter"], 1, "1 iteration per message");
        assert!(
            config.get("control").is_none(),
            "a message carries only its own side"
        );
    }
    assert_eq!(lab.job_status(&report), JobStatus::Processed);
    let control = lab.control_of(&report).await.expect("a control report");
    assert_eq!(lab.values(&report), vec![(0, 1.0)]);
    assert_eq!(lab.values(&control), vec![(0, 2.0)]);
}

/// A control option the request does not give is absent from the control's message, never the
/// candidate's.
///
/// Kills: a control side that copies the candidate's entrypoint, command, environment, or files.
#[tokio::test]
async fn a_control_option_not_given_is_absent_from_its_message() {
    let lab = Lab::new("absent").await;
    lab.run(Run::experiment("main").job(serde_json::json!({
        "entrypoint": ["/bin/candidate"],
        "cmd": ["candidate"],
        "env": { "SIDE": "candidate" },
        "file_paths": ["/output/candidate.json"],
    })))
    .await;
    let mut runner = lab.runner("Runner").await;

    let mut control = None;
    while let Some(execution) = runner.poll().await {
        let side = Side::of(&execution);
        if side == Side::Control {
            control = Some(execution.clone());
        }
        runner.run(execution.uuid, stdout(1.0)).await;
    }
    let control = control.expect("the control was sent");
    let config = serde_json::to_value(&control.config).expect("Failed to serialize");
    for key in ["entrypoint", "cmd", "env", "file_paths"] {
        assert!(config.get(key).is_none(), "{key}: {config}");
    }
}

/// An experiment of 3 iterations sends 6 executions: each iteration has 1 of each side, 1 first
/// and 1 second, and both reports hold iterations 0 to 2.
///
/// Kills: a job that counts executions as iterations, so it stops at 3, or numbers the sides'
/// iterations apart.
#[tokio::test]
async fn three_iterations_make_six_executions_in_pairs() {
    let lab = Lab::new("three").await;
    let report = lab.run(Run::experiment("main").iterations(3)).await;
    let mut runner = lab.runner("Runner").await;

    let mut value = 0.0;
    while let Some(execution) = runner.poll().await {
        value += 1.0;
        runner.run(execution.uuid, stdout(value)).await;
    }

    let executions = lab.executions(&report);
    assert_eq!(executions.len(), 6, "{executions:?}");
    for iteration in 0..3 {
        let pair: Vec<&Execution> = executions
            .iter()
            .filter(|execution| execution.iteration == iteration)
            .collect();
        let mut sides: Vec<i32> = pair.iter().map(|execution| execution.side).collect();
        sides.sort_unstable();
        let mut positions: Vec<i32> = pair.iter().map(|execution| execution.position).collect();
        positions.sort_unstable();
        assert_eq!(sides, vec![0, 1], "iteration {iteration}: 1 of each side");
        assert_eq!(
            positions,
            vec![0, 1],
            "iteration {iteration}: 1 first, 1 second"
        );
    }
    let control = lab.control_of(&report).await.expect("a control report");
    for report in [&report, &control] {
        let iterations: Vec<i32> = lab
            .values(report)
            .into_iter()
            .map(|(iteration, _)| iteration)
            .collect();
        assert_eq!(iterations, vec![0, 1, 2]);
    }
}

/// Over many iterations the coin puts the control first in some and second in others, and each
/// execution's position is the order it was sent in.
///
/// Kills: a fixed order, and a position that does not record the order sent. 24 iterations all
/// on one side happen once in about 8 million runs.
#[tokio::test]
async fn the_coin_puts_either_side_first() {
    const ITERATIONS: usize = 24;

    let lab = Lab::new("coin").await;
    let report = lab
        .run(Run::experiment("main").iterations(ITERATIONS))
        .await;
    let mut runner = lab.runner("Runner").await;

    let mut sent = Vec::new();
    while let Some(execution) = runner.poll().await {
        sent.push(execution.uuid);
        runner.run(execution.uuid, stdout(1.0)).await;
    }

    assert_eq!(sent.len(), ITERATIONS * 2);
    let mut control_first = 0;
    for pair in sent.chunks(2) {
        let [first, second] = pair else {
            panic!("an iteration is sent as 2 executions in a row");
        };
        let first = lab.execution(*first);
        let second = lab.execution(*second);
        assert_eq!(first.iteration, second.iteration, "a pair is 1 iteration");
        assert_eq!((first.position, second.position), (0, 1));
        assert_ne!(first.side, second.side);
        if first.side == 1 {
            control_first += 1;
        }
    }
    assert!(
        control_first > 0 && control_first < ITERATIONS,
        "the control went first in {control_first} of {ITERATIONS} iterations"
    );
    assert_eq!(lab.executions(&report).len(), ITERATIONS * 2);
}

/// With a found `--start-point-hash` and `--start-point-reset`, the control report is on the base
/// branch at the hash's version, and it is the newest point the candidate's threshold reads.
///
/// Kills: a control on the candidate branch, at the base branch's latest version, or one that
/// lands after the candidate's detection.
#[tokio::test]
async fn with_a_reset_to_a_hash_the_control_is_the_newest_point() {
    let lab = Lab::new("reset").await;
    let mut runner = lab.runner("Runner").await;
    lab.plain(&mut runner, Run::plain("main").hash(1), 1000.0)
        .await;
    lab.plain(&mut runner, Run::plain("main").hash(2), 5000.0)
        .await;
    lab.plain(
        &mut runner,
        Run::plain("pr")
            .hash(10)
            .start_point("main", Some(1), false),
        100.0,
    )
    .await;

    let report = lab
        .experiment(
            &mut runner,
            Run::experiment("pr")
                .hash(11)
                .start_point("main", Some(1), true)
                .threshold(1),
            150.0,
            200.0,
        )
        .await;

    let control = lab.control_of(&report).await.expect("a control report");
    assert_eq!(lab.place(&control), ("main".to_owned(), lab.version(1)));
    assert_eq!(lab.baselines(&report), vec![200.0]);
}

/// With a start point and no hash, on a candidate head cloned before the base branch got a newer
/// version, the control report is at the clone point, and the candidate's threshold reads it.
///
/// The experiment names no start point, so the head keeps the one it was cloned from: a start
/// point with no hash clones the head again whenever the base branch's latest version has a new
/// hash.
///
/// Kills: a control at the base branch's latest version, which the candidate head never holds.
#[tokio::test]
async fn without_a_hash_the_control_is_at_the_clone_point() {
    let lab = Lab::new("clone-point").await;
    let mut runner = lab.runner("Runner").await;
    lab.plain(&mut runner, Run::plain("main").hash(1), 1000.0)
        .await;
    lab.plain(
        &mut runner,
        Run::plain("pr").hash(10).start_point("main", None, false),
        100.0,
    )
    .await;
    lab.plain(&mut runner, Run::plain("main").hash(2), 5000.0)
        .await;

    let report = lab
        .experiment(
            &mut runner,
            Run::experiment("pr").hash(11).threshold(2),
            150.0,
            200.0,
        )
        .await;

    let control = lab.control_of(&report).await.expect("a control report");
    assert_eq!(lab.place(&control), ("main".to_owned(), lab.version(1)));
    // The pull request's earlier report, then the control.
    assert_eq!(lab.baselines(&report), vec![150.0]);
}

/// Without a reset, the candidate's threshold reads the pull request's earlier reports first and
/// the control after them, and another pull request's control at the same base version too.
///
/// Kills: a control placed where the candidate head never reads it, and a history that skips
/// another pull request's control.
#[tokio::test]
async fn without_a_reset_the_pull_requests_own_versions_come_first() {
    let lab = Lab::new("no-reset").await;
    let mut runner = lab.runner("Runner").await;
    lab.plain(&mut runner, Run::plain("main").hash(1), 1000.0)
        .await;
    lab.experiment(
        &mut runner,
        Run::experiment("pr-a")
            .hash(20)
            .start_point("main", Some(1), false),
        400.0,
        400.0,
    )
    .await;
    lab.plain(
        &mut runner,
        Run::plain("pr-b")
            .hash(30)
            .start_point("main", Some(1), false),
        100.0,
    )
    .await;

    let report = lab
        .experiment(
            &mut runner,
            Run::experiment("pr-b")
                .hash(31)
                .start_point("main", Some(1), false)
                .threshold(3),
            150.0,
            200.0,
        )
        .await;

    let control = lab.control_of(&report).await.expect("a control report");
    assert_eq!(lab.place(&control), ("main".to_owned(), lab.version(1)));
    // pr-b's earlier report, its own control, then pr-a's control; not the base's own report.
    let [baseline] = lab.baselines(&report)[..] else {
        panic!("1 boundary");
    };
    assert!(
        (baseline - (100.0 + 200.0 + 400.0) / 3.0).abs() < 1e-9,
        "{baseline}"
    );
}

/// With no start point, the control report is on the candidate head at the candidate's version.
#[tokio::test]
async fn with_no_start_point_the_control_is_on_the_candidate_head() {
    let lab = Lab::new("no-start-point").await;
    let mut runner = lab.runner("Runner").await;

    let report = lab
        .experiment(
            &mut runner,
            Run::experiment("solo").hash(40).threshold(1),
            150.0,
            200.0,
        )
        .await;

    let control = lab.control_of(&report).await.expect("a control report");
    assert_eq!(lab.place(&control), lab.place(&report));
    assert_eq!(lab.baselines(&report), vec![200.0]);
}

/// A control whose value crosses the base branch's threshold makes no boundary and no alert, and
/// the candidate's report holds no alert of the control's.
///
/// Kills: detection on the control report, and a candidate whose alerts include the control's.
#[tokio::test]
async fn a_control_past_the_threshold_raises_nothing() {
    let lab = Lab::new("control-alert").await;
    let mut runner = lab.runner("Runner").await;
    lab.plain(&mut runner, Run::plain("main").hash(1).threshold(1), 100.0)
        .await;

    let report = lab
        .experiment(
            &mut runner,
            Run::experiment("pr")
                .hash(10)
                .start_point("main", Some(1), true),
            100.0,
            1000.0,
        )
        .await;

    let control = lab.control_of(&report).await.expect("a control report");
    assert_eq!(lab.boundaries(&control), 0);
    assert_eq!(lab.alerts(&control), 0);
    assert_eq!(lab.report_alerts(&report).await, 0);
}

/// `--error-on-alert` reads the candidate's report, and only the candidate raises an alert.
///
/// Kills: an alert that a candidate past its threshold does not raise because of the control.
#[tokio::test]
async fn only_the_candidate_raises_an_alert() {
    let lab = Lab::new("candidate-alert").await;
    let mut runner = lab.runner("Runner").await;
    lab.plain(&mut runner, Run::plain("main").hash(1).threshold(1), 100.0)
        .await;

    let report = lab
        .experiment(
            &mut runner,
            Run::experiment("pr")
                .hash(10)
                .start_point("main", Some(1), true)
                .threshold(1),
            1000.0,
            100.0,
        )
        .await;

    let control = lab.control_of(&report).await.expect("a control report");
    assert_eq!(lab.report_alerts(&report).await, 1);
    assert_eq!(lab.alerts(&control), 0);
}

/// Without `--allow-failure`, a failed control execution fails the job: both reports stay, and
/// neither has results.
///
/// Kills: a control failure that the job ignores, a control report removed by a failed job, and a
/// failed job whose reports hold results.
#[tokio::test]
async fn a_failed_control_fails_the_job_and_leaves_no_results() {
    let lab = Lab::new("control-fails").await;
    let mut runner = lab.runner("Runner").await;
    lab.plain(&mut runner, Run::plain("main").hash(1), 100.0)
        .await;
    let base_reports = lab.reports_on("main");

    let report = lab
        .run(
            Run::experiment("pr")
                .hash(10)
                .start_point("main", Some(1), true),
        )
        .await;
    let mut sides = Vec::new();
    while let Some(execution) = runner.poll().await {
        let side = Side::of(&execution);
        sides.push(side);
        let output = match side {
            Side::Candidate => stdout(100.0),
            Side::Control => exit(1),
        };
        runner.run(execution.uuid, output).await;
    }

    assert_eq!(
        sides.last(),
        Some(&Side::Control),
        "the job ends at the control"
    );
    assert_eq!(lab.job_status(&report), JobStatus::Failed);
    let control = lab.control_of(&report).await.expect("a control report");
    assert_eq!(lab.values(&report), Vec::new());
    assert_eq!(lab.values(&control), Vec::new());
    assert_eq!(lab.reports_on("main"), base_reports + 1);
}

/// The control report is made at submit, on the base branch at the start point version, with no
/// results, and its results arrive when the job completes.
///
/// Kills: a control report made only at completion, and a second control report at completion.
#[tokio::test]
async fn the_control_report_is_made_at_submit() {
    let lab = Lab::new("submit").await;
    let mut runner = lab.runner("Runner").await;
    lab.plain(&mut runner, Run::plain("main").hash(1), 100.0)
        .await;
    lab.plain(&mut runner, Run::plain("main").hash(2), 100.0)
        .await;
    let base_reports = lab.reports_on("main");

    let report = lab
        .run(
            Run::experiment("pr")
                .hash(10)
                .start_point("main", Some(1), true),
        )
        .await;
    let control = lab.control_of(&report).await.expect("a control report");
    assert_eq!(lab.place(&control), ("main".to_owned(), lab.version(1)));
    assert_eq!(lab.values(&control), Vec::new(), "no results yet");
    assert_eq!(lab.reports_on("main"), base_reports + 1);

    while let Some(execution) = runner.poll().await {
        let output = match Side::of(&execution) {
            Side::Candidate => stdout(150.0),
            Side::Control => stdout(200.0),
        };
        runner.run(execution.uuid, output).await;
    }

    assert_eq!(lab.job_status(&report), JobStatus::Processed);
    assert_eq!(lab.control_of(&report).await, Some(control.clone()));
    assert_eq!(lab.values(&control), vec![(0, 200.0)]);
    assert_eq!(lab.reports_on("main"), base_reports + 1);
}

/// An archived base branch is unarchived when an experiment's control report is made on it.
///
/// Kills: a control report on a branch that stays archived.
#[tokio::test]
async fn an_archived_base_branch_is_unarchived_at_submit() {
    let lab = Lab::new("archived").await;
    let mut runner = lab.runner("Runner").await;
    lab.plain(&mut runner, Run::plain("main").hash(1), 100.0)
        .await;
    lab.archive_branch("main").await;
    assert!(lab.branch_archived("main"), "archived");

    lab.run(
        Run::experiment("pr")
            .hash(10)
            .start_point("main", Some(1), true),
    )
    .await;

    assert!(!lab.branch_archived("main"), "unarchived at submit");
}

/// A base branch whose only report is an experiment's control is not deleted while the
/// experiment runs, as no branch with a report is.
///
/// Kills: a control report made only at completion, which leaves the base branch free to delete.
#[tokio::test]
async fn a_base_branch_with_an_experiment_is_not_deleted() {
    let lab = Lab::new("delete").await;
    let mut runner = lab.runner("Runner").await;
    lab.plain(&mut runner, Run::plain("root").hash(1), 100.0)
        .await;
    lab.create_branch("main", "root").await;
    assert_eq!(lab.reports_on("main"), 0, "main holds only cloned versions");

    let report = lab
        .run(
            Run::experiment("pr")
                .hash(10)
                .start_point("main", Some(1), true),
        )
        .await;
    assert_eq!(
        lab.delete_branch("main").await,
        http::StatusCode::CONFLICT,
        "the control report holds the base branch"
    );

    while let Some(execution) = runner.poll().await {
        runner.run(execution.uuid, stdout(100.0)).await;
    }
    assert_eq!(lab.job_status(&report), JobStatus::Processed);
    let control = lab.control_of(&report).await.expect("a control report");
    assert_eq!(lab.place(&control), ("main".to_owned(), lab.version(1)));
}

/// Under `--allow-failure`, a failed execution drops its whole iteration from both reports, the
/// iterations after it keep their numbers, and when it ran first its partner is not sent.
///
/// Kills: a failure that drops only its own side, a renumbered iteration after the gap, and a
/// partner sent after the first failed.
#[tokio::test]
async fn an_allowed_failure_drops_its_whole_iteration() {
    let lab = Lab::new("allowed").await;
    let report = lab
        .run(Run::experiment("main").iterations(4).allow_failure())
        .await;
    let mut runner = lab.runner("Runner").await;

    while let Some(execution) = runner.poll().await {
        let sent = lab.execution(execution.uuid);
        // Iteration 1 fails at its second execution, and iteration 3 at its first.
        let output = match (sent.iteration, sent.position) {
            (1, 1) | (3, 0) => exit(1),
            _ => stdout(f64::from(sent.iteration + 1)),
        };
        runner.run(execution.uuid, output).await;
    }

    let iterations: Vec<i32> = lab
        .executions(&report)
        .iter()
        .map(|execution| execution.iteration)
        .collect();
    assert_eq!(
        iterations,
        vec![0, 0, 1, 1, 2, 2, 3],
        "iteration 3 has no partner"
    );
    assert_eq!(lab.job_status(&report), JobStatus::Processed);
    let control = lab.control_of(&report).await.expect("a control report");
    assert_eq!(lab.values(&report), vec![(0, 1.0), (2, 3.0)]);
    assert_eq!(lab.values(&control), vec![(0, 1.0), (2, 3.0)]);
}

/// A server that stops after the experiment's last execution, before the job completes, finishes
/// it at restart from the stored executions, with the same 2 reports.
///
/// Kills: a restart that processes only the candidate's output, or makes a second control report.
#[tokio::test]
async fn a_restart_finishes_an_experiment_with_its_two_reports() {
    let lab = Lab::new("restart").await;
    let mut runner = lab.runner("Runner").await;
    lab.plain(&mut runner, Run::plain("main").hash(1), 100.0)
        .await;
    let base_reports = lab.reports_on("main");
    let report = lab
        .run(
            Run::experiment("pr")
                .hash(10)
                .start_point("main", Some(1), true),
        )
        .await;

    let execution = runner.claim().await;
    let side = Side::of(&execution);
    runner.run(execution.uuid, stdout(1.0)).await;
    let execution = runner.claim().await;
    runner.running().await;
    lab.fail_job_completion(true);
    runner
        .send_only(RunnerMessage::Completed {
            job: execution.uuid,
            results: vec![stdout(2.0)],
        })
        .await;
    runner.closed().await;
    lab.fail_job_completion(false);
    assert_eq!(lab.job_status(&report), JobStatus::Running);
    let control = lab.control_of(&report).await.expect("a control report");
    assert_eq!(lab.values(&control), Vec::new(), "no results yet");

    lab.restart().await;

    assert_eq!(lab.job_status(&report), JobStatus::Processed);
    assert_eq!(lab.control_of(&report).await, Some(control.clone()));
    let (candidate_value, control_value) = match side {
        Side::Candidate => (1.0, 2.0),
        Side::Control => (2.0, 1.0),
    };
    assert_eq!(lab.values(&report), vec![(0, candidate_value)]);
    assert_eq!(lab.values(&control), vec![(0, control_value)]);
    assert_eq!(lab.reports_on("main"), base_reports + 1);
}

/// A server that stops after the control's results commit, before any of the candidate's, ends at
/// its next start with 1 set of results on each report, on the same control report, and the job
/// `Processed`.
///
/// Kills: a reprocess that keeps the earlier try's control results, which collide with their
/// second write, and a restart that makes a second control report.
#[tokio::test]
async fn a_stop_after_the_controls_results_ends_with_one_set_of_each() {
    let lab = Lab::new("restart-mid").await;
    let mut runner = lab.runner("Runner").await;
    let report = lab
        .experiment(&mut runner, Run::experiment("main").hash(1), 150.0, 200.0)
        .await;
    let control = lab.control_of(&report).await.expect("a control report");
    lab.uncomplete(&report);
    assert_eq!(lab.values(&report), Vec::new());
    assert_eq!(lab.values(&control), vec![(0, 200.0)]);

    let lab = lab.reboot().await;

    assert_eq!(lab.job_status(&report), JobStatus::Processed);
    assert_eq!(lab.control_of(&report).await, Some(control.clone()));
    assert_eq!(lab.values(&control), vec![(0, 200.0)]);
    assert_eq!(lab.values(&report), vec![(0, 150.0)]);
}

/// When the candidate's results fail after the control's are written, the control's results are
/// removed and its report stays: the base branch has 1 more report, with no result, no new metric
/// or boundary, and the job keeps its executions.
///
/// Kills: control results left on the base branch by a failed experiment, a removal of the control
/// report row, and a removal that cascades into the job's executions.
#[tokio::test]
async fn a_failed_candidate_removes_the_controls_results() {
    let lab = Lab::new("removal").await;
    let mut runner = lab.runner("Runner").await;
    lab.plain(&mut runner, Run::plain("main").hash(1).threshold(1), 100.0)
        .await;
    let base_reports = lab.reports_on("main");
    let before = (lab.metrics(), lab.all_boundaries());

    let report = lab
        .run(
            Run::experiment("pr")
                .hash(10)
                .start_point("main", Some(1), true),
        )
        .await;
    lab.fail_report_results(&report);
    while let Some(execution) = runner.poll().await {
        runner.run(execution.uuid, stdout(100.0)).await;
    }

    assert_eq!(lab.job_status(&report), JobStatus::Failed);
    let control = lab
        .control_of(&report)
        .await
        .expect("the control report stays");
    assert_eq!(lab.report_benchmarks(&control), 0, "no control results");
    assert_eq!(lab.reports_on("main"), base_reports + 1);
    assert_eq!(
        (lab.metrics(), lab.all_boundaries()),
        before,
        "no new metric or boundary"
    );
    assert_eq!(
        lab.executions(&report).len(),
        2,
        "the job keeps its executions"
    );
}

/// When the control's own processing fails, at its second iteration of 2, its results are
/// cleared and its report stays, the candidate is not processed, the job fails, and the base
/// branch's metrics and boundaries are as before.
///
/// Kills: control results left by a failure in the control's own processing.
#[tokio::test]
async fn a_failed_control_processing_clears_its_results() {
    let lab = Lab::new("control-processing").await;
    let mut runner = lab.runner("Runner").await;
    lab.plain(&mut runner, Run::plain("main").hash(1).threshold(1), 100.0)
        .await;
    let before = (lab.metrics(), lab.all_boundaries());

    let report = lab
        .run(
            Run::experiment("pr")
                .hash(10)
                .start_point("main", Some(1), true)
                .iterations(2),
        )
        .await;
    let control = lab.control_of(&report).await.expect("a control report");
    lab.fail_report_iteration(&control, 1);
    while let Some(execution) = runner.poll().await {
        runner.run(execution.uuid, stdout(100.0)).await;
    }

    assert_eq!(lab.job_status(&report), JobStatus::Failed);
    assert_eq!(lab.control_of(&report).await, Some(control.clone()));
    assert_eq!(lab.report_benchmarks(&control), 0, "no control results");
    assert_eq!(lab.report_benchmarks(&report), 0, "no candidate results");
    assert_eq!(
        (lab.metrics(), lab.all_boundaries()),
        before,
        "no new metric or boundary"
    );
}

/// When the candidate's processing fails after the control's results commit, neither report keeps
/// a result, the control report stays, and the job is `Failed` with why in its error.
///
/// Kills: a clear after a failure that leaves the control's results, and a failed experiment with
/// no error.
#[tokio::test]
async fn a_failed_candidate_after_the_controls_results_keeps_none() {
    let lab = Lab::new("candidate-refused").await;
    let mut runner = lab.runner("Runner").await;
    lab.plain(&mut runner, Run::plain("main").hash(1), 100.0)
        .await;
    let before = (lab.metrics(), lab.all_boundaries());
    let report = lab
        .run(
            Run::experiment("pr")
                .hash(10)
                .start_point("main", Some(1), true),
        )
        .await;
    let control = lab.control_of(&report).await.expect("a control report");
    lab.refuse_detection(&report);
    while let Some(execution) = runner.poll().await {
        lab.advance();
        runner.run(execution.uuid, stdout(100.0)).await;
    }

    assert_eq!(lab.job_status(&report), JobStatus::Failed);
    let error = lab.job_error(&report).expect("the job's error");
    assert!(error.starts_with("Invalid Boundary"), "{error}");
    assert_eq!(lab.control_of(&report).await, Some(control.clone()));
    assert_eq!(lab.report_benchmarks(&control), 0, "no control results");
    assert_eq!(lab.report_benchmarks(&report), 0, "no candidate results");
    assert_eq!(
        (lab.metrics(), lab.all_boundaries()),
        before,
        "no new metric or boundary"
    );
}

/// An experiment that a start defers, because the store could not read its outputs, is rebuilt
/// from both sides' executions at a later start, and both reports get their results.
///
/// Kills: a recovery that takes the job's output, which holds only the candidate's results, as the
/// whole experiment's, and leaves the control report empty.
#[tokio::test]
async fn a_deferred_experiment_is_rebuilt_with_both_sides() {
    let lab = Lab::new("deferred").await;
    let mut runner = lab.runner("Runner").await;
    let stopped = lab.stopped_before_completed(&mut runner).await;
    let Stopped {
        report, control, ..
    } = &stopped;
    lab.set_stored_mode(JOB_OUTPUTS, NO_ACCESS);
    lab.set_stored_mode(EXECUTION_OUTPUTS, NO_ACCESS);

    let lab = lab.reboot().await;

    lab.set_stored_mode(EXECUTION_OUTPUTS, WRITABLE);
    assert_eq!(lab.job_status(report), JobStatus::Completed);
    assert_eq!(lab.values(report), Vec::new());
    assert_eq!(lab.values(control), Vec::new());

    let lab = lab.reboot().await;

    lab.set_stored_mode(JOB_OUTPUTS, WRITABLE);
    assert_eq!(lab.job_status(report), JobStatus::Processed);
    let (candidate_value, control_value) = stopped.values();
    assert_eq!(lab.values(report), vec![(0, candidate_value)]);
    assert_eq!(lab.values(control), vec![(0, control_value)]);
}

/// A start that finds a stopped experiment's control output lost fails the job with why in its
/// error, and leaves neither report with results, although the candidate's output is stored.
///
/// Kills: a lost control output that leaves the job `Completed` at every start, and a failed job
/// whose error is not recorded.
#[tokio::test]
async fn a_lost_control_output_at_a_start_fails_with_its_error() {
    let lab = Lab::new("lost-control").await;
    let mut runner = lab.runner("Runner").await;
    let Stopped {
        report,
        control,
        control_execution,
        ..
    } = lab.stopped_before_completed(&mut runner).await;
    std::fs::remove_file(lab.execution_file(control_execution))
        .expect("Failed to remove the control's output");

    let lab = lab.reboot().await;

    assert_eq!(lab.job_status(&report), JobStatus::Failed);
    let error = lab.job_error(&report).expect("the job's error");
    assert!(error.contains("is missing"), "{error}");
    assert_eq!(lab.control_of(&report).await, Some(control.clone()));
    assert_eq!(lab.values(&report), Vec::new());
    assert_eq!(lab.values(&control), Vec::new());
}

/// A start that cannot read a stopped experiment's control output leaves the job `Completed`, with
/// neither report's results, and a later start that can read it processes both sides.
///
/// Kills: a control output the store could not read for a moment taken as lost, which fails the
/// job for good.
#[tokio::test]
async fn an_unreadable_control_output_at_a_start_waits_for_a_later_start() {
    use std::os::unix::fs::PermissionsExt as _;

    let lab = Lab::new("unreadable-control").await;
    let mut runner = lab.runner("Runner").await;
    let stopped = lab.stopped_before_completed(&mut runner).await;
    let Stopped {
        report,
        control,
        control_execution,
        ..
    } = &stopped;
    let file = lab.execution_file(*control_execution);
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o000))
        .expect("Failed to set the file's mode");

    let lab = lab.reboot().await;

    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644))
        .expect("Failed to set the file's mode");
    assert_eq!(lab.job_status(report), JobStatus::Completed);
    assert_eq!(lab.values(report), Vec::new());
    assert_eq!(lab.values(control), Vec::new());

    let lab = lab.reboot().await;

    assert_eq!(lab.job_status(report), JobStatus::Processed);
    let (candidate_value, control_value) = stopped.values();
    assert_eq!(lab.values(report), vec![(0, candidate_value)]);
    assert_eq!(lab.values(control), vec![(0, control_value)]);
}

/// An experiment whose control output the store cannot read when its last execution ends fails
/// at once, as one whose candidate output it cannot read does, with neither report's results.
///
/// Kills: a live completion that processes the candidate with no control results.
#[tokio::test]
async fn a_live_completion_with_an_unreadable_control_output_fails() {
    use std::os::unix::fs::PermissionsExt as _;

    let lab = Lab::new("live-unreadable-control").await;
    let mut runner = lab.runner("Runner").await;
    let report = lab.run(Run::experiment("main").iterations(2)).await;
    let control = lab.control_of(&report).await.expect("a control report");
    let mut control_execution = None;
    for _ in 0..2 {
        let execution = runner.claim().await;
        if Side::of(&execution) == Side::Control {
            control_execution = Some(execution.uuid);
        }
        runner.run(execution.uuid, stdout(1.0)).await;
    }
    let file = lab.execution_file(control_execution.expect("iteration 0 runs the control"));
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o000))
        .expect("Failed to set the file's mode");
    while let Some(execution) = runner.poll().await {
        runner.run(execution.uuid, stdout(1.0)).await;
    }
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644))
        .expect("Failed to set the file's mode");

    assert_eq!(lab.job_status(&report), JobStatus::Failed);
    assert_eq!(lab.values(&report), Vec::new());
    assert_eq!(lab.values(&control), Vec::new());
}

/// A candidate whose processing fails after the control's last transaction commits leaves no job
/// duration, the marker of a whole report, so a stop before the job is `Failed` is processed whole
/// at the next start.
///
/// Kills: a marker that commits with the control's results, so a start takes a candidate with no
/// results as whole.
#[tokio::test]
async fn a_failed_candidate_leaves_no_whole_marker() {
    let lab = Lab::new("no-marker").await;
    let mut runner = lab.runner("Runner").await;
    let report = lab.run(Run::experiment("main").hash(1)).await;
    let control = lab.control_of(&report).await.expect("a control report");
    lab.fail_report_results(&report);
    while let Some(execution) = runner.poll().await {
        lab.advance();
        let output = match Side::of(&execution) {
            Side::Candidate => stdout(150.0),
            Side::Control => stdout(200.0),
        };
        runner.run(execution.uuid, output).await;
    }
    assert_eq!(lab.job_status(&report), JobStatus::Failed);
    assert_eq!(lab.job_durations(), 0, "a failed try leaves no duration");
    lab.unfail(&report);

    let lab = lab.reboot().await;

    assert_eq!(lab.job_status(&report), JobStatus::Processed);
    assert_eq!(lab.values(&report), vec![(0, 150.0)]);
    assert_eq!(lab.values(&control), vec![(0, 200.0)]);
}

/// A stop after the control's last transaction, which wrote a warning, and before the candidate's
/// results: the next start clears the warning with the control's results, so it is not counted
/// twice.
///
/// Kills: a clear of the control that keeps its warnings.
#[tokio::test]
async fn a_reprocess_clears_the_controls_warnings() {
    let lab = Lab::new("control-warnings").await;
    let mut runner = lab.runner("Runner").await;
    let report = lab
        .experiment(&mut runner, Run::experiment("main").hash(1), 150.0, 200.0)
        .await;
    let control = lab.control_of(&report).await.expect("a control report");
    assert_eq!(lab.warnings(&control), 0);
    lab.warn(&control);
    lab.uncomplete(&report);

    let lab = lab.reboot().await;

    assert_eq!(lab.job_status(&report), JobStatus::Processed);
    assert_eq!(lab.warnings(&control), 0);
}

/// The control report reads as its candidate's job, in the report API, the console's run listing,
/// and the console's report page: queued before any execution, running while it runs, failed
/// after a failure, and finished after a success.
///
/// Kills: a reader that finds a report's job only by the candidate report, which shows a running
/// or failed experiment's control as a finished, empty report.
#[tokio::test]
async fn a_control_report_reads_as_its_candidates_job() {
    let lab = Lab::new("control-job").await;
    let mut runner = lab.runner("Runner").await;
    lab.plain(&mut runner, Run::plain("main").hash(1), 100.0)
        .await;

    let report = lab
        .run(
            Run::experiment("pr")
                .hash(10)
                .start_point("main", Some(1), true),
        )
        .await;
    let control = lab.control_of(&report).await.expect("a control report");
    let queued = lab.job_views(&report).await;
    assert_eq!(queued.status.as_deref(), Some("queued"), "{queued:?}");
    assert_eq!(
        lab.job_views(&control).await,
        queued,
        "before any execution"
    );

    let execution = runner.claim().await;
    runner.run(execution.uuid, stdout(100.0)).await;
    let running = lab.job_views(&report).await;
    assert_eq!(running.status.as_deref(), Some("running"), "{running:?}");
    assert_eq!(lab.job_views(&control).await, running, "while it runs");

    let execution = runner.claim().await;
    runner.run(execution.uuid, stdout(100.0)).await;
    assert_eq!(lab.job_status(&report), JobStatus::Processed);
    let processed = lab.job_views(&report).await;
    assert!(processed.job.is_some(), "{processed:?}");
    assert_eq!(processed.status, None, "{processed:?}");
    assert_eq!(lab.job_views(&control).await, processed, "after a success");

    let failed_report = lab
        .run(
            Run::experiment("pr-failed")
                .hash(20)
                .start_point("main", Some(1), true),
        )
        .await;
    let failed_control = lab
        .control_of(&failed_report)
        .await
        .expect("a control report");
    while let Some(execution) = runner.poll().await {
        runner.run(execution.uuid, exit(1)).await;
    }
    assert_eq!(lab.job_status(&failed_report), JobStatus::Failed);
    let failed = lab.job_views(&failed_report).await;
    assert_eq!(failed.status.as_deref(), Some("failed"), "{failed:?}");
    assert_eq!(
        lab.job_views(&failed_control).await,
        failed,
        "after a failure"
    );
}

/// With no start point, both reports of an experiment are in 1 run, and the run listing counts
/// each report's job: 2 reports, 2 queued.
///
/// Kills: a run listing that finds a job only by its candidate report.
#[tokio::test]
async fn with_no_start_point_one_run_counts_both_reports() {
    let lab = Lab::new("one-run").await;
    let report = lab.run(Run::experiment("solo").hash(40)).await;
    let (branch, number) = lab.place(&report);

    let run = lab.console_run(&branch, number).await;
    assert_eq!(
        run.get("reports").and_then(serde_json::Value::as_u64),
        Some(2),
        "{run}"
    );
    assert_eq!(
        run.pointer("/jobs/queued")
            .and_then(serde_json::Value::as_u64),
        Some(2),
        "{run}"
    );
}

/// A reset of the base branch while an experiment waits replaces the base branch's head, and the
/// control report made at submit stays on the head the candidate was cloned from, at the start
/// point version, read by the candidate's threshold.
///
/// Kills: a control report moved to the base branch's new head.
#[tokio::test]
async fn a_replaced_base_head_keeps_the_control_report() {
    let lab = Lab::new("replaced-head").await;
    let mut runner = lab.runner("Runner").await;
    lab.plain(&mut runner, Run::plain("root").hash(99), 1.0)
        .await;
    lab.plain(&mut runner, Run::plain("main").hash(1), 1000.0)
        .await;
    let base_head = lab.branch_head("main");

    let report = lab
        .run(
            Run::experiment("pr")
                .hash(10)
                .start_point("main", Some(1), true)
                .threshold(1),
        )
        .await;
    lab.run(Run::plain("main").hash(2).start_point("root", None, true))
        .await;
    assert_ne!(
        lab.branch_head("main"),
        base_head,
        "the reset replaced the head"
    );

    // The experiment goes first, then the reset run.
    while let Some(execution) = runner.poll().await {
        lab.advance();
        let output = match Side::of(&execution) {
            Side::Candidate => stdout(150.0),
            Side::Control => stdout(200.0),
        };
        runner.run(execution.uuid, output).await;
    }

    assert_eq!(lab.job_status(&report), JobStatus::Processed);
    let control = lab.control_of(&report).await.expect("a control report");
    assert_eq!(lab.place(&control), ("main".to_owned(), lab.version(1)));
    assert_eq!(
        Some(lab.report_head(&control)),
        base_head,
        "on the head it was cloned from"
    );
    assert_eq!(lab.baselines(&report), vec![200.0]);
}

/// A plain run's executions are each the candidate, sent first in its iteration, and its report
/// names no control.
#[tokio::test]
async fn a_plain_run_is_the_candidate_first() {
    let lab = Lab::new("plain").await;
    let mut runner = lab.runner("Runner").await;
    let report = lab
        .plain(&mut runner, Run::plain("main").iterations(2), 1.0)
        .await;

    let sides: Vec<(i32, i32)> = lab
        .executions(&report)
        .iter()
        .map(|execution| (execution.side, execution.position))
        .collect();
    assert_eq!(sides, vec![(0, 0), (0, 0)]);
    assert_eq!(lab.control_of(&report).await, None);
}

/// A Plus split experiment of 2 iterations with 4 free runners has all 4 executions in flight at
/// once. They go out in iteration order, the control before the candidate in each iteration, and
/// each records its position as the order it was sent in its iteration, with no coin.
///
/// Kills: a claim that keeps a split experiment to 1 execution in flight, a coin drawn for a split
/// job, a position that does not record the order sent, and a message that tells a runner the job
/// is split.
#[tokio::test]
async fn a_split_experiment_runs_every_execution_at_once_in_order() {
    let lab = Lab::plus("split").await;
    let report = lab.run(Run::experiment("main").iterations(2).split()).await;
    let mut runners = Vec::new();
    for name in ["First", "Second", "Third", "Fourth"] {
        runners.push(lab.runner(name).await);
    }

    let mut sent = Vec::new();
    for runner in &mut runners {
        let execution = runner.claim().await;
        runner.running().await;
        sent.push(execution);
    }
    let order: Vec<(i32, Side, i32)> = sent
        .iter()
        .map(|execution| {
            let stored = lab.execution(execution.uuid);
            (stored.iteration, Side::of(execution), stored.position)
        })
        .collect();
    assert_eq!(
        order,
        vec![
            (0, Side::Control, 0),
            (0, Side::Candidate, 1),
            (1, Side::Control, 0),
            (1, Side::Candidate, 1),
        ]
    );
    for execution in &sent {
        let config = serde_json::to_value(&execution.config).expect("Failed to serialize");
        assert!(config.get("split").is_none(), "{config}");
    }

    for (runner, execution) in runners.iter_mut().zip(&sent) {
        let stored = lab.execution(execution.uuid);
        let value = f64::from(stored.iteration * 10 + stored.side);
        runner
            .acked(RunnerMessage::Completed {
                job: execution.uuid,
                results: vec![stdout(value)],
            })
            .await;
    }
    assert_eq!(lab.job_status(&report), JobStatus::Processed);
    let control = lab.control_of(&report).await.expect("a control report");
    assert_eq!(lab.values(&report), vec![(0, 0.0), (1, 10.0)]);
    assert_eq!(lab.values(&control), vec![(0, 1.0), (1, 11.0)]);
}

/// Executions of a split experiment may end in any order: with the last iteration's ending first,
/// the job completes once every execution has ended, and both reports are a serial run's.
///
/// Kills: a job that completes when its last iteration ends, and reports in the order the results
/// arrived.
#[tokio::test]
async fn a_split_experiment_ending_out_of_order_keeps_iteration_order() {
    let lab = Lab::plus("split-order").await;
    let report = lab.run(Run::experiment("main").iterations(2).split()).await;
    let mut runners = Vec::new();
    for name in ["First", "Second", "Third", "Fourth"] {
        runners.push(lab.runner(name).await);
    }
    let mut sent = Vec::new();
    for runner in &mut runners {
        let execution = runner.claim().await;
        runner.running().await;
        sent.push(execution);
    }

    for (runner, execution) in runners.iter_mut().zip(&sent).rev() {
        assert_eq!(lab.job_status(&report), JobStatus::Running);
        let stored = lab.execution(execution.uuid);
        let value = f64::from(stored.iteration * 10 + stored.side);
        runner
            .acked(RunnerMessage::Completed {
                job: execution.uuid,
                results: vec![stdout(value)],
            })
            .await;
    }

    assert_eq!(lab.job_status(&report), JobStatus::Processed);
    let control = lab.control_of(&report).await.expect("a control report");
    assert_eq!(lab.values(&report), vec![(0, 0.0), (1, 10.0)]);
    assert_eq!(lab.values(&control), vec![(0, 1.0), (1, 11.0)]);
}

/// A Plus split experiment whose server restarts with both its executions in flight completes
/// once each lands on its runner's new channel, with both reports whole.
///
/// Kills: a start that ends or forgets 1 of 2 executions in flight, and an experiment that
/// completes without its control's results.
#[tokio::test]
async fn a_restart_with_a_split_experiment_in_flight_completes_both_reports() {
    let lab = Lab::plus_without_heartbeat_timeout("split-restart").await;
    let report = lab.run(Run::experiment("main").split()).await;
    let mut first = lab.runner("First").await;
    let mut second = lab.runner("Second").await;
    let control_execution = first.claim().await;
    first.running().await;
    let candidate_execution = second.claim().await;
    second.running().await;
    assert_eq!(
        (Side::of(&control_execution), Side::of(&candidate_execution)),
        (Side::Control, Side::Candidate)
    );

    let lab = lab.reboot().await;

    assert_eq!(lab.job_status(&report), JobStatus::Running);
    let mut first = first.reconnect(&lab).await;
    let mut second = second.reconnect(&lab).await;
    second.run_to(candidate_execution.uuid, stdout(1.0)).await;
    first.run_to(control_execution.uuid, stdout(2.0)).await;

    assert_eq!(lab.job_status(&report), JobStatus::Processed);
    let control = lab.control_of(&report).await.expect("a control report");
    assert_eq!(lab.values(&report), vec![(0, 1.0)]);
    assert_eq!(lab.values(&control), vec![(0, 2.0)]);
}

/// A Plus experiment without `--split` keeps 1 execution in flight.
///
/// Kills: a split granted by the plan alone.
#[tokio::test]
async fn a_plus_experiment_without_split_runs_one_execution_at_a_time() {
    let lab = Lab::plus("plus-serial").await;
    let report = lab.run(Run::experiment("main")).await;
    let mut first = lab.runner("First").await;
    let mut second = lab.runner("Second").await;

    let execution = first.claim().await;
    first.running().await;
    assert!(second.poll().await.is_none(), "1 execution at a time");
    first
        .acked(RunnerMessage::Completed {
            job: execution.uuid,
            results: vec![stdout(1.0)],
        })
        .await;
    let partner = second.claim().await;
    second.run(partner.uuid, stdout(1.0)).await;
    assert_eq!(lab.job_status(&report), JobStatus::Processed);
}

/// A Free project's `--split` run is taken, runs 1 execution at a time, and its response says it
/// does not split.
///
/// Kills: a split refused below Bencher Plus, a split granted below it, and a response that does
/// not say so.
#[tokio::test]
async fn a_free_split_run_runs_one_execution_at_a_time() {
    let lab = Lab::new("free-split").await;
    let response = lab.submit(Run::plain("main").iterations(2).split()).await;
    assert_eq!(response.get("split"), Some(&serde_json::json!(false)));
    one_execution_at_a_time(&lab, &uuid_of(&response)).await;
}

/// An Unclaimed project's `--split` run is taken, runs 1 execution at a time, and its response
/// says it does not split.
#[tokio::test]
async fn an_unclaimed_split_run_runs_one_execution_at_a_time() {
    let lab = Lab::new("unclaimed-split").await;
    let response = lab
        .submit_unclaimed(
            "unclaimed-split-run",
            Run::plain("main").iterations(2).split(),
        )
        .await;
    assert_eq!(response.get("split"), Some(&serde_json::json!(false)));
    one_execution_at_a_time(&lab, &uuid_of(&response)).await;
}

/// The response of a Plus split run says it splits, and that of a run that does not ask says
/// nothing.
#[tokio::test]
async fn a_plus_split_run_says_it_splits() {
    let lab = Lab::plus("plus-split").await;
    let split = lab.submit(Run::plain("main").split()).await;
    assert_eq!(split.get("split"), Some(&serde_json::json!(true)));
    let plain = lab.submit(Run::plain("main")).await;
    assert_eq!(plain.get("split"), None);
}

/// Run the report's job of 2 iterations on 2 runners, and check that it has 1 execution in flight
/// at a time.
async fn one_execution_at_a_time(lab: &Lab, report: &str) {
    let mut first = lab.runner("First").await;
    let mut second = lab.runner("Second").await;
    let execution = first.claim().await;
    first.running().await;
    assert!(second.poll().await.is_none(), "1 execution at a time");
    first
        .acked(RunnerMessage::Completed {
            job: execution.uuid,
            results: vec![stdout(1.0)],
        })
        .await;
    let next = second.claim().await;
    second.run(next.uuid, stdout(2.0)).await;
    assert_eq!(
        lab.job_status(report),
        JobStatus::Processed,
        "both iterations ran"
    );
    assert_eq!(
        lab.values(report),
        vec![(0, 1.0), (1, 2.0)],
        "each run is the iteration it was sent as"
    );
}

/// Without `--allow-failure`, a failed execution of a split experiment fails the job: a partner
/// in flight gets `Cancel` and its later result is discarded, and a partner not yet sent is never
/// sent. Neither report gets results.
///
/// Kills: a failure that leaves its partner in flight or takes its result, and a partner sent
/// after its job failed.
#[tokio::test]
async fn a_failed_split_execution_fails_its_job() {
    // The partner in flight.
    let lab = Lab::plus("split-fail-flight").await;
    let report = lab.run(Run::experiment("main").split()).await;
    let mut first = lab.runner("First").await;
    let mut second = lab.runner("Second").await;
    let execution = first.claim().await;
    first.running().await;
    let partner = second.claim().await;
    second.running().await;
    first.run_to(execution.uuid, exit(1)).await;
    assert_eq!(lab.job_status(&report), JobStatus::Failed);
    second.canceled_at_heartbeat(partner.uuid).await;
    assert_eq!(lab.job_status(&report), JobStatus::Failed);
    let control = lab.control_of(&report).await.expect("a control report");
    assert_eq!(lab.values(&report), Vec::new());
    assert_eq!(lab.values(&control), Vec::new());

    // The partner not yet sent.
    let lab = Lab::plus("split-fail-unsent").await;
    let report = lab.run(Run::experiment("main").split()).await;
    let mut runner = lab.runner("Runner").await;
    let execution = runner.claim().await;
    runner.run(execution.uuid, exit(1)).await;
    assert_eq!(lab.job_status(&report), JobStatus::Failed);
    assert!(runner.poll().await.is_none(), "the partner is never sent");
    assert_eq!(lab.executions(&report).len(), 1);
}

/// Under `--allow-failure`, a failed execution of a split experiment drops its whole iteration
/// from both reports: a partner in flight, sent before or after it, gets `Cancel` and its later
/// result is discarded, and a partner not yet sent is never sent. The other iterations run on.
///
/// Kills: a failure that drops only its own side, a partner in flight left to run or its result
/// taken, and a partner sent after the first failed.
#[tokio::test]
async fn an_allowed_split_failure_drops_its_whole_iteration() {
    let lab = Lab::plus("split-allowed").await;
    let report = lab
        .run(
            Run::experiment("main")
                .iterations(3)
                .split()
                .allow_failure(),
        )
        .await;
    let mut first = lab.runner("First").await;
    let mut second = lab.runner("Second").await;

    // Iteration 0: the first sent fails while its partner runs.
    let execution = first.claim().await;
    first.running().await;
    let partner = second.claim().await;
    second.running().await;
    first.run_to(execution.uuid, exit(1)).await;
    second.canceled_at_heartbeat(partner.uuid).await;
    // Iteration 1: the second sent fails while its partner runs.
    let execution = first.claim().await;
    first.running().await;
    let partner = second.claim().await;
    second.running().await;
    second.run_to(partner.uuid, exit(1)).await;
    first.canceled_at_heartbeat(execution.uuid).await;
    // Iteration 2 runs.
    let execution = first.claim().await;
    first.running().await;
    let partner = second.claim().await;
    second.run(partner.uuid, stdout(3.0)).await;
    first
        .acked(RunnerMessage::Completed {
            job: execution.uuid,
            results: vec![stdout(3.0)],
        })
        .await;

    assert_eq!(lab.job_status(&report), JobStatus::Processed);
    let control = lab.control_of(&report).await.expect("a control report");
    assert_eq!(lab.values(&report), vec![(2, 3.0)]);
    assert_eq!(lab.values(&control), vec![(2, 3.0)]);

    // The partner not yet sent: with 1 runner, iteration 0's first fails, and iteration 1 is next.
    let lab = Lab::plus("split-allowed-unsent").await;
    let report = lab
        .run(
            Run::experiment("main")
                .iterations(2)
                .split()
                .allow_failure(),
        )
        .await;
    let mut runner = lab.runner("Runner").await;
    let execution = runner.claim().await;
    runner.run(execution.uuid, exit(1)).await;
    while let Some(execution) = runner.poll().await {
        assert_eq!(
            lab.execution(execution.uuid).iteration,
            1,
            "iteration 0's partner is never sent"
        );
        runner.run(execution.uuid, stdout(2.0)).await;
    }
    assert_eq!(lab.job_status(&report), JobStatus::Processed);
    assert_eq!(lab.executions(&report).len(), 3);
    assert_eq!(lab.values(&report), vec![(1, 2.0)]);
}

/// 8 runners that claim a split experiment of 3 iterations at the same time take its 6
/// executions once each: in each iteration the control at position 0 and the candidate at 1.
/// All 6 results land at the same time, and both reports are a serial run's.
#[tokio::test]
async fn parallel_claims_of_a_split_experiment() {
    let lab = Lab::plus_without_heartbeat_timeout("parallel-split").await;
    let report = lab.run(Run::experiment("main").iterations(3).split()).await;
    let mut runners = Vec::new();
    for i in 0..8 {
        runners.push(lab.runner(&format!("Runner {i}")).await);
    }

    let claimed = futures::future::join_all(runners.iter_mut().map(FakeRunner::poll)).await;
    assert_eq!(claimed.iter().flatten().count(), 6);
    let mut order: Vec<(i32, i32, Side)> = claimed
        .iter()
        .flatten()
        .map(|execution| {
            let stored = lab.execution(execution.uuid);
            (stored.iteration, stored.position, Side::of(execution))
        })
        .collect();
    order.sort_by_key(|(iteration, position, _)| (*iteration, *position));
    assert_eq!(
        order,
        vec![
            (0, 0, Side::Control),
            (0, 1, Side::Candidate),
            (1, 0, Side::Control),
            (1, 1, Side::Candidate),
            (2, 0, Side::Control),
            (2, 1, Side::Candidate),
        ]
    );

    let busy: Vec<(&mut FakeRunner, JsonClaimedJob, f64)> = runners
        .iter_mut()
        .zip(claimed)
        .filter_map(|(runner, claimed)| {
            claimed.map(|claimed| {
                let stored = lab.execution(claimed.uuid);
                let value = f64::from(stored.iteration * 10 + stored.side);
                (runner, claimed, value)
            })
        })
        .collect();
    futures::future::join_all(busy.into_iter().map(|(runner, claimed, value)| async move {
        runner.running().await;
        runner
            .acked(RunnerMessage::Completed {
                job: claimed.uuid,
                results: vec![stdout(value)],
            })
            .await;
    }))
    .await;

    assert_eq!(lab.job_status(&report), JobStatus::Processed);
    let control = lab.control_of(&report).await.expect("a control report");
    assert_eq!(lab.values(&report), vec![(0, 0.0), (1, 10.0), (2, 20.0)]);
    assert_eq!(lab.values(&control), vec![(0, 1.0), (1, 11.0), (2, 21.0)]);
}

/// Under `--allow-failure`, an iteration whose control fails while its candidate completes at the
/// same time is dropped from both reports, in either order, and the other iteration stays.
#[tokio::test]
async fn allowed_failure_racing_its_partner() {
    for round in 0..4 {
        let lab = Lab::plus_without_heartbeat_timeout(&format!("race-{round}")).await;
        let report = lab
            .run(
                Run::experiment("main")
                    .iterations(2)
                    .split()
                    .allow_failure(),
            )
            .await;
        let mut runners = Vec::new();
        for i in 0..4 {
            let mut runner = lab.runner(&format!("Runner {i}")).await;
            let claimed = runner.claim().await;
            runner.running().await;
            runners.push((runner, claimed));
        }
        futures::future::join_all(runners.iter_mut().map(|(runner, claimed)| {
            let stored = lab.execution(claimed.uuid);
            let output = if stored.iteration == 0 && Side::of(claimed) == Side::Control {
                exit(1)
            } else {
                stdout(f64::from(stored.iteration * 10 + stored.side))
            };
            let uuid = claimed.uuid;
            async move {
                runner
                    .acked(RunnerMessage::Completed {
                        job: uuid,
                        results: vec![output],
                    })
                    .await;
            }
        }))
        .await;

        assert_eq!(
            lab.job_status(&report),
            JobStatus::Processed,
            "round {round}"
        );
        let control = lab.control_of(&report).await.expect("a control report");
        assert_eq!(lab.values(&report), vec![(1, 10.0)], "round {round}");
        assert_eq!(lab.values(&control), vec![(1, 11.0)], "round {round}");
    }
}

/// The side an execution's message runs, from its image digest.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Side {
    Candidate,
    Control,
}

impl Side {
    #[expect(clippy::panic, reason = "test helper")]
    fn of(execution: &JsonClaimedJob) -> Self {
        let digest = execution.config.digest.to_string();
        if digest == Self::Candidate.digest() {
            Self::Candidate
        } else if digest == Self::Control.digest() {
            Self::Control
        } else {
            panic!("An unknown digest: {digest}");
        }
    }

    fn other(self) -> Self {
        match self {
            Self::Candidate => Self::Control,
            Self::Control => Self::Candidate,
        }
    }

    fn digest(self) -> String {
        let c = match self {
            Self::Candidate => 'a',
            Self::Control => 'b',
        };
        format!("sha256:{}", c.to_string().repeat(64))
    }

    /// The side's run of `value` in the file it was sent to write.
    fn file(self, value: f64) -> JsonIterationOutput {
        let path = match self {
            Self::Candidate => "/output/candidate.json",
            Self::Control => "/output/control.json",
        };
        JsonIterationOutput {
            exit_code: 0,
            stdout: None,
            stderr: None,
            output: Some(std::iter::once((path.into(), bmf_text(value))).collect()),
        }
    }
}

/// A run to submit.
#[derive(Clone)]
struct Run {
    branch: &'static str,
    hash: Option<u32>,
    start_point: Option<serde_json::Value>,
    max_sample_size: Option<u32>,
    iter: usize,
    allow_failure: bool,
    split: bool,
    job: serde_json::Value,
    control: Option<serde_json::Value>,
}

impl Run {
    fn plain(branch: &'static str) -> Self {
        Self {
            branch,
            hash: None,
            start_point: None,
            max_sample_size: None,
            iter: 1,
            allow_failure: false,
            split: false,
            job: serde_json::json!({}),
            control: None,
        }
    }

    fn experiment(branch: &'static str) -> Self {
        Self {
            control: Some(serde_json::json!({})),
            ..Self::plain(branch)
        }
    }

    fn hash(self, hash: u32) -> Self {
        Self {
            hash: Some(hash),
            ..self
        }
    }

    fn start_point(self, branch: &str, hash: Option<u32>, reset: bool) -> Self {
        let mut start_point = serde_json::json!({ "branch": branch, "reset": reset });
        if let Some(hash) = hash {
            set(&mut start_point, "hash", serde_json::json!(git_hash(hash)));
        }
        Self {
            start_point: Some(start_point),
            ..self
        }
    }

    /// A percentage threshold on the run's branch that reads `max_sample_size` points.
    fn threshold(self, max_sample_size: u32) -> Self {
        Self {
            max_sample_size: Some(max_sample_size),
            ..self
        }
    }

    fn iterations(self, iter: usize) -> Self {
        Self { iter, ..self }
    }

    fn allow_failure(self) -> Self {
        Self {
            allow_failure: true,
            ..self
        }
    }

    fn split(self) -> Self {
        Self {
            split: true,
            ..self
        }
    }

    fn job(self, job: serde_json::Value) -> Self {
        Self { job, ..self }
    }

    fn control(self, control: serde_json::Value) -> Self {
        Self {
            control: Some(control),
            ..self
        }
    }

    /// The run's body for the project `slug`.
    fn body(&self, slug: &str, spec: SpecUuid) -> serde_json::Value {
        let mut job = serde_json::json!({
            "image": format!("localhost/{slug}@{}", Side::Candidate.digest()),
            "spec": spec,
            "iter": self.iter,
            "allow_failure": self.allow_failure,
            "split": self.split.then_some(true),
        });
        merge(&mut job, &self.job);
        if let Some(options) = &self.control {
            let mut control = serde_json::json!({ "image": format!("localhost/{slug}@{}", Side::Control.digest()) });
            merge(&mut control, options);
            set(&mut job, "control", control);
        }
        let mut body = serde_json::json!({
            "project": slug,
            "branch": self.branch,
            "testbed": "localhost",
            "start_time": "2024-01-01T00:00:00Z",
            "end_time": "2024-01-01T00:01:00Z",
            "results": [],
            "bmf_version": 0,
            "settings": { "adapter": "json" },
            "job": job,
        });
        if let Some(hash) = self.hash {
            set(&mut body, "hash", serde_json::json!(git_hash(hash)));
        }
        if let Some(start_point) = &self.start_point {
            set(&mut body, "start_point", start_point.clone());
        }
        if let Some(max_sample_size) = self.max_sample_size {
            set(
                &mut body,
                "thresholds",
                serde_json::json!({
                "models": {
                    "latency": {
                        "test": "percentage",
                        "max_sample_size": max_sample_size,
                        "upper_boundary": 0.1,
                    }
                }
                }),
            );
        }
        body
    }
}

/// An execution as stored: its iteration, side, position, and status.
#[derive(Debug, diesel::QueryableByName)]
struct Execution {
    #[diesel(sql_type = diesel::sql_types::Integer)]
    iteration: i32,
    #[diesel(sql_type = diesel::sql_types::Integer)]
    side: i32,
    #[diesel(sql_type = diesel::sql_types::Integer)]
    position: i32,
}

/// An experiment that a server stopped after its last result, before the job was `Completed`.
struct Stopped {
    report: String,
    control: String,
    control_execution: JobUuid,
    first: Side,
}

impl Stopped {
    /// The value of the candidate's run and of the control's.
    fn values(&self) -> (f64, f64) {
        match self.first {
            Side::Candidate => (1.0, 2.0),
            Side::Control => (2.0, 1.0),
        }
    }
}

/// A report's job as 3 readers show it: the report API's job, the console run listing's jobs of
/// the report's run, and the status on the console's report page.
#[derive(Debug, PartialEq)]
struct JobViews {
    job: Option<serde_json::Value>,
    run_jobs: Option<serde_json::Value>,
    status: Option<String>,
}

/// A server with a mock clock that moves 10 seconds at each run, a project, and a spec.
struct Lab {
    server: TestServer,
    time: Arc<AtomicI64>,
    heartbeat_timeout: Option<std::time::Duration>,
    admin: TestUser,
    label: String,
    slug: String,
    spec_uuid: SpecUuid,
    spec_id: i32,
}

impl Lab {
    async fn new(label: &str) -> Self {
        Self::with_plan(label, false, None).await
    }

    /// A lab whose organization has a Bencher Plus plan.
    async fn plus(label: &str) -> Self {
        Self::with_plan(label, true, None).await
    }

    /// A Plus lab whose heartbeat timeout outlasts the test, for a test that leaves executions in
    /// flight without heartbeats while other runners act.
    async fn plus_without_heartbeat_timeout(label: &str) -> Self {
        Self::with_plan(label, true, Some(std::time::Duration::from_hours(1))).await
    }

    async fn with_plan(
        label: &str,
        plus: bool,
        heartbeat_timeout: Option<std::time::Duration>,
    ) -> Self {
        let time = Arc::new(AtomicI64::new(DateTime::TEST.timestamp()));
        let server = TestServer::new_with_options(server_options(&time, heartbeat_timeout)).await;
        let admin = server
            .signup("Admin", &format!("experiments-{label}@example.com"))
            .await;
        let org = server
            .create_org(&admin, &format!("Experiments {label}"))
            .await;
        let project = server
            .create_project(&admin, &org, &format!("Experiments {label}"))
            .await;
        if plus {
            server.license_org(&admin, &org).await;
        }
        let (spec_uuid, spec_id) = insert_test_spec(&server);
        Self {
            server,
            time,
            heartbeat_timeout,
            admin,
            label: label.to_owned(),
            slug: project.slug.to_string(),
            spec_uuid,
            spec_id,
        }
    }

    fn advance(&self) {
        self.time.fetch_add(10, Ordering::Relaxed);
    }

    /// Submit `run` and return its report's UUID.
    async fn run(&self, run: Run) -> String {
        uuid_of(&self.submit(run).await)
    }

    /// Submit `run` and return the report the response holds.
    #[expect(clippy::expect_used, reason = "test helper")]
    async fn submit(&self, run: Run) -> serde_json::Value {
        self.advance();
        let resp = self
            .server
            .client
            .post(self.server.api_url("/v0/run"))
            .header(
                bencher_json::AUTHORIZATION,
                bencher_json::bearer_header(&self.admin.token),
            )
            .json(&run.body(&self.slug, self.spec_uuid))
            .send()
            .await
            .expect("Request failed");
        assert_eq!(resp.status(), http::StatusCode::CREATED, "submit the run");
        resp.json().await.expect("Failed to parse the report")
    }

    /// Submit `run` with no token to a new project `slug`, which the run makes unclaimed, and
    /// return the report the response holds.
    #[expect(clippy::expect_used, reason = "test helper")]
    async fn submit_unclaimed(&self, slug: &str, run: Run) -> serde_json::Value {
        let mut body = run.body(slug, self.spec_uuid);
        set(
            &mut body,
            "context",
            serde_json::json!({ "bencher.dev/v0/repo/name": slug }),
        );
        let resp = self
            .server
            .client
            .post(self.server.api_url("/v0/run"))
            .json(&body)
            .send()
            .await
            .expect("Request failed");
        let status = resp.status();
        let body = resp.text().await.expect("Failed to read the response");
        assert_eq!(status, http::StatusCode::CREATED, "{body}");
        serde_json::from_str(&body).expect("Failed to parse the report")
    }

    /// Submit a plain run and run each of its executions to `value`.
    async fn plain(&self, runner: &mut FakeRunner, run: Run, value: f64) -> String {
        let report = self.run(run).await;
        while let Some(execution) = runner.poll().await {
            self.advance();
            runner.run(execution.uuid, stdout(value)).await;
        }
        assert_eq!(
            self.job_status(&report),
            JobStatus::Processed,
            "the plain run is processed"
        );
        report
    }

    /// Submit an experiment and run its candidate to `candidate` and its control to `control`.
    async fn experiment(
        &self,
        runner: &mut FakeRunner,
        run: Run,
        candidate: f64,
        control: f64,
    ) -> String {
        let report = self.run(run).await;
        while let Some(execution) = runner.poll().await {
            self.advance();
            let output = match Side::of(&execution) {
                Side::Candidate => stdout(candidate),
                Side::Control => stdout(control),
            };
            runner.run(execution.uuid, output).await;
        }
        assert_eq!(
            self.job_status(&report),
            JobStatus::Processed,
            "the experiment is processed"
        );
        report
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
        }
    }

    /// What a server restart runs: the job recovery at startup.
    async fn restart(&self) {
        let log = slog::Logger::root(slog::Discard, slog::o!());
        bencher_config::spawn_job_recovery(&log, self.server.context()).await;
    }

    /// Stop the server and start another on its database, as the API's own restart does, then run
    /// the job recovery its start runs. Nothing of the old process carries over.
    async fn reboot(self) -> Self {
        let Self {
            server,
            time,
            heartbeat_timeout,
            admin,
            label,
            slug,
            spec_uuid,
            spec_id,
        } = self;
        let server = server
            .restart(server_options(&time, heartbeat_timeout))
            .await;
        let log = slog::Logger::root(slog::Discard, slog::o!());
        bencher_config::spawn_job_recovery(&log, server.context()).await;
        Self {
            server,
            time,
            heartbeat_timeout,
            admin,
            label,
            slug,
            spec_uuid,
            spec_id,
        }
    }

    /// The report the candidate report names as its control.
    async fn control_of(&self, report: &str) -> Option<String> {
        self.report_json(report)
            .await
            .get("control")
            .and_then(serde_json::Value::as_str)
            .map(ToOwned::to_owned)
    }

    async fn report_alerts(&self, report: &str) -> usize {
        self.report_json(report)
            .await
            .get("alerts")
            .and_then(serde_json::Value::as_array)
            .map_or(0, Vec::len)
    }

    #[expect(clippy::expect_used, reason = "test helper")]
    async fn report_json(&self, report: &str) -> serde_json::Value {
        let resp = self
            .server
            .client
            .get(
                self.server
                    .api_url(&format!("/v0/projects/{}/reports/{report}", self.slug)),
            )
            .header(
                bencher_json::AUTHORIZATION,
                bencher_json::bearer_header(&self.admin.token),
            )
            .send()
            .await
            .expect("Request failed");
        assert_eq!(resp.status(), http::StatusCode::OK, "get the report");
        resp.json().await.expect("Failed to parse the report")
    }

    #[expect(clippy::expect_used, reason = "test helper")]
    fn job_status(&self, report: &str) -> JobStatus {
        let job: JobUuid = schema::job::table
            .inner_join(schema::report::table)
            .filter(schema::report::uuid.eq(report))
            .select(schema::job::uuid)
            .first(&mut self.server.db_conn())
            .expect("Failed to get the report's job");
        get_status(&self.server, job)
    }

    /// The report's values, as their iteration and value, in order.
    #[expect(clippy::expect_used, reason = "test helper")]
    fn values(&self, report: &str) -> Vec<(i32, f64)> {
        schema::metric::table
            .inner_join(schema::report_benchmark::table.inner_join(schema::report::table))
            .filter(schema::report::uuid.eq(report))
            .select((schema::report_benchmark::iteration, schema::metric::value))
            .order(schema::report_benchmark::iteration)
            .load(&mut self.server.db_conn())
            .expect("Failed to load the values")
    }

    /// The baseline of each boundary of the report's metrics.
    #[expect(clippy::expect_used, reason = "test helper")]
    fn baselines(&self, report: &str) -> Vec<f64> {
        schema::boundary::table
            .inner_join(
                schema::metric::table
                    .inner_join(schema::report_benchmark::table.inner_join(schema::report::table)),
            )
            .filter(schema::report::uuid.eq(report))
            .select(schema::boundary::baseline)
            .load::<Option<f64>>(&mut self.server.db_conn())
            .expect("Failed to load the baselines")
            .into_iter()
            .flatten()
            .collect()
    }

    #[expect(clippy::expect_used, reason = "test helper")]
    fn boundaries(&self, report: &str) -> i64 {
        schema::boundary::table
            .inner_join(
                schema::metric::table
                    .inner_join(schema::report_benchmark::table.inner_join(schema::report::table)),
            )
            .filter(schema::report::uuid.eq(report))
            .count()
            .get_result(&mut self.server.db_conn())
            .expect("Failed to count the boundaries")
    }

    #[expect(clippy::expect_used, reason = "test helper")]
    fn alerts(&self, report: &str) -> i64 {
        schema::alert::table
            .inner_join(schema::report::table)
            .filter(schema::report::uuid.eq(report))
            .count()
            .get_result(&mut self.server.db_conn())
            .expect("Failed to count the alerts")
    }

    /// The branch and version number a report is on.
    #[expect(clippy::expect_used, reason = "test helper")]
    fn place(&self, report: &str) -> (String, i32) {
        #[derive(diesel::QueryableByName)]
        struct Place {
            #[diesel(sql_type = diesel::sql_types::Text)]
            branch: String,
            #[diesel(sql_type = diesel::sql_types::Integer)]
            number: i32,
        }
        let place: Place = diesel::sql_query(
            "SELECT branch.name AS branch, version.number AS number FROM report
                INNER JOIN head ON head.id = report.head_id
                INNER JOIN branch ON branch.id = head.branch_id
                INNER JOIN version ON version.id = report.version_id
                WHERE report.uuid = ?",
        )
        .bind::<diesel::sql_types::Text, _>(report)
        .get_result(&mut self.server.db_conn())
        .expect("Failed to load the report's place");
        (place.branch, place.number)
    }

    /// The number of the version of `hash`.
    #[expect(clippy::expect_used, reason = "test helper")]
    fn version(&self, hash: u32) -> i32 {
        schema::version::table
            .filter(schema::version::hash.eq(git_hash(hash)))
            .select(schema::version::number)
            .first(&mut self.server.db_conn())
            .expect("Failed to load the version")
    }

    #[expect(clippy::expect_used, reason = "test helper")]
    fn reports_on(&self, branch: &str) -> i64 {
        #[derive(diesel::QueryableByName)]
        struct Count {
            #[diesel(sql_type = diesel::sql_types::BigInt)]
            count: i64,
        }
        diesel::sql_query(
            "SELECT COUNT(*) AS count FROM report
                INNER JOIN head ON head.id = report.head_id
                INNER JOIN branch ON branch.id = head.branch_id
                WHERE branch.name = ?",
        )
        .bind::<diesel::sql_types::Text, _>(branch)
        .get_result::<Count>(&mut self.server.db_conn())
        .expect("Failed to count the reports")
        .count
    }

    /// The report's job's executions, in iteration order and then position order.
    #[expect(clippy::expect_used, reason = "test helper")]
    fn executions(&self, report: &str) -> Vec<Execution> {
        diesel::sql_query(
            "SELECT job_execution.iteration, job_execution.side, job_execution.position
                FROM job_execution
                INNER JOIN job ON job.id = job_execution.job_id
                INNER JOIN report ON report.id = job.report_id
                WHERE report.uuid = ?
                ORDER BY job_execution.iteration, job_execution.position",
        )
        .bind::<diesel::sql_types::Text, _>(report)
        .load(&mut self.server.db_conn())
        .expect("Failed to load the executions")
    }

    #[expect(clippy::expect_used, reason = "test helper")]
    fn execution(&self, execution: JobUuid) -> Execution {
        diesel::sql_query("SELECT iteration, side, position FROM job_execution WHERE uuid = ?")
            .bind::<diesel::sql_types::Text, _>(execution.to_string())
            .get_result(&mut self.server.db_conn())
            .expect("Failed to load the execution")
    }

    /// Every metric of the project's reports.
    #[expect(clippy::expect_used, reason = "test helper")]
    fn metrics(&self) -> i64 {
        schema::metric::table
            .count()
            .get_result(&mut self.server.db_conn())
            .expect("Failed to count the metrics")
    }

    #[expect(clippy::expect_used, reason = "test helper")]
    fn all_boundaries(&self) -> i64 {
        schema::boundary::table
            .count()
            .get_result(&mut self.server.db_conn())
            .expect("Failed to count the boundaries")
    }

    #[expect(clippy::expect_used, reason = "test helper")]
    fn report_benchmarks(&self, report: &str) -> i64 {
        schema::report_benchmark::table
            .inner_join(schema::report::table)
            .filter(schema::report::uuid.eq(report))
            .count()
            .get_result(&mut self.server.db_conn())
            .expect("Failed to count the report's benchmarks")
    }

    #[expect(clippy::expect_used, reason = "test helper")]
    fn branch_archived(&self, branch: &str) -> bool {
        schema::branch::table
            .filter(schema::branch::name.eq(branch))
            .select(schema::branch::archived)
            .first::<Option<DateTime>>(&mut self.server.db_conn())
            .expect("Failed to get the branch")
            .is_some()
    }

    /// Archive the branch through the API.
    #[expect(clippy::expect_used, reason = "test helper")]
    async fn archive_branch(&self, branch: &str) {
        let resp = self
            .server
            .client
            .patch(
                self.server
                    .api_url(&format!("/v0/projects/{}/branches/{branch}", self.slug)),
            )
            .header(
                bencher_json::AUTHORIZATION,
                bencher_json::bearer_header(&self.admin.token),
            )
            .json(&serde_json::json!({ "archived": true }))
            .send()
            .await
            .expect("Request failed");
        assert_eq!(resp.status(), http::StatusCode::OK, "archive the branch");
    }

    /// Create the branch through the API, from the latest version of `start_point`.
    #[expect(clippy::expect_used, reason = "test helper")]
    async fn create_branch(&self, branch: &str, start_point: &str) {
        let resp = self
            .server
            .client
            .post(
                self.server
                    .api_url(&format!("/v0/projects/{}/branches", self.slug)),
            )
            .header(
                bencher_json::AUTHORIZATION,
                bencher_json::bearer_header(&self.admin.token),
            )
            .json(&serde_json::json!({
                "name": branch,
                "start_point": { "branch": start_point },
            }))
            .send()
            .await
            .expect("Request failed");
        assert_eq!(
            resp.status(),
            http::StatusCode::CREATED,
            "create the branch"
        );
    }

    /// Delete the branch through the API, and return the response's status.
    #[expect(clippy::expect_used, reason = "test helper")]
    async fn delete_branch(&self, branch: &str) -> http::StatusCode {
        self.server
            .client
            .delete(
                self.server
                    .api_url(&format!("/v0/projects/{}/branches/{branch}", self.slug)),
            )
            .header(
                bencher_json::AUTHORIZATION,
                bencher_json::bearer_header(&self.admin.token),
            )
            .send()
            .await
            .expect("Request failed")
            .status()
    }

    /// Put the report's job back to `Completed` as a server leaves it when it stops after the
    /// control's results commit: the candidate report holds none of its results, nor the job's
    /// duration that commits with them.
    #[expect(clippy::expect_used, reason = "test helper")]
    fn uncomplete(&self, report: &str) {
        let mut conn = self.server.db_conn();
        for sql in [
            "DELETE FROM report_benchmark WHERE report_id = (SELECT id FROM report WHERE uuid = ?)",
            "DELETE FROM metric_count_by_report
                WHERE report_id = (SELECT id FROM report WHERE uuid = ?)",
            "DELETE FROM job_duration_by_report
                WHERE report_id = (SELECT id FROM report WHERE uuid = ?)",
            "UPDATE report SET resolved_adapter = NULL, parse_outcome = NULL WHERE uuid = ?",
            "UPDATE job SET status = 3 WHERE report_id = (SELECT id FROM report WHERE uuid = ?)",
        ] {
            diesel::sql_query(sql)
                .bind::<diesel::sql_types::Text, _>(report)
                .execute(&mut conn)
                .expect("Failed to put the job back to Completed");
        }
    }

    #[expect(clippy::expect_used, reason = "test helper")]
    fn branch_head(&self, branch: &str) -> Option<i32> {
        schema::branch::table
            .filter(schema::branch::name.eq(branch))
            .select(schema::branch::head_id)
            .first(&mut self.server.db_conn())
            .expect("Failed to get the branch's head")
    }

    #[expect(clippy::expect_used, reason = "test helper")]
    fn report_head(&self, report: &str) -> i32 {
        schema::report::table
            .filter(schema::report::uuid.eq(report))
            .select(schema::report::head_id)
            .first(&mut self.server.db_conn())
            .expect("Failed to get the report's head")
    }

    /// Make the write of the report's results at `iteration` fail, as a failure of its processing
    /// there.
    #[expect(clippy::expect_used, reason = "test helper")]
    fn fail_report_iteration(&self, report: &str, iteration: i32) {
        diesel::sql_query(format!(
            "CREATE TRIGGER fail_report_iteration BEFORE INSERT ON report_benchmark
                WHEN NEW.report_id = (SELECT id FROM report WHERE uuid = '{report}')
                    AND NEW.iteration = {iteration}
                BEGIN SELECT RAISE(ABORT, 'injected failure'); END"
        ))
        .execute(&mut self.server.db_conn())
        .expect("Failed to create the trigger");
    }

    /// How the report API, the console's run listing, and the console's report page show the
    /// report's job.
    async fn job_views(&self, report: &str) -> JobViews {
        let job = self.report_json(report).await.get("job").cloned();
        let (branch, number) = self.place(report);
        let run_jobs = self.console_run(&branch, number).await.get("jobs").cloned();
        let page_job = self
            .console_json(&format!("reports/{report}"))
            .await
            .get("job")
            .cloned();
        let status = page_job
            .as_ref()
            .and_then(|job| job.get("status"))
            .and_then(serde_json::Value::as_str)
            .map(ToOwned::to_owned);
        JobViews {
            job,
            run_jobs,
            status,
        }
    }

    /// The console run listing's run of the branch's version `number`.
    #[expect(clippy::expect_used, reason = "test helper")]
    async fn console_run(&self, branch: &str, number: i32) -> serde_json::Value {
        let runs = self.console_json("runs").await;
        runs.get("runs")
            .and_then(serde_json::Value::as_array)
            .and_then(|runs| {
                runs.iter().find(|run| {
                    run.pointer("/branch/name")
                        .and_then(serde_json::Value::as_str)
                        == Some(branch)
                        && run.get("number").and_then(serde_json::Value::as_i64)
                            == Some(i64::from(number))
                })
            })
            .cloned()
            .expect("the run is listed")
    }

    #[expect(clippy::expect_used, reason = "test helper")]
    async fn console_json(&self, path: &str) -> serde_json::Value {
        let resp = self
            .server
            .client
            .get(
                self.server
                    .api_url(&format!("/v0/console/projects/{}/{path}", self.slug)),
            )
            .header(
                bencher_json::AUTHORIZATION,
                bencher_json::bearer_header(&self.admin.token),
            )
            .send()
            .await
            .expect("Request failed");
        assert_eq!(resp.status(), http::StatusCode::OK, "get {path}");
        resp.json().await.expect("Failed to parse the console page")
    }

    /// The error the report's job recorded with its `Failed` status.
    #[expect(clippy::expect_used, reason = "test helper")]
    fn job_error(&self, report: &str) -> Option<String> {
        schema::job::table
            .inner_join(schema::report::table)
            .filter(schema::report::uuid.eq(report))
            .select(schema::job::error)
            .first(&mut self.server.db_conn())
            .expect("Failed to get the report's job")
    }

    /// Give the report's branch a threshold for `latency` whose z-score boundary is no percentile,
    /// so its detection refuses a result that has a history.
    #[expect(clippy::expect_used, reason = "test helper")]
    fn refuse_detection(&self, report: &str) {
        let mut conn = self.server.db_conn();
        let (project_id, branch_id, testbed_id): (i32, i32, i32) = schema::report::table
            .inner_join(schema::head::table)
            .filter(schema::report::uuid.eq(report))
            .select((
                schema::report::project_id,
                schema::head::branch_id,
                schema::report::testbed_id,
            ))
            .first(&mut conn)
            .expect("Failed to get the report's branch");
        let measure_id: i32 = schema::measure::table
            .filter(schema::measure::project_id.eq(project_id))
            .filter(schema::measure::slug.eq("latency"))
            .select(schema::measure::id)
            .first(&mut conn)
            .expect("Failed to get the measure");
        let threshold_uuid = ThresholdUuid::new();
        diesel::insert_into(schema::threshold::table)
            .values((
                schema::threshold::uuid.eq(threshold_uuid),
                schema::threshold::project_id.eq(project_id),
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
                schema::model::test.eq(ModelTest::ZScore),
                schema::model::min_sample_size.eq(Some(1i64)),
                schema::model::upper_boundary.eq(Some(2.0)),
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
    }

    /// Set the mode of every file the lab stores under `part`, and of their directories.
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

    /// Every file the lab stores under `part`.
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

    /// An experiment of 1 iteration run to its last result with its move to `Completed` refused,
    /// as a server that stops there leaves it: `Running`, with its output stored. Its first
    /// execution runs to 1, and its second to 2.
    #[expect(clippy::expect_used, reason = "test helper")]
    async fn stopped_before_completed(&self, runner: &mut FakeRunner) -> Stopped {
        let report = self.run(Run::experiment("main").hash(1)).await;
        let control = self.control_of(&report).await.expect("a control report");
        let first = runner.claim().await;
        self.advance();
        runner.run(first.uuid, stdout(1.0)).await;
        let second = runner.claim().await;
        runner.running().await;
        self.fail_job_completion(true);
        runner
            .send_only(RunnerMessage::Completed {
                job: second.uuid,
                results: vec![stdout(2.0)],
            })
            .await;
        runner.closed().await;
        self.fail_job_completion(false);
        assert_eq!(
            self.job_status(&report),
            JobStatus::Running,
            "the job is not Completed"
        );
        let first_side = Side::of(&first);
        let control_execution = if first_side == Side::Control {
            first.uuid
        } else {
            second.uuid
        };
        Stopped {
            report,
            control,
            control_execution,
            first: first_side,
        }
    }

    /// The file that stores the execution's output.
    #[expect(clippy::expect_used, reason = "test helper")]
    fn execution_file(&self, execution: JobUuid) -> Utf8PathBuf {
        let uuid = execution.to_string();
        let mut files = self
            .stored_files(EXECUTION_OUTPUTS)
            .into_iter()
            .filter(|path| path.as_str().contains(&uuid));
        let file = files.next().expect("the execution's output is stored");
        assert_eq!(files.next(), None, "1 file per execution");
        file
    }

    /// The report's warnings.
    #[expect(clippy::expect_used, reason = "test helper")]
    fn warnings(&self, report: &str) -> i64 {
        schema::report_warning::table
            .inner_join(schema::report::table)
            .filter(schema::report::uuid.eq(report))
            .count()
            .get_result(&mut self.server.db_conn())
            .expect("Failed to count the warnings")
    }

    /// Give the report a warning, as its processing writes one.
    #[expect(clippy::expect_used, reason = "test helper")]
    fn warn(&self, report: &str) {
        diesel::sql_query(
            "INSERT INTO report_warning (report_id, resource, action, count)
                SELECT id, 3, 1, 1 FROM report WHERE uuid = ?",
        )
        .bind::<diesel::sql_types::Text, _>(report)
        .execute(&mut self.server.db_conn())
        .expect("Failed to insert the warning");
    }

    /// Every job duration, each the marker of a whole report.
    #[expect(clippy::expect_used, reason = "test helper")]
    fn job_durations(&self) -> i64 {
        schema::job_duration_by_report::table
            .count()
            .get_result(&mut self.server.db_conn())
            .expect("Failed to count the job durations")
    }

    /// Stop failing the report's results, and put its failed job back to `Completed` with no
    /// error, as a server leaves it when it stops after a failed try and before the job is
    /// `Failed`.
    #[expect(clippy::expect_used, reason = "test helper")]
    fn unfail(&self, report: &str) {
        let mut conn = self.server.db_conn();
        diesel::sql_query("DROP TRIGGER fail_report_results")
            .execute(&mut conn)
            .expect("Failed to drop the trigger");
        diesel::sql_query(
            "UPDATE job SET status = 3, error = NULL
                WHERE report_id = (SELECT id FROM report WHERE uuid = ?)",
        )
        .bind::<diesel::sql_types::Text, _>(report)
        .execute(&mut conn)
        .expect("Failed to put the job back to Completed");
    }

    /// Make every write of the report's results fail, as a failure of its processing.
    #[expect(clippy::expect_used, reason = "test helper")]
    fn fail_report_results(&self, report: &str) {
        diesel::sql_query(format!(
            "CREATE TRIGGER fail_report_results BEFORE INSERT ON report_benchmark
                WHEN NEW.report_id = (SELECT id FROM report WHERE uuid = '{report}')
                BEGIN SELECT RAISE(ABORT, 'injected failure'); END"
        ))
        .execute(&mut self.server.db_conn())
        .expect("Failed to create the trigger");
    }

    /// Make every move of a job to `Completed` fail, or stop that.
    #[expect(clippy::expect_used, reason = "test helper")]
    fn fail_job_completion(&self, fail: bool) {
        let sql = if fail {
            "CREATE TRIGGER fail_job_completion BEFORE UPDATE OF status ON job
                WHEN NEW.status = 3
                BEGIN SELECT RAISE(ABORT, 'injected failure'); END"
        } else {
            "DROP TRIGGER fail_job_completion"
        };
        diesel::sql_query(sql)
            .execute(&mut self.server.db_conn())
            .expect("Failed to toggle the trigger");
    }
}

/// A runner that speaks the channel protocol by hand.
struct FakeRunner {
    ws: WsStream,
    uuid: RunnerUuid,
    key: String,
}

impl FakeRunner {
    /// Send `Ready` and return the execution the server sends, if any, within 1 second.
    #[expect(clippy::expect_used, clippy::panic, reason = "test helper")]
    async fn poll(&mut self) -> Option<JsonClaimedJob> {
        let ready = RunnerMessage::Ready(JsonReady::new(
            Some(PollTimeout::try_from(1).expect("Invalid poll timeout")),
            Some(runner_metadata()),
        ));
        self.send_only(ready).await;
        match recv_server_msg(&mut self.ws).await {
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

    async fn send_only(&mut self, msg: RunnerMessage) {
        send_runner_msg(&mut self.ws, &msg).await;
    }

    async fn send(&mut self, msg: RunnerMessage) -> ServerMessage {
        self.send_only(msg).await;
        recv_server_msg(&mut self.ws).await
    }

    async fn acked(&mut self, msg: RunnerMessage) {
        let ack = self.send(msg).await;
        assert!(matches!(ack, ServerMessage::Ack { .. }), "{ack:?}");
    }

    async fn running(&mut self) {
        self.acked(RunnerMessage::Running).await;
    }

    /// Run the execution to `output`: a run that exits non-zero completes as a failed run.
    async fn run(&mut self, execution: JobUuid, output: JsonIterationOutput) {
        self.running().await;
        self.acked(RunnerMessage::Completed {
            job: execution,
            results: vec![output],
        })
        .await;
    }

    /// Complete the running execution with `output`.
    async fn run_to(&mut self, execution: JobUuid, output: JsonIterationOutput) {
        self.acked(RunnerMessage::Completed {
            job: execution,
            results: vec![output],
        })
        .await;
    }

    /// A new channel for the same runner.
    async fn reconnect(&self, lab: &Lab) -> Self {
        Self {
            ws: connect_channel_ws(&lab.server, self.uuid, &self.key).await,
            uuid: self.uuid,
            key: self.key.clone(),
        }
    }

    /// The execution in flight gets `Cancel` at its next heartbeat; the runner acknowledges it,
    /// and then a result it sends anyway is acknowledged and discarded.
    async fn canceled_at_heartbeat(&mut self, execution: JobUuid) {
        let reply = self.send(RunnerMessage::Heartbeat).await;
        assert!(matches!(reply, ServerMessage::Cancel), "{reply:?}");
        self.acked(RunnerMessage::Completed {
            job: execution,
            results: vec![stdout(9.0)],
        })
        .await;
    }

    /// Wait, up to 10 seconds, until the server closes the channel.
    async fn closed(&mut self) {
        use futures::StreamExt as _;
        use tokio_tungstenite::tungstenite::Message;
        let next = tokio::time::timeout(std::time::Duration::from_secs(10), self.ws.next()).await;
        assert!(
            matches!(next, Ok(None | Some(Ok(Message::Close(_)) | Err(_)))),
            "Expected the channel to close, got: {next:?}"
        );
    }
}

/// A server whose clock reads `time`, with `heartbeat_timeout` if given.
fn server_options(
    time: &Arc<AtomicI64>,
    heartbeat_timeout: Option<std::time::Duration>,
) -> TestServerOptions {
    let time = Arc::clone(time);
    let clock = bencher_json::Clock::Custom(Arc::new(move || {
        DateTime::try_from(time.load(Ordering::Relaxed)).unwrap_or(DateTime::TEST)
    }));
    TestServerOptions {
        clock: Some(clock),
        heartbeat_timeout,
        ..TestServerOptions::default()
    }
}

/// A stored file's mode, and its directory's: the file cannot be read.
const NO_ACCESS: (u32, u32) = (0o000, 0o755);

/// A stored file's mode, and its directory's: as the store writes them.
const WRITABLE: (u32, u32) = (0o644, 0o755);

/// Where the lab stores each job's output.
const JOB_OUTPUTS: &str = "output/v0/jobs";

/// Where the lab stores each execution's output.
const EXECUTION_OUTPUTS: &str = "output/v0/executions";

/// The UUID of a report the API returned.
#[expect(clippy::expect_used, reason = "test helper")]
fn uuid_of(report: &serde_json::Value) -> String {
    report
        .get("uuid")
        .and_then(serde_json::Value::as_str)
        .expect("The report has a UUID")
        .to_owned()
}

/// Set `key` of the JSON object `object` to `value`.
fn set(object: &mut serde_json::Value, key: &str, value: serde_json::Value) {
    if let Some(object) = object.as_object_mut() {
        object.insert(key.to_owned(), value);
    }
}

/// Merge the keys of `added` into `object`.
fn merge(object: &mut serde_json::Value, added: &serde_json::Value) {
    if let (Some(object), Some(added)) = (object.as_object_mut(), added.as_object()) {
        object.extend(added.clone());
    }
}

fn git_hash(hash: u32) -> String {
    format!("{hash:040x}")
}

fn bmf_text(value: f64) -> String {
    serde_json::json!({ "bench": { "latency": { "value": value } } }).to_string()
}

/// A run of `value` on stdout.
fn stdout(value: f64) -> JsonIterationOutput {
    JsonIterationOutput {
        exit_code: 0,
        stdout: Some(bmf_text(value)),
        stderr: None,
        output: None,
    }
}

/// A run that exited non-zero with no output.
fn exit(code: i32) -> JsonIterationOutput {
    JsonIterationOutput {
        exit_code: code,
        stdout: None,
        stderr: None,
        output: None,
    }
}
