//! The counts a runner reads of each execution's guest land on the benchmark the job's image
//! names, as ordinary metrics marked by the `bencher.` parameters.

use bencher_api_tests::TestServer;
use bencher_json::{
    BigInt, DateTime, JobStatus, JobUuid, ParameterSet, ProjectSlug, ProjectUuid,
    project::report::{ParseOutcome, ReportWarningAction, ReportWarningResource},
    runner::{
        CounterEvent, CounterRing, CounterValue, JsonCounter, JsonIterationOutput, JsonJobOutput,
    },
};
use bencher_schema::{
    model::{
        organization::{OrganizationId, license::count_active_series},
        runner::reprocess_completed_jobs,
    },
    schema,
};
use diesel::{ExpressionMethods as _, JoinOnDsl as _, QueryDsl as _, RunQueryDsl as _};

use super::{
    common::{
        create_sibling_report, create_test_report, get_project_id,
        insert_test_job_with_bmf_version, insert_test_spec, set_job_status,
    },
    get_status,
    iterations::{Stored, stdout, stored, v0, warnings},
    report_parse,
};

const IMAGE: &str = "registry.bencher.dev/my-project/client:v1";

/// Each execution's counts are stored with its iteration, under the image's repository, each
/// ring its own variant, and the job's own results are unchanged.
///
/// Kills: counts on the job's benchmark, counts that keep the image's registry or tag in the
/// name, rings that share a variant, a line with no command, a raw count stored in place of the
/// reported one, and counts that replace or move the job's own results.
#[tokio::test]
async fn counts_land_on_the_image_s_benchmark() {
    let results = vec![
        counted(
            stdout(&v0("bench", "latency", 1.0)),
            &[
                counter(CounterEvent::Instructions, CounterRing::User, 1_000, 1_500),
                counter(CounterEvent::Instructions, CounterRing::Kernel, 10, 7),
                counter(CounterEvent::Cycles, CounterRing::User, 4_000, 4_400),
            ],
        ),
        counted(
            stdout(&v0("bench", "latency", 2.0)),
            &[counter(
                CounterEvent::Instructions,
                CounterRing::User,
                1_001,
                1_500,
            )],
        ),
    ];
    let (server, report_id, job_uuid) = run_job("land", results).await;

    assert_eq!(get_status(&server, job_uuid), JobStatus::Processed);
    assert_eq!(
        stored_variants(&server, report_id),
        vec![
            (
                0,
                "bench".to_owned(),
                "{}".to_owned(),
                "latency".to_owned(),
                1.0
            ),
            (
                0,
                "my-project/client".to_owned(),
                kernel(),
                "instructions".to_owned(),
                -3.0
            ),
            (
                0,
                "my-project/client".to_owned(),
                user(),
                "cycles".to_owned(),
                400.0
            ),
            (
                0,
                "my-project/client".to_owned(),
                user(),
                "instructions".to_owned(),
                500.0
            ),
            (
                1,
                "bench".to_owned(),
                "{}".to_owned(),
                "latency".to_owned(),
                2.0
            ),
            (
                1,
                "my-project/client".to_owned(),
                user(),
                "instructions".to_owned(),
                499.0
            ),
        ]
    );
}

/// A job's own benchmark with the image's name keeps its own metrics beside the counts.
///
/// Kills: counts that take the place of the entries the job wrote for that benchmark.
#[tokio::test]
async fn counts_join_the_job_s_own_benchmark_of_the_image_s_name() {
    let results = vec![counted(
        stdout(&v0("my-project/client", "latency", 1.0)),
        &[counter(
            CounterEvent::Instructions,
            CounterRing::User,
            1_000,
            1_500,
        )],
    )];
    let (server, report_id, job_uuid) = run_job("same-name", results).await;

    assert_eq!(get_status(&server, job_uuid), JobStatus::Processed);
    assert_eq!(
        stored(&server, report_id),
        vec![
            value(0, "my-project/client", "instructions", 500.0),
            value(0, "my-project/client", "latency", 1.0),
        ]
    );
}

/// An execution that printed nothing keeps its place and its count between its neighbors, and the
/// iterations are written in order, so a later one is checked against the ones before it.
///
/// Kills: a count dropped with its execution's missing results, one stored on a neighbor's
/// iteration, and one written after the later iterations.
#[tokio::test]
async fn a_count_of_a_silent_execution_keeps_its_place() {
    let count = |raw: u64| {
        counter(
            CounterEvent::Instructions,
            CounterRing::User,
            1_000,
            1_000 + raw,
        )
    };
    let silent = JsonIterationOutput {
        stdout: None,
        ..stdout("")
    };
    let results = vec![
        counted(stdout(&v0("bench", "latency", 1.0)), &[count(10)]),
        counted(silent, &[count(20)]),
        counted(stdout(&v0("bench", "latency", 3.0)), &[count(30)]),
    ];
    let (server, report_id, job_uuid) = run_job("silent", results).await;

    assert_eq!(get_status(&server, job_uuid), JobStatus::Processed);
    let written: Vec<(i32, f64)> = schema::metric::table
        .inner_join(schema::report_benchmark::table.inner_join(schema::benchmark::table))
        .filter(schema::report_benchmark::report_id.eq(report_id))
        .filter(schema::benchmark::name.eq("my-project/client"))
        .order(schema::report_benchmark::id)
        .select((schema::report_benchmark::iteration, schema::metric::value))
        .load(&mut server.db_conn())
        .expect("Failed to load the counts");
    assert_eq!(written, [(0, 10.0), (1, 20.0), (2, 30.0)]);
}

/// An older runner sends no counts, and the report stores only the job's own results.
///
/// Kills: a missing field read as zero counts, or as an empty benchmark of the image.
#[tokio::test]
async fn an_older_runner_stores_no_counts() {
    let results = vec![stdout(&v0("bench", "latency", 1.0))];
    let (server, report_id, job_uuid) = run_job("older", results).await;

    assert_eq!(get_status(&server, job_uuid), JobStatus::Processed);
    assert_eq!(
        stored(&server, report_id),
        vec![value(0, "bench", "latency", 1.0)]
    );
    let benchmarks: Vec<String> = schema::benchmark::table
        .select(schema::benchmark::name)
        .load(&mut server.db_conn())
        .expect("Failed to load the benchmarks");
    assert_eq!(benchmarks, vec!["bench".to_owned()]);
}

/// Only a job that asks for its counts stores them, whatever its runner sends, and one processed
/// again after a restart stores the same.
///
/// Kills: counts stored for a job that never asked, by the first try or by a reprocess, and a flag
/// read as set once it is present.
#[tokio::test]
async fn only_a_job_that_asks_stores_its_counts() {
    let own = value(0, "bench", "latency", 1.0);
    let count = value(0, "my-project/client", "instructions", 500.0);
    for (label, profile, expected) in [
        ("asked", serde_json::json!(true), vec![own.clone(), count]),
        ("refused", serde_json::json!(false), vec![own.clone()]),
        ("silent", serde_json::Value::Null, vec![own]),
    ] {
        let project = Project::new(&format!("asks-{label}")).await;
        let config = serde_json::json!({ "image": IMAGE, "profile": profile });
        let job_uuid = project
            .process(project.report_id, None, config, vec![counted_once()])
            .await;

        for restarted in [false, true] {
            if restarted {
                restart_before_the_last_write(&project.server, project.report_id, job_uuid).await;
            }
            assert_eq!(get_status(&project.server, job_uuid), JobStatus::Processed);
            assert_eq!(
                stored(&project.server, project.report_id),
                expected,
                "{label}, restarted: {restarted}"
            );
        }
    }
}

/// A job that printed nothing has an empty report, however many counts its runner sent, at either
/// BMF version.
///
/// Kills: counts read as results of the job's own, which hide that its benchmark printed none.
#[tokio::test]
async fn the_counts_of_a_silent_job_leave_its_report_empty() {
    for bmf_version in [0, 1] {
        let silent = JsonIterationOutput {
            stdout: None,
            ..counted_once()
        };
        let (server, report_id, job_uuid) = run_job_at(
            &format!("empty-{bmf_version}"),
            Some(bmf_version),
            vec![silent],
        )
        .await;

        assert_eq!(get_status(&server, job_uuid), JobStatus::Processed);
        assert_eq!(
            stored(&server, report_id),
            vec![value(0, "my-project/client", "instructions", 500.0)],
            "BMF version {bmf_version}"
        );
        let (_adapter, outcome) = report_parse(&server, job_uuid);
        assert_eq!(
            outcome,
            Some(ParseOutcome::Empty),
            "BMF version {bmf_version}"
        );
    }
}

/// A benchmark prefix names the job's own benchmarks, at the version that has one, and never the
/// image's.
///
/// Kills: counts stored under the prefixed name, which starts a new series of them.
#[tokio::test]
async fn a_benchmark_prefix_leaves_the_image_s_benchmark() {
    for (bmf_version, own_name) in [(0, "bench"), (1, "api bench")] {
        let project = Project::new(&format!("prefix-{bmf_version}")).await;
        let results = vec![JsonIterationOutput {
            stdout: Some(own(bmf_version, 1.0)),
            ..counted_once()
        }];
        let config =
            serde_json::json!({ "image": IMAGE, "profile": true, "benchmark_prefix": "api " });
        let job_uuid = project
            .process(project.report_id, Some(bmf_version), config, results)
            .await;

        assert_eq!(get_status(&project.server, job_uuid), JobStatus::Processed);
        assert_eq!(
            stored(&project.server, project.report_id),
            vec![
                value(0, own_name, "latency", 1.0),
                value(0, "my-project/client", "instructions", 500.0),
            ],
            "BMF version {bmf_version}"
        );
    }
}

/// A recovered job uses the submitted parameters for its own results and its runner's counts.
#[tokio::test]
async fn run_parameters_reach_the_job_and_its_counter_threshold() {
    let project = Project::new("run-parameters").await;
    project
        .threshold(&serde_json::json!([{ "boost": true }]))
        .await;
    let results = vec![JsonIterationOutput {
        stdout: Some(own(1, 1.0)),
        ..counted_once()
    }];
    let config = serde_json::json!({
        "image": IMAGE, "profile": true, "parameters": { "boost": true }
    });
    let job = project
        .process(project.report_id, Some(1), config, results)
        .await;
    assert_eq!(get_status(&project.server, job), JobStatus::Processed);
    let runner =
        r#"{"bencher.command":"","bencher.ring":"user","bencher.source":"runner","boost":true}"#;
    assert_eq!(
        stored_variants(&project.server, project.report_id),
        vec![
            (
                0,
                "bench".to_owned(),
                r#"{"boost":true}"#.to_owned(),
                "latency".to_owned(),
                1.0
            ),
            (
                0,
                "my-project/client".to_owned(),
                runner.to_owned(),
                "instructions".to_owned(),
                500.0
            ),
        ]
    );
    assert_eq!(
        project.checked(),
        vec![(
            "my-project/client".to_owned(),
            runner.to_owned(),
            Some(0.75)
        )]
    );
}

/// A job processed again after a restart stores its counts once, whether the first try made the
/// report whole or stopped before its last write.
///
/// Kills: counts written outside the writes a reprocess clears, which a second try duplicates.
#[tokio::test]
async fn a_reprocess_stores_the_counts_once() {
    let results = vec![counted(
        stdout(&v0("bench", "latency", 1.0)),
        &[counter(
            CounterEvent::Instructions,
            CounterRing::User,
            1_000,
            1_500,
        )],
    )];
    let (server, report_id, job_uuid) = run_job("reprocess", results).await;
    let first = stored(&server, report_id);
    assert_eq!(first.len(), 2, "{first:?}");

    // A restart after the report was made whole.
    set_job_status(&server, job_uuid, JobStatus::Completed);
    reprocess(&server).await;
    assert_eq!(get_status(&server, job_uuid), JobStatus::Processed);
    assert_eq!(stored(&server, report_id), first);

    restart_before_the_last_write(&server, report_id, job_uuid).await;
    assert_eq!(get_status(&server, job_uuid), JobStatus::Processed);
    assert_eq!(stored(&server, report_id), first);
}

/// A job's own results that write a key only Bencher writes fail the job, and store nothing.
///
/// Kills: a job's output let through the refusal every other input has.
#[tokio::test]
async fn a_job_s_own_reserved_key_is_refused() {
    let payload = serde_json::json!({
        "bench": [{
            "parameters": { "bencher.source": "runner" },
            "measures": { "latency": { "value": 1.0 } },
        }]
    })
    .to_string();
    let (server, report_id, job_uuid) =
        run_job_at("reserved", Some(1), vec![stdout(&payload)]).await;

    assert_eq!(get_status(&server, job_uuid), JobStatus::Failed);
    assert_eq!(stored(&server, report_id), Vec::new());
}

/// Each command an image runs has its own series, which names the job's entrypoint and arguments
/// and none of its environment.
///
/// Kills: 2 commands of one image that share a line, and an environment variable in a line.
#[tokio::test]
async fn two_commands_of_one_image_form_two_lines() {
    let project = Project::new("commands").await;
    let mut lines = Vec::new();
    for size in ["16", "64"] {
        let report_id = create_sibling_report(&project.server, project.report_id);
        let config = serde_json::json!({
            "image": IMAGE, "profile": true,
            "entrypoint": ["/bin/bench"],
            "cmd": ["--size", size],
            "env": { "TOKEN": "hush" },
        });
        let job_uuid = project
            .process(report_id, None, config, vec![counted_once()])
            .await;
        assert_eq!(get_status(&project.server, job_uuid), JobStatus::Processed);
        lines.extend(
            stored_variants(&project.server, report_id)
                .into_iter()
                .filter(|(_, benchmark, ..)| benchmark == "my-project/client")
                .map(|(_, _, parameters, ..)| parameters),
        );
    }

    assert_eq!(
        lines,
        vec![
            line("user", "[/bin/bench] --size 16"),
            line("user", "[/bin/bench] --size 64"),
        ]
    );
}

/// A threshold checks the runner's lines as it checks any line: every one with no parameters
/// filter, and those its filter matches with one. Each line it checks joins the report's family,
/// so the level each is tested at is the boundary's chance over the lines checked.
///
/// Kills: a threshold that skips the runner's lines, a family that leaves them out, and a filter
/// on a `bencher.` key that matches every line or none.
#[tokio::test]
async fn a_threshold_checks_the_runner_s_lines_like_any_line() {
    let own = |size: u32| ("bench".to_owned(), format!(r#"{{"size":{size}}}"#));
    let runner = |ring: &str| ("my-project/client".to_owned(), line(ring, ""));
    // The job's 2 lines and the runner's 2, at a chance of 1 in 4.
    for (label, filter, level, checked) in [
        (
            "unfiltered",
            serde_json::Value::Null,
            0.937_5,
            vec![own(16), own(64), runner("kernel"), runner("user")],
        ),
        (
            "source",
            serde_json::json!([{ "bencher.source": "runner" }]),
            0.875,
            vec![runner("kernel"), runner("user")],
        ),
        (
            "ring",
            serde_json::json!([{ "bencher.ring": "user" }]),
            0.75,
            vec![runner("user")],
        ),
        (
            "own",
            serde_json::json!([{ "size": 16 }, { "size": 64 }]),
            0.875,
            vec![own(16), own(64)],
        ),
    ] {
        let project = Project::new(&format!("threshold-{label}")).await;
        project.threshold(&filter).await;
        let entries: Vec<_> = [16, 64]
            .into_iter()
            .map(|size| {
                serde_json::json!({
                    "parameters": { "size": size },
                    "measures": { "instructions": { "value": 1_000.0 } },
                })
            })
            .collect();
        let results = vec![counted(
            stdout(&serde_json::json!({ "bench": entries }).to_string()),
            &[
                counter(CounterEvent::Instructions, CounterRing::User, 1_000, 1_500),
                counter(CounterEvent::Instructions, CounterRing::Kernel, 10, 70),
            ],
        )];
        let job_uuid = project
            .process(
                project.report_id,
                Some(1),
                serde_json::json!({ "image": IMAGE, "profile": true }),
                results,
            )
            .await;

        assert_eq!(get_status(&project.server, job_uuid), JobStatus::Processed);
        assert_eq!(
            project.checked(),
            checked
                .into_iter()
                .map(|(benchmark, parameters)| (benchmark, parameters, Some(level)))
                .collect::<Vec<_>>(),
            "{label}"
        );
    }
}

/// A `measures` filter keeps or drops a count by its measure, as it does the job's own results, at
/// either BMF version, and a job processed again after a restart stores the same.
///
/// Kills: a filter that never reaches the counts, one that drops every count, and one that
/// a reprocess skips.
#[tokio::test]
async fn a_measures_filter_keeps_the_counts_it_lists() {
    for bmf_version in [0, 1] {
        for (listed, kept) in [
            ("latency", vec![value(0, "bench", "latency", 1.0)]),
            (
                "cycles",
                vec![value(0, "my-project/client", "cycles", 400.0)],
            ),
        ] {
            let project = Project::new(&format!("filter-{bmf_version}-{listed}")).await;
            let results = vec![counted(
                stdout(&own(bmf_version, 1.0)),
                &[
                    counter(CounterEvent::Instructions, CounterRing::User, 1_000, 1_500),
                    counter(CounterEvent::Cycles, CounterRing::User, 4_000, 4_400),
                ],
            )];
            let config =
                serde_json::json!({ "image": IMAGE, "profile": true, "measures": [listed] });
            let job_uuid = project
                .process(project.report_id, Some(bmf_version), config, results)
                .await;

            for restarted in [false, true] {
                if restarted {
                    restart_before_the_last_write(&project.server, project.report_id, job_uuid)
                        .await;
                }
                assert_eq!(get_status(&project.server, job_uuid), JobStatus::Processed);
                assert_eq!(
                    stored(&project.server, project.report_id),
                    kept,
                    "BMF version {bmf_version}, {listed}, restarted: {restarted}"
                );
                assert_eq!(warnings(&project.server, project.report_id), Vec::new());
            }
        }
    }
}

/// A listed measure that the creation ceiling refuses is skipped with a warning for each count it
/// drops, at either BMF version.
///
/// Kills: a refused measure whose counts are dropped in silence.
#[tokio::test]
async fn a_listed_measure_past_the_ceiling_warns_for_each_count() {
    for bmf_version in [0, 1] {
        let project = Project::past_the_measure_ceiling(&format!("ceiling-{bmf_version}")).await;
        let results = vec![counted(
            stdout(&own(bmf_version, 1.0)),
            &[
                counter(CounterEvent::Instructions, CounterRing::User, 1_000, 1_500),
                counter(CounterEvent::Instructions, CounterRing::Kernel, 10, 70),
            ],
        )];
        let config = serde_json::json!({
            "image": IMAGE,
            "profile": true,
            "measures": ["latency", "instructions"],
        });
        let job_uuid = project
            .process(project.report_id, Some(bmf_version), config, results)
            .await;

        assert_eq!(get_status(&project.server, job_uuid), JobStatus::Processed);
        assert_eq!(
            stored(&project.server, project.report_id),
            vec![value(0, "bench", "latency", 1.0)],
            "BMF version {bmf_version}"
        );
        assert_eq!(
            warnings(&project.server, project.report_id),
            vec![(ReportWarningResource::Measure, ReportWarningAction::Skip, 2)],
            "BMF version {bmf_version}"
        );
    }
}

/// At BMF version 0 a fold folds each count over the executions that have counts, and the job's
/// own results over those that have results, so neither is folded over the other's.
///
/// The first execution has no counts, as on a runner that is new to the VM's shape, and the last
/// printed nothing.
///
/// Kills: counts left unfolded, counts that stop the job's own results from folding, and a mean
/// divided by the executions of both.
#[tokio::test]
async fn a_fold_folds_the_counts_beside_the_job_s_own_results() {
    for (fold, latency, count) in [("mean", 3.0, 20.0), ("max", 6.0, 40.0)] {
        let project = Project::new(&format!("fold-{fold}")).await;
        let config = serde_json::json!({ "image": IMAGE, "profile": true, "fold": fold });
        let job_uuid = project
            .process(project.report_id, Some(0), config, fold_runs(0))
            .await;

        for restarted in [false, true] {
            if restarted {
                restart_before_the_last_write(&project.server, project.report_id, job_uuid).await;
            }
            assert_eq!(get_status(&project.server, job_uuid), JobStatus::Processed);
            let instructions = |parameters: String, count: f64| {
                (
                    0,
                    "my-project/client".to_owned(),
                    parameters,
                    "instructions".to_owned(),
                    count,
                )
            };
            assert_eq!(
                stored_variants(&project.server, project.report_id),
                vec![
                    (
                        0,
                        "bench".to_owned(),
                        "{}".to_owned(),
                        "latency".to_owned(),
                        latency
                    ),
                    instructions(kernel(), count / 10.0),
                    instructions(user(), count),
                ],
                "{fold}, restarted: {restarted}"
            );
            assert_eq!(warnings(&project.server, project.report_id), Vec::new());
        }
    }
}

/// A fold leaves out each count that some counted execution lacks, in its own ring alone, and an
/// execution with no counts at all takes none away.
///
/// Kills: a mean divided by an execution that lacks the count, any other fold stated over only some
/// of the counted executions, and a count left out for a gap in the other ring.
#[tokio::test]
async fn a_fold_leaves_out_a_count_that_some_execution_lacks() {
    let runs = || {
        let counts = |latency: f64, counters: &[JsonCounter]| {
            counted(stdout(&v0("bench", "latency", latency)), counters)
        };
        let instructions = |raw| counter(CounterEvent::Instructions, CounterRing::User, 0, raw);
        let branches = |ring, raw| counter(CounterEvent::Branches, ring, 0, raw);
        vec![
            stdout(&v0("bench", "latency", 4.0)),
            counts(
                4.0,
                &[
                    instructions(30),
                    branches(CounterRing::User, 6),
                    branches(CounterRing::Kernel, 3),
                ],
            ),
            counts(4.0, &[instructions(30), branches(CounterRing::User, 6)]),
        ]
    };
    for fold in ["min", "max", "mean", "median"] {
        let project = Project::new(&format!("whole-{fold}")).await;
        let config = serde_json::json!({ "image": IMAGE, "profile": true, "fold": fold });
        let job_uuid = project
            .process(project.report_id, Some(0), config, runs())
            .await;

        for restarted in [false, true] {
            if restarted {
                restart_before_the_last_write(&project.server, project.report_id, job_uuid).await;
            }
            assert_eq!(get_status(&project.server, job_uuid), JobStatus::Processed);
            let folded = |benchmark: &str, parameters: String, measure: &str, folded: f64| {
                (
                    0,
                    benchmark.to_owned(),
                    parameters,
                    measure.to_owned(),
                    folded,
                )
            };
            assert_eq!(
                stored_variants(&project.server, project.report_id),
                vec![
                    folded("bench", "{}".to_owned(), "latency", 4.0),
                    folded("my-project/client", user(), "branches", 6.0),
                    folded("my-project/client", user(), "instructions", 30.0),
                ],
                "{fold}, restarted: {restarted}"
            );
            assert_eq!(rows(&project.server, project.report_id), 2, "{fold}");
        }
    }
}

/// With no fold, a count is stored for each execution that holds it, whichever others lack it.
///
/// Kills: a count left out for a gap that no fold reads.
#[tokio::test]
async fn a_count_that_some_execution_lacks_is_stored_with_no_fold() {
    let cycles = counter(CounterEvent::Cycles, CounterRing::User, 0, 7);
    let instructions = counter(CounterEvent::Instructions, CounterRing::User, 0, 9);
    let silent = |counters: &[JsonCounter]| JsonIterationOutput {
        stdout: None,
        ..counted(stdout(""), counters)
    };
    for (bmf_version, fold) in [(0, None), (1, Some("mean"))] {
        let project = Project::new(&format!("unfolded-{bmf_version}")).await;
        let config = serde_json::json!({ "image": IMAGE, "profile": true, "fold": fold });
        let results = vec![
            silent(&[instructions.clone(), cycles.clone()]),
            silent(std::slice::from_ref(&instructions)),
        ];
        let job_uuid = project
            .process(project.report_id, Some(bmf_version), config, results)
            .await;

        assert_eq!(get_status(&project.server, job_uuid), JobStatus::Processed);
        assert_eq!(
            stored(&project.server, project.report_id),
            vec![
                value(0, "my-project/client", "cycles", 7.0),
                value(0, "my-project/client", "instructions", 9.0),
                value(1, "my-project/client", "instructions", 9.0),
            ],
            "BMF version {bmf_version}"
        );
    }
}

/// The counts of a run that is past the limit of a report's iterations are skipped with the run's
/// own results, and the warning counts both.
///
/// Kills: counts that are stored past the limit, and counts that are let go of in silence.
#[tokio::test]
async fn counts_of_runs_past_the_limit_are_skipped() {
    let runs = 0..1_026u16;
    let results = runs
        .clone()
        .map(|run| {
            counted(
                stdout(&v0("bench", "latency", f64::from(run))),
                &[
                    counter(CounterEvent::Instructions, CounterRing::User, 0, run.into()),
                    counter(CounterEvent::Cycles, CounterRing::User, 0, run.into()),
                ],
            )
        })
        .collect();
    let (server, report_id, job_uuid) = run_job("past-iterations", results).await;

    assert_eq!(get_status(&server, job_uuid), JobStatus::Processed);
    let expected: Vec<_> = runs
        .take(1_024)
        .flat_map(|run| {
            [
                ("bench", "latency"),
                ("my-project/client", "cycles"),
                ("my-project/client", "instructions"),
            ]
            .map(|(benchmark, measure)| value(run.into(), benchmark, measure, run.into()))
        })
        .collect();
    assert_eq!(stored(&server, report_id), expected);
    assert_eq!(
        warnings(&server, report_id),
        [(ReportWarningResource::Metric, ReportWarningAction::Skip, 6)]
    );
}

/// The first measure that does not fit in a report's rows ends the report, for a count after it
/// too, though that would fit. The job's own results take 65,520 of the 65,536 rows, and then 32
/// more do not fit.
///
/// Kills: a job's own results that are cut as if no counts came after them.
#[tokio::test]
async fn a_count_after_the_first_measure_that_does_not_fit_is_skipped() {
    let variant = |line: usize, metrics: Vec<usize>| {
        let measures: serde_json::Map<_, _> = metrics
            .into_iter()
            .enumerate()
            .map(|(measure, metrics)| {
                let metrics: serde_json::Map<_, _> = (0..metrics)
                    .map(|metric| (format!("m{metric}"), serde_json::json!(1)))
                    .collect();
                (format!("measure-{measure:02}"), metrics.into())
            })
            .collect();
        serde_json::json!({ "parameters": { "line": format!("{line:02}") }, "measures": measures })
    };
    let variants: Vec<_> = (0..63)
        .map(|line| variant(line, vec![32; 32]))
        .chain([
            variant(63, [vec![32; 31], vec![16]].concat()),
            variant(64, vec![32]),
        ])
        .collect();
    let own = stdout(&serde_json::json!({ "bench": variants }).to_string());
    let count = counter(CounterEvent::Instructions, CounterRing::User, 0, 1);
    let silent = JsonIterationOutput {
        stdout: None,
        ..counted(stdout(""), &[count])
    };
    let (server, report_id, job_uuid) = run_job_at("past-rows", Some(1), vec![own, silent]).await;

    assert_eq!(get_status(&server, job_uuid), JobStatus::Processed);
    let stored = stored(&server, report_id);
    assert_eq!(stored.len(), (1 << 16) - 16);
    assert!(
        stored.iter().all(|(iteration, ..)| *iteration == 0),
        "the count is stored"
    );
    assert_eq!(
        warnings(&server, report_id),
        [(ReportWarningResource::Metric, ReportWarningAction::Skip, 33)]
    );
}

/// At BMF version 1, a count whose measure the creation ceiling refuses writes no row, with or
/// without a fold, for a job that printed nothing.
///
/// Kills: a fold of no results that stores the counts of version 1 as version 0 does, with a row
/// that holds no metric.
#[tokio::test]
async fn a_refused_count_of_a_silent_job_writes_no_row_at_version_1() {
    for fold in [None, Some("mean")] {
        let label = fold.unwrap_or("none");
        let project = Project::past_the_measure_ceiling(&format!("no-row-{label}")).await;
        let silent = JsonIterationOutput {
            stdout: None,
            ..counted_once()
        };
        let config = serde_json::json!({ "image": IMAGE, "profile": true, "fold": fold });
        let job_uuid = project
            .process(project.report_id, Some(1), config, vec![silent])
            .await;

        assert_eq!(get_status(&project.server, job_uuid), JobStatus::Processed);
        assert!(
            warnings(&project.server, project.report_id).contains(&(
                ReportWarningResource::Measure,
                ReportWarningAction::Skip,
                1
            )),
            "the measure is refused"
        );
        assert_eq!(rows(&project.server, project.report_id), 0, "{label}");
    }
}

/// At BMF version 1 a fold warns once and folds nothing, whether or not the job has results of
/// its own.
///
/// Kills: counts folded at version 1, a warning for each source of results, and no warning when
/// the counts are all there is to fold.
#[tokio::test]
async fn a_fold_at_version_1_leaves_the_counts_and_warns_once() {
    let count = |iteration: i32, count: f64| {
        [count / 10.0, count]
            .map(|count| value(iteration, "my-project/client", "instructions", count))
    };
    let silent = fold_runs(1).split_off(3);
    let own_and_counted = [
        vec![
            value(0, "bench", "latency", 1.0),
            value(1, "bench", "latency", 2.0),
        ],
        count(1, 10.0).to_vec(),
        vec![value(2, "bench", "latency", 6.0)],
        count(2, 10.0).to_vec(),
        count(3, 40.0).to_vec(),
    ]
    .concat();
    for (label, results, expected) in [
        ("both", fold_runs(1), own_and_counted),
        ("silent", silent, count(0, 40.0).to_vec()),
    ] {
        let project = Project::new(&format!("fold-v1-{label}")).await;
        let config = serde_json::json!({ "image": IMAGE, "profile": true, "fold": "mean" });
        let job_uuid = project
            .process(project.report_id, Some(1), config, results)
            .await;

        for restarted in [false, true] {
            if restarted {
                restart_before_the_last_write(&project.server, project.report_id, job_uuid).await;
            }
            assert_eq!(get_status(&project.server, job_uuid), JobStatus::Processed);
            let mut stored = stored(&project.server, project.report_id);
            stored.sort_by(|a, b| (a.0, &a.1, a.4).partial_cmp(&(b.0, &b.1, b.4)).unwrap());
            assert_eq!(stored, expected, "{label}, restarted: {restarted}");
            assert_eq!(
                warnings(&project.server, project.report_id),
                vec![(ReportWarningResource::Fold, ReportWarningAction::Ignore, 1)],
                "{label}, restarted: {restarted}"
            );
        }
    }
}

/// Kills: a warning of a fold at version 1 that had nothing to fold.
#[tokio::test]
async fn a_fold_of_nothing_warns_of_nothing() {
    let project = Project::new("fold-nothing").await;
    let silent = JsonIterationOutput {
        stdout: None,
        ..stdout("")
    };
    let config = serde_json::json!({ "image": IMAGE, "fold": "mean" });
    let job_uuid = project
        .process(project.report_id, Some(1), config, vec![silent])
        .await;

    assert_eq!(get_status(&project.server, job_uuid), JobStatus::Processed);
    assert_eq!(warnings(&project.server, project.report_id), Vec::new());
}

/// Each line of counts is one active series, however many executions and reports hold it.
///
/// Kills: a line left out of the active series, one counted again for each execution or for each
/// report, and rings that count as one.
#[tokio::test]
async fn each_line_of_counts_is_one_active_series() {
    let project = Project::new("series").await;
    let organization_id: OrganizationId = schema::project::table
        .filter(schema::project::uuid.eq(project.uuid))
        .select(schema::project::organization_id)
        .first(&mut project.server.db_conn())
        .expect("Failed to get the organization");
    let runs = || {
        [1.0, 2.0]
            .map(|latency| {
                counted(
                    stdout(&own(0, latency)),
                    &[
                        counter(CounterEvent::Instructions, CounterRing::User, 1_000, 1_500),
                        counter(CounterEvent::Instructions, CounterRing::Kernel, 10, 70),
                        counter(CounterEvent::Cycles, CounterRing::User, 4_000, 4_400),
                    ],
                )
            })
            .to_vec()
    };
    let second = create_sibling_report(&project.server, project.report_id);
    // The job's own line and the runner's 3.
    for report_id in [project.report_id, second] {
        let config = serde_json::json!({ "image": IMAGE, "profile": true });
        let job_uuid = project.process(report_id, None, config, runs()).await;
        assert_eq!(get_status(&project.server, job_uuid), JobStatus::Processed);
        let created: DateTime = schema::report::table
            .filter(schema::report::id.eq(report_id))
            .select(schema::report::created)
            .first(&mut project.server.db_conn())
            .expect("Failed to get when the report was created");
        let active = count_active_series(&mut project.server.db_conn(), organization_id, created)
            .expect("Failed to count the active series");
        assert_eq!(active, 4, "report {report_id}");
    }
}

fn value(iteration: i32, benchmark: &str, measure: &str, value: f64) -> Stored {
    (
        iteration,
        benchmark.to_owned(),
        measure.to_owned(),
        "value".to_owned(),
        value,
    )
}

fn user() -> String {
    line("user", "")
}

fn kernel() -> String {
    line("kernel", "")
}

/// The parameters of a count of `ring` of a job that ran `command`.
fn line(ring: &str, command: &str) -> String {
    format!(
        r#"{{"bencher.command":"{command}","bencher.ring":"{ring}","bencher.source":"runner"}}"#
    )
}

pub(super) fn counter(
    event: CounterEvent,
    ring: CounterRing,
    baseline: u64,
    raw: u64,
) -> JsonCounter {
    #[expect(clippy::cast_possible_wrap, reason = "test counts are small")]
    let value = raw as i64 - baseline as i64;
    JsonCounter {
        event,
        ring,
        value: CounterValue(value),
        raw: BigInt(raw),
        baseline: BigInt(baseline),
    }
}

/// The job's own result of `bench`, written at `bmf_version`.
fn own(bmf_version: u8, latency: f64) -> String {
    if bmf_version == 0 {
        v0("bench", "latency", latency)
    } else {
        serde_json::json!({ "bench": [{ "measures": { "latency": { "value": latency } } }] })
            .to_string()
    }
}

/// Runs whose latency is 1, 2, 6, and none, and whose user instructions are none, 10, 10, and 40,
/// with a tenth of each in the kernel.
fn fold_runs(bmf_version: u8) -> Vec<JsonIterationOutput> {
    let counts = |kernel: u64| {
        [
            counter(
                CounterEvent::Instructions,
                CounterRing::User,
                0,
                kernel * 10,
            ),
            counter(CounterEvent::Instructions, CounterRing::Kernel, 0, kernel),
        ]
    };
    let silent = JsonIterationOutput {
        stdout: None,
        ..stdout("")
    };
    vec![
        stdout(&own(bmf_version, 1.0)),
        counted(stdout(&own(bmf_version, 2.0)), &counts(1)),
        counted(stdout(&own(bmf_version, 6.0)), &counts(1)),
        counted(silent, &counts(4)),
    ]
}

/// A run with one result of its own and one count.
fn counted_once() -> JsonIterationOutput {
    counted(
        stdout(&v0("bench", "latency", 1.0)),
        &[counter(
            CounterEvent::Instructions,
            CounterRing::User,
            1_000,
            1_500,
        )],
    )
}

fn counted(mut run: JsonIterationOutput, counters: &[JsonCounter]) -> JsonIterationOutput {
    run.counters = Some(counters.to_vec());
    run
}

/// Every value the report stored, with its benchmark's name and its canonical parameters, in
/// order.
#[expect(clippy::expect_used, reason = "test helper")]
fn stored_variants(server: &TestServer, report_id: i32) -> Vec<(i32, String, String, String, f64)> {
    let rows: Vec<(i32, String, ParameterSet, String, f64)> = schema::metric::table
        .inner_join(
            schema::report_benchmark::table
                .inner_join(schema::benchmark::table)
                .inner_join(schema::variant::table),
        )
        .inner_join(schema::measure::table)
        .filter(schema::report_benchmark::report_id.eq(report_id))
        .select((
            schema::report_benchmark::iteration,
            schema::benchmark::name,
            schema::variant::parameters,
            schema::measure::slug,
            schema::metric::value,
        ))
        .load(&mut server.db_conn())
        .expect("Failed to load the stored values");
    let mut rows: Vec<_> = rows
        .into_iter()
        .map(|(iteration, benchmark, parameters, measure, value)| {
            (iteration, benchmark, parameters.canonical(), measure, value)
        })
        .collect();
    rows.sort_by(|a, b| (a.0, &a.1, &a.2, &a.3).cmp(&(b.0, &b.1, &b.2, &b.3)));
    rows
}

/// How many results the report has a row for, with or without a metric.
#[expect(clippy::expect_used, reason = "test helper")]
fn rows(server: &TestServer, report_id: i32) -> i64 {
    schema::report_benchmark::table
        .filter(schema::report_benchmark::report_id.eq(report_id))
        .count()
        .get_result(&mut server.db_conn())
        .expect("Failed to count the report's rows")
}

#[expect(clippy::expect_used, reason = "test helper")]
async fn reprocess(server: &TestServer) {
    let log = slog::Logger::root(slog::Discard, slog::o!());
    reprocess_completed_jobs(&log, server.context())
        .await
        .expect("the recovery ends");
}

/// A restart after the iterations were written and before the write that makes the report whole
/// and holds its warnings, which a reprocess clears and writes again.
#[expect(clippy::expect_used, reason = "test helper")]
pub(super) async fn restart_before_the_last_write(
    server: &TestServer,
    report_id: i32,
    job_uuid: JobUuid,
) {
    diesel::delete(
        schema::job_duration_by_report::table
            .filter(schema::job_duration_by_report::report_id.eq(report_id)),
    )
    .execute(&mut server.db_conn())
    .expect("Failed to remove the job's duration");
    diesel::delete(
        schema::report_warning::table.filter(schema::report_warning::report_id.eq(report_id)),
    )
    .execute(&mut server.db_conn())
    .expect("Failed to remove the report's warnings");
    set_job_status(server, job_uuid, JobStatus::Completed);
    reprocess(server).await;
}

async fn run_job(label: &str, results: Vec<JsonIterationOutput>) -> (TestServer, i32, JobUuid) {
    run_job_at(label, None, results).await
}

/// Process a job of [`IMAGE`], at `bmf_version`, in a project of its own.
async fn run_job_at(
    label: &str,
    bmf_version: Option<u8>,
    results: Vec<JsonIterationOutput>,
) -> (TestServer, i32, JobUuid) {
    let project = Project::new(label).await;
    let job_uuid = project
        .process(
            project.report_id,
            bmf_version,
            serde_json::json!({ "image": IMAGE, "profile": true }),
            results,
        )
        .await;
    (project.server, project.report_id, job_uuid)
}

/// A project with a report for a job to fill.
struct Project {
    server: TestServer,
    token: String,
    uuid: ProjectUuid,
    slug: ProjectSlug,
    spec_id: i32,
    report_id: i32,
}

impl Project {
    async fn new(label: &str) -> Self {
        Self::on(TestServer::new().await, label).await
    }

    /// A project that holds as many measures as its creation ceiling allows, and room for the
    /// benchmarks and variants of 1 report.
    #[expect(clippy::expect_used, reason = "test helper")]
    async fn past_the_measure_ceiling(label: &str) -> Self {
        const CEILING: u32 = 5;
        let project = Self::on(
            TestServer::new_with_creation_limits(u32::MAX, CEILING).await,
            label,
        )
        .await;
        project
            .create(
                "measures",
                &serde_json::json!({ "name": "latency", "units": "ns" }),
            )
            .await;
        let held: i64 = schema::measure::table
            .count()
            .get_result(&mut project.server.db_conn())
            .expect("Failed to count the measures");
        for number in held..i64::from(CEILING) {
            project
                .create(
                    "measures",
                    &serde_json::json!({ "name": format!("filler {number}"), "units": "fillers" }),
                )
                .await;
        }
        project
    }

    async fn on(server: TestServer, label: &str) -> Self {
        let admin = server
            .signup("Admin", &format!("counters-{label}@example.com"))
            .await;
        let org = server
            .create_org(&admin, &format!("Counters {label}"))
            .await;
        let project = server
            .create_project(&admin, &org, &format!("Counters {label}"))
            .await;
        let project_id = get_project_id(&server, project.slug.as_ref());
        let report_id = create_test_report(&server, project_id);
        let (_, spec_id) = insert_test_spec(&server);
        Self {
            server,
            token: admin.token,
            uuid: project.uuid,
            slug: project.slug,
            spec_id,
            report_id,
        }
    }

    /// Store `results` as a completed job's output, with `config` added to the job's own, and
    /// process it into the report.
    #[expect(clippy::expect_used, reason = "test helper")]
    async fn process(
        &self,
        report_id: i32,
        bmf_version: Option<u8>,
        config: serde_json::Value,
        results: Vec<JsonIterationOutput>,
    ) -> JobUuid {
        let server = &self.server;
        let job_uuid = insert_test_job_with_bmf_version(
            server,
            report_id,
            self.uuid,
            self.spec_id,
            bmf_version,
        );
        let mut job_config: serde_json::Value = serde_json::from_str(
            &schema::job::table
                .filter(schema::job::uuid.eq(job_uuid))
                .select(schema::job::config)
                .first::<String>(&mut server.db_conn())
                .expect("Failed to load the job config"),
        )
        .expect("Failed to parse the job config");
        if let (Some(job_config), serde_json::Value::Object(config)) =
            (job_config.as_object_mut(), config)
        {
            job_config.extend(config);
        }
        diesel::update(schema::job::table.filter(schema::job::uuid.eq(job_uuid)))
            .set(schema::job::config.eq(job_config.to_string()))
            .execute(&mut server.db_conn())
            .expect("Failed to set the job config");
        set_job_status(server, job_uuid, JobStatus::Completed);

        server
            .context()
            .oci_storage()
            .job_output()
            .put(
                self.uuid,
                job_uuid,
                &JsonJobOutput {
                    results,
                    error: None,
                    missing_profile: None,
                    profile_exit_code: None,
                },
            )
            .await
            .expect("Failed to store job output");
        reprocess(server).await;
        job_uuid
    }

    /// Create a threshold on the `instructions` of the report's branch and testbed, with a
    /// t-test that leaves a chance of 1 in 4 above.
    #[expect(clippy::expect_used, reason = "test helper")]
    async fn threshold(&self, parameters: &serde_json::Value) {
        // A test report's branch has no head, which a threshold's response reads.
        let (branch_id, head_id): (i32, i32) = schema::report::table
            .inner_join(schema::head::table)
            .filter(schema::report::id.eq(self.report_id))
            .select((schema::head::branch_id, schema::head::id))
            .first(&mut self.server.db_conn())
            .expect("Failed to get the report's head");
        diesel::update(schema::branch::table.filter(schema::branch::id.eq(branch_id)))
            .set(schema::branch::head_id.eq(head_id))
            .execute(&mut self.server.db_conn())
            .expect("Failed to set the branch's head");
        let (branch, testbed): (String, String) = schema::report::table
            .inner_join(schema::head::table.inner_join(
                schema::branch::table.on(schema::head::branch_id.eq(schema::branch::id)),
            ))
            .inner_join(schema::testbed::table)
            .filter(schema::report::id.eq(self.report_id))
            .select((schema::branch::uuid, schema::testbed::uuid))
            .first(&mut self.server.db_conn())
            .expect("Failed to get the report's branch and testbed");
        self.create(
            "measures",
            &serde_json::json!({ "name": "instructions", "units": "instructions" }),
        )
        .await;
        self.create(
            "thresholds",
            &serde_json::json!({
                "branch": branch,
                "testbed": testbed,
                "parameters": parameters,
                "measure": "instructions",
                "test": "t_test",
                "min_sample_size": 2,
                "max_sample_size": 64,
                "upper_boundary": 0.75,
            }),
        )
        .await;
    }

    #[expect(clippy::expect_used, reason = "test helper")]
    async fn create(&self, resource: &str, body: &serde_json::Value) {
        let resp = self
            .server
            .client
            .post(
                self.server
                    .api_url(&format!("/v0/projects/{}/{resource}", self.slug)),
            )
            .header(
                bencher_json::AUTHORIZATION,
                bencher_json::bearer_header(&self.token),
            )
            .json(body)
            .send()
            .await
            .expect("Request failed");
        let status = resp.status();
        let body = resp.text().await.expect("Failed to read the response");
        assert_eq!(status, http::StatusCode::CREATED, "POST {resource}: {body}");
    }

    /// Every line of the report that a threshold checked, with the upper level it was tested at,
    /// in order.
    #[expect(clippy::expect_used, reason = "test helper")]
    fn checked(&self) -> Vec<(String, String, Option<f64>)> {
        let mut checked: Vec<_> = schema::boundary::table
            .inner_join(
                schema::metric::table.inner_join(
                    schema::report_benchmark::table
                        .inner_join(schema::benchmark::table)
                        .inner_join(schema::variant::table),
                ),
            )
            .filter(schema::report_benchmark::report_id.eq(self.report_id))
            .select((
                schema::benchmark::name,
                schema::variant::parameters,
                schema::boundary::upper_level,
            ))
            .load::<(String, ParameterSet, Option<f64>)>(&mut self.server.db_conn())
            .expect("Failed to load the boundaries")
            .into_iter()
            .map(|(benchmark, parameters, level)| (benchmark, parameters.canonical(), level))
            .collect();
        checked.sort_by(|a, b| (&a.0, &a.1).cmp(&(&b.0, &b.1)));
        checked
    }
}
