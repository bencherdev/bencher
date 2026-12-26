//! A remote job end to end: the API in this process, `runner up` running each execution in a real
//! VM, and what the runner leaves: the rows and bytes of its uploads, its guest's counts, and the job's
//! profile.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, bail, ensure};
use bencher_api_tests::{LogCapture, TestServer, TestServerOptions, TestUser};
use bencher_json::{
    JobStatus, JobUuid, JsonArtifact, JsonJob, JsonReport, JsonRunnerKey, ParameterSet, ReportUuid,
    Sha256, SpecUuid,
    runner::{CounterEvent, CounterRing, JsonCounter, JsonFailedArtifact, JsonIterationOutput},
};
use bencher_output_protocol::pprof::test_reader::Profile;
use bencher_schema::schema;
use camino::{Utf8Path, Utf8PathBuf};
use diesel::{ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _};

use super::profile::assert_sound;
use super::scenarios::{
    Record, RemoteJob, StreamedOutput, assert_no_chroot_remains, kill_pid, micros_between, records,
    records_with, text as logged_text, time_of_day_micros,
};

/// A file of a few bytes.
const SMALL: &str = "/out/small.txt";
/// A file of several upload chunks.
const BIG: &str = "/out/big.bin";
/// The benchmark's results, which a job reads from this file and not from what the image prints.
const RESULTS: &str = "/out/results.json";
/// A file the image never writes.
const MISSING: &str = "/out/missing.bin";
const ITERATIONS: usize = 2;
/// Far longer than a job's runs, its pulls, and its uploads take.
pub(super) const JOB_WAIT: Duration = Duration::from_mins(5);

/// Far longer than a runner takes to kill 1 empty VM, and far shorter than a calibration.
const STOP_WAIT: Duration = Duration::from_secs(10);

/// Where nothing listens, so a runner that asks for its update gets none.
pub(super) const NO_UPDATES: &str = "http://127.0.0.1:9/";

/// How long the server waits for a sign of life from a runner, less than most calibrations take. A runner
/// gives one each second, so a machine that stalls for 3 seconds does not cost it its channel.
pub(super) const HEARTBEAT_TIMEOUT: Duration = Duration::from_secs(5);

/// How many empty VMs a calibration boots.
const CALIBRATION_RUNS: usize = 5;
/// How often a runner tries a shape with no baseline, each time with 1 empty VM on a host that
/// counts nothing.
const BASELINE_TRIES: usize = 2;
const CALIBRATING: &str = "Calibrating the empty VM's counters";
const EMPTY_VM: &str = "Booting an empty VM to calibrate the counters";
const CALIBRATED: &str = "Calibrated the empty VM's counters";
const BENCHMARK_RUN: &str = "Executing benchmark run";
pub(super) const PROFILE_RUN: &str = "Executing a run to profile its guest";
const NO_COUNTERS: &str = "No counters for the guest";
/// Why a host that opens the events and counts nothing with them has no counters.
const COUNTED_NOTHING: &str = "the host counted nothing for the whole VM";

/// Printed once a remote job passed its checks.
pub(super) const CHECKED: &str = "REMOTE JOB CHECKED";

/// Counts in the shell, which is user work an empty VM never does, then prints its results.
pub(super) const COUNTERS_DOCKERFILE: &str = r#"FROM busybox
CMD ["sh", "-c", "i=0; while [ $i -lt 200000 ]; do i=$((i+1)); done; echo '{\"bench\": {\"latency\": {\"value\": 1.0}}}'"]"#;

/// Writes the files the job declares, its results among them with 2 MB of spaces before the last brace, and
/// prints nothing.
pub(super) const ARTIFACTS_DOCKERFILE: &str = r#"FROM busybox
CMD ["sh", "-c", "mkdir -p /out && printf small > /out/small.txt && yes abc | head -c 3000000 > /out/big.bin && printf '{\"bench\": {\"latency\": {\"value\": 1.0}}%2000000s' '}' > /out/results.json"]"#;

/// The bytes the image writes at each declared path, or `None` for the one it never writes.
fn expected(path: &str) -> Option<Vec<u8>> {
    match path {
        SMALL => Some(b"small".to_vec()),
        BIG => Some(b"abc\n".iter().copied().cycle().take(3_000_000).collect()),
        _ => None,
    }
}

/// Runs the job, checks what it left, and returns the runner's stdout, stderr, and exit code.
pub(super) fn run_remote_job(
    job: RemoteJob,
    image_path: &Utf8Path,
    runner_bin: &Utf8Path,
) -> Result<(String, String, i32)> {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?
        .block_on(remote_job(job, image_path, runner_bin))
}

async fn remote_job(
    remote: RemoteJob,
    image_path: &Utf8Path,
    runner_bin: &Utf8Path,
) -> Result<(String, String, i32)> {
    let log = LogCapture::default();
    let server = TestServer::new_with_options(TestServerOptions {
        heartbeat_timeout: Some(HEARTBEAT_TIMEOUT),
        log: Some(log.logger()),
        runner_update_base_url: Some(NO_UPDATES.parse()?),
        ..TestServerOptions::default()
    })
    .await;
    let user = server
        .signup("Remote", "remote-artifacts@example.com")
        .await;
    let org = server.create_org(&user, "Remote Artifacts").await;
    let project = server
        .create_v0_project(&user, &org, "Remote Artifacts")
        .await;
    let slug: &str = project.slug.as_ref();
    let digest = push_image(
        &server,
        &server.oci_push_token(&user, &project),
        slug,
        image_path,
    )
    .await
    .context("Failed to push the image")?;
    let spec = insert_spec(&server)?;
    let runner = create_runner(&server, &user, "Remote Artifacts", &spec).await?;
    let lab = Lab {
        slug: slug.to_owned(),
        state: super::work_dir().join("remote-state"),
        runner_bin: runner_bin.to_owned(),
        server,
        log,
        user,
        digest,
        spec,
        runner,
    };
    drop(std::fs::remove_dir_all(&lab.state));
    let ran = lab.run(remote).await;
    drop(std::fs::remove_dir_all(&lab.state));
    ran
}

/// A project with an image, and a runner that has never run.
struct Lab {
    server: TestServer,
    /// What the server logs.
    log: LogCapture,
    user: TestUser,
    slug: String,
    digest: String,
    spec: SpecUuid,
    runner: JsonRunnerKey,
    runner_bin: Utf8PathBuf,
    /// The runner's state directory, which it keeps across restarts.
    state: Utf8PathBuf,
}

/// What a `runner up` that was stopped after 1 job left.
struct Stopped {
    job: JsonJob,
    /// How many times it ran the job's image: once for each iteration, and once more for a job that
    /// asked for a profile.
    runs: usize,
    report: ReportUuid,
    stdout: String,
    stderr: String,
    exit_code: i32,
    /// How long the runner took to stop.
    stop: Duration,
    /// The counter baselines it cached.
    baseline: Option<String>,
    /// Whether it held a hardware counter open while its first VM ran, or `None` if that was an
    /// empty VM.
    counters_open: Option<bool>,
}

impl Stopped {
    fn logged(&self, msg: &str) -> usize {
        records_with(&self.stderr, msg).count()
    }

    fn output(&self) -> String {
        streams(&self.stdout, &self.stderr)
    }
}

impl Lab {
    async fn run(&self, remote: RemoteJob) -> Result<(String, String, i32)> {
        let up = match remote {
            RemoteJob::Artifacts => {
                let up = self.up(remote, false).await?;
                check_artifacts(&self.server, &self.user, &self.slug, &up)
                    .await
                    .with_context(|| up.output())?;
                up
            },
            RemoteJob::Profile => {
                let up = self.up(remote, true).await?;
                check_artifacts(&self.server, &self.user, &self.slug, &up)
                    .await
                    .and_then(|()| processed(&up).map(drop))
                    .with_context(|| up.output())?;
                up
            },
            RemoteJob::Counters { required } => {
                let up = self.up(remote, true).await?;
                let counted = self
                    .check_counters(&up, required)
                    .with_context(|| up.output())?;
                if counted {
                    self.leave_another_runner_s_baseline(&up)?;
                    let restarted = self.up(remote, true).await?;
                    check_every_run_counted(&restarted, &[&CALIBRATION[..], &PROFILED].concat())
                        .and_then(|()| self.check_kept_alive(&restarted))
                        .with_context(|| restarted.output())?;
                }
                up
            },
            RemoteJob::Uncounted { required } => {
                let up = self.up(remote, false).await?;
                let calibrated = self.check_uncounted(&up).with_context(|| up.output())?;
                let next = self.up(remote, true).await?;
                if calibrated {
                    check_every_run_counted(&next, &PROFILED).and_then(|()| {
                        ensure!(
                            next.counters_open == Some(true),
                            "no counter seen open in a run that was counted, so this scenario cannot tell"
                        );
                        Ok(())
                    })
                } else {
                    check_cannot_count(&next, required)
                        .and_then(|reason| check_silent(&up.stderr, &reason))
                }
                .with_context(|| next.output())?;
                up
            },
            RemoteJob::StoppedCalibration { required } => {
                let up = self.up(remote, true).await?;
                check_stopped(&up, required)
                    .and_then(|()| assert_no_chroot_remains(&self.state))
                    .with_context(|| up.output())?;
                up
            },
            RemoteJob::KilledCalibration { required } => {
                let up = self.up(remote, true).await?;
                if up.logged(EMPTY_VM) == 0 {
                    check_cannot_count(&up, required).with_context(|| up.output())?;
                } else {
                    ensure!(
                        assert_no_chroot_remains(&self.state).is_err(),
                        "the killed runner left nothing, so the sweep is untested: {}",
                        up.output()
                    );
                    let next = self.up(RemoteJob::Counters { required }, true).await?;
                    self.check_swept(&next).with_context(|| next.output())?;
                }
                up
            },
        };
        Ok((format!("{}\n{CHECKED}", up.stdout), up.stderr, up.exit_code))
    }

    /// Submits a job, which asks for its counters with `profile`, runs `runner up` until the job
    /// ended, or until it calibrates for a job whose scenario ends it there, and stops it.
    async fn up(&self, remote: RemoteJob, profile: bool) -> Result<Stopped> {
        let Self {
            server,
            log: _,
            user,
            slug,
            digest,
            spec,
            runner,
            runner_bin,
            state,
        } = self;
        let (file_paths, artifact_paths): (&[&str], &[&str]) = match remote {
            RemoteJob::Artifacts | RemoteJob::Profile => {
                (&[MISSING, RESULTS], &[SMALL, BIG, MISSING])
            },
            RemoteJob::Counters { .. }
            | RemoteJob::Uncounted { .. }
            | RemoteJob::StoppedCalibration { .. }
            | RemoteJob::KilledCalibration { .. } => (&[], &[]),
        };
        let (until_calibration, signal) = match remote {
            RemoteJob::Artifacts
            | RemoteJob::Profile
            | RemoteJob::Counters { .. }
            | RemoteJob::Uncounted { .. } => (false, libc::SIGTERM),
            RemoteJob::StoppedCalibration { .. } => (true, libc::SIGTERM),
            RemoteJob::KilledCalibration { .. } => (true, libc::SIGKILL),
        };
        let request = JobRequest {
            iterations: ITERATIONS,
            timeout: 120,
            file_paths,
            artifact_paths,
            env: &[],
            allow_failure: false,
            profile,
        };
        let (job, report) = submit(server, Some(user), slug, digest, spec, request).await?;
        let mut up = runner_up(runner_bin, &server.url, runner, state)
            .spawn()
            .context("Failed to start `runner up`")?;
        let mut streamed = StreamedOutput::start(&mut up);
        let mut counters_open = None;
        let ended = wait_for_job(server, user, slug, job, || {
            if let Some(open) = counters_open_in_first_run(up.id(), &mut streamed) {
                counters_open = Some(open || counters_open == Some(true));
            }
            until_calibration && streamed.has_logged(EMPTY_VM)
        })
        .await;
        kill_pid(up.id(), signal);
        let stopped = Instant::now();
        let status = up.wait()?;
        let stop = stopped.elapsed();
        let (stdout, stderr) = streamed.join();
        let job = ended.with_context(|| streams(&stdout, &stderr))?;
        Ok(Stopped {
            job,
            runs: ITERATIONS + usize::from(profile),
            report,
            stdout,
            stderr,
            exit_code: status.code().unwrap_or(0),
            stop,
            baseline: std::fs::read_to_string(self.baseline_path()).ok(),
            counters_open,
        })
    }

    fn baseline_path(&self) -> Utf8PathBuf {
        self.state.join("counters/baseline.json")
    }

    /// The first execution finds no baseline for its shape, so the runner takes one before its
    /// next, which reports its counts less that baseline, and the server stores them on the image's
    /// benchmark. Returns whether the host counts its guests: unless counting is `required`, one
    /// that cannot says why once.
    fn check_counters(&self, up: &Stopped, required: bool) -> Result<bool> {
        let results = processed(up)?;
        ensure!(
            up.logged("Run metrics") == up.runs,
            "an empty VM logged as a benchmark run"
        );
        let [first, second] = results else {
            bail!("{} results", results.len());
        };
        ensure!(
            first.counters.is_none(),
            "a count with no baseline: {:?}",
            first.counters
        );

        let Some(counters) = &second.counters else {
            check_cannot_count(up, required)?;
            return Ok(false);
        };
        check_steps(
            steps(&up.stderr)?,
            &[&[Step::Run], &CALIBRATION[..], &[Step::Run, Step::Profile]].concat(),
        )?;
        ensure!(
            records_with(&up.stderr, "Booting VM")
                .filter(|record| !record.contains_key("calibration"))
                .count()
                == up.runs,
            "an empty VM's records do not say they calibrate"
        );
        self.check_cached_host(up)?;

        check_counts(counters)?;
        check_stored_counts(&self.server, &self.slug, up.report)?;
        Ok(true)
    }

    /// A job that asked for no counters opened none in its first run, stored none, and logged no
    /// reason for having none. Returns whether its shape has a baseline, which its first run left
    /// it before the next, as on any host that counts its guests.
    fn check_uncounted(&self, up: &Stopped) -> Result<bool> {
        for result in processed(up)? {
            ensure!(
                result.counters.is_none(),
                "a count nobody asked for: {:?}",
                result.counters
            );
        }
        ensure!(
            up.counters_open == Some(false),
            "a counter open in a run that asked for none, or no look at that run: {:?}",
            up.counters_open
        );
        ensure!(
            up.logged(NO_COUNTERS) == 0,
            "a reason for no counters, which nobody asked for"
        );
        let stored = stored_lines(&self.server, &self.slug, up.report)?;
        ensure!(stored.is_empty(), "stored lines: {stored:?}");
        if up.baseline.is_none() {
            return Ok(false);
        }
        ensure!(
            steps(&up.stderr)? == [&[Step::Run], &CALIBRATION[..], &[Step::Run]].concat(),
            "expected 1 calibration between the runs: {:?}",
            steps(&up.stderr)?
        );
        Ok(true)
    }

    /// The server never gave up on the runner while it calibrated, so the runner never had to connect
    /// again. The time is printed, since a fast host can calibrate within [`HEARTBEAT_TIMEOUT`].
    fn check_kept_alive(&self, up: &Stopped) -> Result<()> {
        let calibrated = calibration_time(up)?;
        let gave_up = self
            .log
            .lines()
            .iter()
            .filter(|line| line.contains("Idle timeout waiting for Ready message"))
            .count();
        ensure!(
            gave_up == 0 && up.logged("Reconnecting") == 0,
            "the server gave up on the runner {gave_up} times, with a calibration of {calibrated:?}"
        );
        println!(
            "(the channel held through a calibration of {}ms, with a heartbeat timeout of {}ms) ",
            calibrated.as_millis(),
            HEARTBEAT_TIMEOUT.as_millis()
        );
        Ok(())
    }

    /// The baseline is cached under the digest of the runner's own binary, which holds everything
    /// the empty VMs booted from, and the host's kernel.
    fn check_cached_host(&self, up: &Stopped) -> Result<()> {
        let baseline = up
            .baseline
            .as_deref()
            .context("a calibration caches its baseline")?;
        let cache = serde_json::from_str(baseline)?;
        let host = cached_host(&cache)?;
        let runner = Sha256::compute(&std::fs::read(&self.runner_bin)?);
        let release = std::fs::read_to_string("/proc/sys/kernel/osrelease")?;
        ensure!(
            text(host, "runner")? == runner.as_ref()
                && text(host, "kernel_release")? == release.trim()
                && field(host, "on_disk")? == &serde_json::json!({}),
            "cached under {host}, not runner {runner} on {release}"
        );
        Ok(())
    }

    /// The runner swept the tree of a killed runner's empty VMs before its first image, and left
    /// none of its own.
    fn check_swept(&self, up: &Stopped) -> Result<()> {
        let swept: Vec<_> = records(&up.stderr)
            .filter_map(|record| logged_text(&record, "msg").map(str::to_owned))
            .take_while(|msg| msg != "Unpacking OCI image")
            .filter(|msg| msg == "Reclaimed stale work directories")
            .collect();
        ensure!(
            swept.len() == 1,
            "expected 1 sweep of the killed runner's work directory before the first image was unpacked, got {}",
            swept.len()
        );
        assert_no_chroot_remains(&self.state)
    }

    /// Leaves the cached baseline as one that a runner of another build took.
    fn leave_another_runner_s_baseline(&self, up: &Stopped) -> Result<()> {
        let baseline = up.baseline.as_deref().context("a baseline is cached")?;
        let this = text(cached_host(&serde_json::from_str(baseline)?)?, "runner")?.to_owned();
        let other = Sha256::compute(b"another runner").to_string();
        Ok(std::fs::write(
            self.baseline_path(),
            baseline.replace(&this, &other),
        )?)
    }
}

/// A `runner up` that takes profiles, with its output piped.
pub(super) fn runner_up(
    runner_bin: &Utf8Path,
    host: &str,
    runner: &JsonRunnerKey,
    state: &Utf8Path,
) -> std::process::Command {
    let mut up = std::process::Command::new(runner_bin.as_str());
    up.args([
        "up",
        "--host",
        host,
        "--runner",
        &runner.uuid.to_string(),
        "--key",
        runner.key.as_ref(),
        "--poll-timeout",
        "5",
        "--no-tuning",
        // A canary build of the server's own version takes profiles, also before a release.
        "--update-channel",
        "canary",
        "--state-dir",
        state.as_str(),
    ])
    .stdout(std::process::Stdio::piped())
    .stderr(std::process::Stdio::piped());
    up
}

pub(super) fn streams(stdout: &str, stderr: &str) -> String {
    format!("`runner up` stdout:\n{stdout}\nstderr:\n{stderr}")
}

/// Whether the runner holds a hardware counter open while the first VM it booted runs, or `None`
/// if no VM runs yet, one has exited, or the first is an empty one, which is always counted.
///
/// The runner opens a VM's counters before it logs the boot, and closes them once it has logged the
/// exit, so a look between the 2 records sees them.
fn counters_open_in_first_run(runner: u32, streamed: &mut StreamedOutput) -> Option<bool> {
    if !streamed.has_logged("Booting VM") {
        return None;
    }
    let open = std::fs::read_dir(format!("/proc/{runner}/fd"))
        .ok()?
        .flatten()
        .filter_map(|descriptor| std::fs::read_link(descriptor.path()).ok())
        .any(|target| target.to_str() == Some("anon_inode:[perf_event]"));
    (!streamed.has_logged("VMM exited") && !streamed.has_logged(EMPTY_VM)).then_some(open)
}

/// What the runner did with its VMs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    /// A run of the job's image.
    Run,
    /// The run that takes the job's profile.
    Profile,
    /// The start of a calibration of a shape with no baseline.
    Calibration,
    /// The start of a calibration for a count that a run held and the shape's baseline lacks.
    Refill,
    EmptyVm,
}

/// A calibration of a shape with no baseline, from its start to its last empty VM.
const CALIBRATION: [Step; CALIBRATION_RUNS + 1] = {
    let mut steps = [Step::EmptyVm; CALIBRATION_RUNS + 1];
    steps[0] = Step::Calibration;
    steps
};

/// The steps of a job of [`ITERATIONS`] that asks for a profile, on a shape with a baseline.
const PROFILED: [Step; ITERATIONS + 1] = [Step::Run, Step::Run, Step::Profile];

/// Each of the runner's steps, in order.
fn steps(stderr: &str) -> Result<Vec<Step>> {
    records(stderr)
        .filter_map(|record| {
            let step = match logged_text(&record, "msg")? {
                BENCHMARK_RUN => Step::Run,
                PROFILE_RUN => Step::Profile,
                EMPTY_VM => Step::EmptyVm,
                CALIBRATING => match logged_text(&record, "reason").unwrap_or_default() {
                    "this runner has no baseline of the shape" => Step::Calibration,
                    reason if reason.starts_with("the shape's baseline lacks the count of ") => {
                        Step::Refill
                    },
                    reason => {
                        return Some(Err(anyhow::anyhow!("calibrated for no reason: {reason}")));
                    },
                },
                _ => return None,
            };
            Some(Ok(step))
        })
        .collect()
}

/// The steps are the `expected` ones, but for 1 refill, which a run asks for when it holds a count
/// that its shape's baseline lacks: the counters a host has room for can change from VM to VM. The
/// runner may be stopped in the middle of a refill that follows its last run.
fn check_steps(mut steps: Vec<Step>, expected: &[Step]) -> Result<()> {
    let all = steps.clone();
    if let Some(refill) = steps.iter().position(|step| *step == Step::Refill) {
        let vms = steps
            .iter()
            .skip(refill + 1)
            .take_while(|step| **step == Step::EmptyVm)
            .count();
        let stopped = refill + 1 + vms == steps.len();
        ensure!(
            vms == CALIBRATION_RUNS || (stopped && vms < CALIBRATION_RUNS),
            "a refill of {vms} empty VMs: {all:?}"
        );
        ensure!(
            refill.checked_sub(1).and_then(|before| steps.get(before)) == Some(&Step::Run),
            "a refill that no run asked for: {all:?}"
        );
        steps.drain(refill..=refill + vms);
        println!("(a run held a count its baseline lacked, so the runner calibrated again) ");
    }
    ensure!(
        steps == expected,
        "expected {expected:?}, with at most 1 refill after a run, got {all:?}"
    );
    Ok(())
}

/// Every row, its bytes, and every failure the job's 2 iterations left, and the profile's if it asked
/// for 1.
async fn check_artifacts(
    server: &TestServer,
    user: &TestUser,
    slug: &str,
    up: &Stopped,
) -> Result<()> {
    let Stopped {
        job: json_job,
        report,
        runs,
        ..
    } = up;
    let profile = *runs > ITERATIONS;
    ensure!(
        json_job.status == JobStatus::Processed,
        "the job ended {}",
        json_job.status
    );
    let results = &json_job
        .output
        .as_ref()
        .context("A processed job has its output")?
        .results;
    ensure!(results.len() == ITERATIONS, "{} results", results.len());
    for result in results {
        let failed: Vec<&str> = result
            .failed_artifacts
            .iter()
            .flatten()
            .map(|JsonFailedArtifact { path, .. }| path.as_ref())
            .collect();
        ensure!(failed == [MISSING], "failed artifacts: {failed:?}");
        let files: Vec<_> = result
            .output
            .iter()
            .flatten()
            .map(|(path, file)| (path.as_str(), file.split_whitespace().collect::<String>()))
            .collect();
        ensure!(
            matches!(files.as_slice(), [(RESULTS, results)] if results == r#"{"bench":{"latency":{"value":1.0}}}"#),
            "output files: {files:?}"
        );
    }

    // Each row records its execution, and its iteration is the execution's.
    let rows: Vec<(i32, String, String, i32)> = schema::artifact::table
        .inner_join(schema::job_execution::table)
        .inner_join(schema::report::table)
        .filter(schema::report::uuid.eq(report.to_string()))
        .order((schema::artifact::iteration, schema::artifact::path))
        .select((
            schema::artifact::iteration,
            schema::artifact::path,
            schema::job_execution::uuid,
            schema::job_execution::iteration,
        ))
        .load(&mut server.db_conn())?;
    let mut executions: Vec<&str> = rows
        .iter()
        .map(|(_, _, execution, _)| execution.as_str())
        .collect();
    executions.dedup();
    let mut expected_rows = vec![(0, BIG), (0, SMALL), (1, BIG), (1, SMALL)];
    if profile {
        expected_rows.push((2, "profile.pprof"));
    }
    ensure!(
        executions.len() == ITERATIONS + usize::from(profile)
            && rows
                .iter()
                .all(|(iteration, _, _, execution_iteration)| iteration == execution_iteration)
            && rows
                .iter()
                .map(|(iteration, path, _, _)| (*iteration, path.as_str()))
                .eq(expected_rows),
        "rows: {rows:?}"
    );

    let report = get_report(server, user, slug, *report).await?;
    for artifact in report.artifacts.into_iter().flatten() {
        let path: &str = artifact.path.as_ref();
        let downloaded = download(server, user, slug, report.uuid, &artifact).await?;
        if artifact.profile.unwrap_or_default() {
            assert_sound(&Profile::read(&downloaded).context("The profile is no pprof file")?)?;
            continue;
        }
        ensure!(
            Some(&downloaded) == expected(path).as_ref(),
            "the download of {path} ({} bytes) is not the file the image wrote",
            downloaded.len()
        );
    }
    Ok(())
}

pub(super) async fn download(
    server: &TestServer,
    user: &TestUser,
    slug: &str,
    report: ReportUuid,
    artifact: &JsonArtifact,
) -> Result<Vec<u8>> {
    let bytes = server
        .client
        .get(server.api_url(&format!(
            "/v0/projects/{slug}/reports/{report}/artifacts/{}",
            artifact.uuid
        )))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .send()
        .await?
        .error_for_status()?
        .bytes()
        .await?;
    Ok(bytes.to_vec())
}

/// The host that the first cached baseline was taken on.
fn cached_host(cache: &serde_json::Value) -> Result<&serde_json::Value> {
    field(field(first(field(cache, "entries")?)?, "key")?, "host")
}

/// The results of the job's iterations, which all ran, as did the profile's run, which left no
/// result.
fn processed(up: &Stopped) -> Result<&[JsonIterationOutput]> {
    ensure!(
        up.job.status == JobStatus::Processed,
        "the job ended {}",
        up.job.status
    );
    let runs = (up.logged(BENCHMARK_RUN), up.logged(PROFILE_RUN));
    ensure!(
        runs == (ITERATIONS, up.runs - ITERATIONS),
        "{runs:?} runs of the iterations and the profile"
    );
    let output = up
        .job
        .output
        .as_ref()
        .context("A processed job has its output")?;
    ensure!(
        output.missing_profile.is_none(),
        "no profile: {:?}",
        output.missing_profile
    );
    ensure!(
        output.results.len() == ITERATIONS,
        "{} results",
        output.results.len()
    );
    Ok(&output.results)
}

/// The runner gave 1 reason for no counters, which only a host that cannot count its guests gives
/// and which is returned, and booted an empty VM only where nothing else shows that reason.
fn check_cannot_count(up: &Stopped, required: bool) -> Result<String> {
    let reasons: Vec<String> = records_with(&up.stderr, NO_COUNTERS)
        .map(|record| {
            logged_text(&record, "reason")
                .unwrap_or_default()
                .to_owned()
        })
        .collect();
    let [reason] = reasons.as_slice() else {
        bail!("expected 1 reason for no counters, got {reasons:?}");
    };
    ensure!(
        cannot_count(reason),
        "no counters, for a reason a host that cannot count does not give: {reason}"
    );
    let empty_vms = if reason == COUNTED_NOTHING {
        BASELINE_TRIES
    } else {
        0
    };
    ensure!(
        up.logged(EMPTY_VM) <= empty_vms,
        "a host that cannot count booted {} empty VMs: {reason}",
        up.logged(EMPTY_VM)
    );
    ensure!(
        !required,
        "counting is required, and this host does not count its guests: {reason}"
    );
    println!("(this host does not count its guests: {reason}) ");
    Ok(reason.clone())
}

/// The runner logged nothing about counters for a job that asked for none, on a host that gives
/// `reason` for a job that does. One that opens the events and counts nothing shows it only in an
/// empty VM, which the runner logs.
fn check_silent(stderr: &str, reason: &str) -> Result<()> {
    let logged: Vec<Record> = records(stderr)
        .filter(|record| {
            logged_text(record, "msg").is_some_and(|msg| msg.to_lowercase().contains("counter"))
        })
        .collect();
    ensure!(
        reason == COUNTED_NOTHING || logged.is_empty(),
        "logged for a job that asked for no counters: {logged:?}"
    );
    Ok(())
}

/// Whether `reason` is one that a host which cannot count its guests gives: the kernel refused to
/// open an event for lack of support or permission, or it counted nothing.
fn cannot_count(reason: &str) -> bool {
    let refusals = [
        libc::ENOENT,
        libc::ENODEV,
        libc::ENOSYS,
        libc::EOPNOTSUPP,
        libc::EACCES,
        libc::EPERM,
    ];
    reason == COUNTED_NOTHING
        || (reason.starts_with("the host cannot count ")
            && refusals
                .iter()
                .any(|errno| reason.ends_with(&format!("(os error {errno})"))))
}

/// The runner took the `expected` steps, and every execution has counts, the first among them.
fn check_every_run_counted(up: &Stopped, expected: &[Step]) -> Result<()> {
    let results = processed(up)?;
    check_steps(steps(&up.stderr)?, expected)?;
    for result in results {
        check_counts(
            result
                .counters
                .as_deref()
                .context("an execution with no counters")?,
        )?;
    }
    Ok(())
}

/// How long the runner's first calibration took, from its first empty VM to its baseline.
fn calibration_time(up: &Stopped) -> Result<Duration> {
    let at = |msg: &str| {
        records_with(&up.stderr, msg)
            .next()
            .as_ref()
            .and_then(time_of_day_micros)
            .with_context(|| format!("no time of `{msg}`"))
    };
    let (began, ended) = (at(EMPTY_VM)?, at(CALIBRATED)?);
    Ok(Duration::from_micros(micros_between(began, ended)))
}

/// Both rings of instructions and cycles are counted, each less its baseline, and the shell's loop
/// is mostly user work.
fn check_counts(counters: &[JsonCounter]) -> Result<()> {
    for event in [CounterEvent::Instructions, CounterEvent::Cycles] {
        for ring in [CounterRing::User, CounterRing::Kernel] {
            ensure!(
                counters
                    .iter()
                    .any(|counter| counter.event == event && counter.ring == ring),
                "no {event:?} in the {ring} ring: {counters:?}"
            );
        }
    }
    for counter in counters {
        let JsonCounter {
            event,
            ring,
            value,
            raw,
            baseline,
        } = counter;
        let (raw, baseline) = (u64::from(*raw), u64::from(*baseline));
        println!(
            "(counted {} {ring}: {} = {raw} less {baseline}) ",
            serde_json::to_string(event)?,
            value.0
        );
        ensure!(
            i128::from(value.0) == i128::from(raw) - i128::from(baseline) && raw > 0,
            "{counter:?}"
        );
    }
    let instructions = |ring| {
        counters
            .iter()
            .find(|counter| (counter.event, counter.ring) == (CounterEvent::Instructions, ring))
            .map(|counter| counter.value.0)
    };
    ensure!(
        instructions(CounterRing::User) > instructions(CounterRing::Kernel).max(Some(0)),
        "a loop in the shell ran more instructions in the kernel: {counters:?}"
    );
    Ok(())
}

/// Each line the report stored on the image's benchmark, by its iteration and its parameters.
fn stored_lines(server: &TestServer, slug: &str, report: ReportUuid) -> Result<Vec<(i32, String)>> {
    let stored: Vec<(i32, ParameterSet)> = schema::report_benchmark::table
        .inner_join(schema::report::table)
        .inner_join(schema::benchmark::table)
        .inner_join(schema::variant::table)
        .filter(schema::report::uuid.eq(report.to_string()))
        .filter(schema::benchmark::name.eq(slug))
        .select((
            schema::report_benchmark::iteration,
            schema::variant::parameters,
        ))
        .load(&mut server.db_conn())?;
    let mut stored: Vec<_> = stored
        .into_iter()
        .map(|(iteration, parameters)| (iteration, parameters.canonical()))
        .collect();
    stored.sort();
    Ok(stored)
}

/// Only the second iteration stored counts, a line for each ring.
fn check_stored_counts(server: &TestServer, slug: &str, report: ReportUuid) -> Result<()> {
    let stored = stored_lines(server, slug, report)?;
    let line = |ring: &str| {
        (
            1,
            format!(
                r#"{{"bencher.command":"","bencher.ring":"{ring}","bencher.source":"runner"}}"#
            ),
        )
    };
    ensure!(
        stored == [line("kernel"), line("user")],
        "stored lines: {stored:?}"
    );
    Ok(())
}

/// A stop reached the runner between 2 empty VMs of a calibration, or the host refuses to open its
/// events, so there was none to stop, which passes unless counting is `required`. A host that opens
/// them and counts nothing calibrates too, so there only `guest_counters` and `uncounted_job` read
/// `required`.
fn check_stopped(up: &Stopped, required: bool) -> Result<()> {
    if up.logged(EMPTY_VM) == 0 {
        return check_cannot_count(up, required).map(drop);
    }
    ensure!(
        up.logged(EMPTY_VM) < CALIBRATION_RUNS,
        "the calibration ran on past the stop"
    );
    ensure!(
        up.logged("Counters not calibrated") == 0,
        "the stop logged as a failure to calibrate"
    );
    let Stopped { stop, baseline, .. } = up;
    ensure!(baseline.is_none(), "a partial baseline: {baseline:?}");
    ensure!(*stop < STOP_WAIT, "the runner took {stop:?} to stop");
    println!("(stopped in {}ms) ", stop.as_millis());
    Ok(())
}

/// Pushes the image of the OCI layout at `image_path`, and returns its manifest's digest.
pub(super) async fn push_image(
    server: &TestServer,
    token: &str,
    slug: &str,
    image_path: &Utf8Path,
) -> Result<String> {
    let blob = |digest: &str| -> Result<Vec<u8>> {
        let hex = digest
            .strip_prefix("sha256:")
            .with_context(|| format!("Not a sha256 digest: {digest}"))?;
        Ok(std::fs::read(image_path.join("blobs/sha256").join(hex))?)
    };
    let index: serde_json::Value =
        serde_json::from_slice(&std::fs::read(image_path.join("index.json"))?)?;
    let mut descriptor = first(field(&index, "manifests")?)?.clone();
    // A build with attestations leaves an index of the image and its attestations.
    if text(&descriptor, "mediaType")? == "application/vnd.oci.image.index.v1+json" {
        let nested: serde_json::Value =
            serde_json::from_slice(&blob(text(&descriptor, "digest")?)?)?;
        descriptor = field(&nested, "manifests")?
            .as_array()
            .context("No manifests in the index")?
            .iter()
            .find(|manifest| {
                manifest
                    .get("platform")
                    .and_then(|platform| platform.get("os"))
                    .is_some_and(|os| os == "linux")
            })
            .context("No image for Linux in the index")?
            .clone();
    }
    let digest = text(&descriptor, "digest")?.to_owned();
    let media_type = text(&descriptor, "mediaType")?.to_owned();
    let manifest_bytes = blob(&digest)?;
    let manifest: serde_json::Value = serde_json::from_slice(&manifest_bytes)?;
    let layers = field(&manifest, "layers")?
        .as_array()
        .context("No layers")?;
    for descriptor in std::iter::once(field(&manifest, "config")?).chain(layers) {
        server
            .upload_blob(slug, token, &blob(text(descriptor, "digest")?)?)
            .await;
    }
    let response = server
        .client
        .put(server.api_url(&format!("/v2/{slug}/manifests/{digest}")))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(token),
        )
        .header("Content-Type", media_type)
        .body(manifest_bytes)
        .send()
        .await?;
    ensure!(
        response.status().is_success(),
        "the manifest push answered {}",
        response.status()
    );
    Ok(digest)
}

fn field<'a>(value: &'a serde_json::Value, key: &str) -> Result<&'a serde_json::Value> {
    value
        .get(key)
        .with_context(|| format!("No `{key}` in {value}"))
}

fn text<'a>(value: &'a serde_json::Value, key: &str) -> Result<&'a str> {
    field(value, key)?
        .as_str()
        .with_context(|| format!("`{key}` is not text in {value}"))
}

fn first(value: &serde_json::Value) -> Result<&serde_json::Value> {
    value
        .get(0)
        .with_context(|| format!("No first entry in {value}"))
}

/// A spec whose jobs run sandboxed, small enough for a nested guest.
pub(super) fn insert_spec(server: &TestServer) -> Result<SpecUuid> {
    let spec = SpecUuid::new();
    diesel::sql_query(
        "INSERT INTO spec (uuid, name, slug, os, architecture, sandbox, cpu, memory, disk, network, created, modified)
            VALUES (?, 'remote-artifacts', 'remote-artifacts', 'linux', 'x86_64', 'firecracker', 1, 536870912, 1073741824, 0, 0, 0)",
    )
    .bind::<diesel::sql_types::Text, _>(spec.to_string())
    .execute(&mut server.db_conn())?;
    Ok(spec)
}

pub(super) async fn create_runner(
    server: &TestServer,
    admin: &TestUser,
    name: &str,
    spec: &SpecUuid,
) -> Result<JsonRunnerKey> {
    let runner: JsonRunnerKey = server
        .client
        .post(server.api_url("/v0/runners"))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&admin.token),
        )
        .json(&serde_json::json!({ "name": name }))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    server
        .client
        .post(server.api_url(&format!("/v0/runners/{}/specs", runner.uuid)))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&admin.token),
        )
        .json(&serde_json::json!({ "spec": spec }))
        .send()
        .await?
        .error_for_status()?;
    Ok(runner)
}

/// What a job asks for.
#[derive(Debug, Clone, Copy)]
pub(super) struct JobRequest<'a> {
    pub iterations: usize,
    pub timeout: u32,
    /// Where the job's results are, or none for a job that prints them.
    pub file_paths: &'a [&'a str],
    pub artifact_paths: &'a [&'a str],
    pub env: &'a [(&'a str, &'a str)],
    pub allow_failure: bool,
    /// Its counters and its profile.
    pub profile: bool,
}

/// Submits a job, as no one if there is no `user`. It then points the job at this server's registry,
/// since the test server names a fixed port as its registry, not the one it bound.
pub(super) async fn submit(
    server: &TestServer,
    user: Option<&TestUser>,
    slug: &str,
    digest: &str,
    spec: &SpecUuid,
    request: JobRequest<'_>,
) -> Result<(JobUuid, ReportUuid)> {
    let JobRequest {
        iterations,
        timeout,
        file_paths,
        artifact_paths,
        env,
        allow_failure,
        profile,
    } = request;
    let env: BTreeMap<_, _> = env.iter().copied().collect();
    let now = bencher_json::DateTime::now();
    let mut run = server.client.post(server.api_url("/v0/run"));
    if let Some(user) = user {
        run = run.header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        );
    }
    let report: JsonReport = run
        .json(&serde_json::json!({
            "project": slug,
            "branch": "main",
            "testbed": "localhost",
            "start_time": now,
            "end_time": now,
            "results": [],
            "job": {
                "image": format!("localhost/{slug}@{digest}"),
                "spec": spec,
                "iter": iterations,
                "timeout": timeout,
                "file_paths": (!file_paths.is_empty()).then_some(file_paths),
                "artifact_paths": artifact_paths,
                "env": env,
                "allow_failure": allow_failure.then_some(true),
                "profile": profile.then_some(true),
            },
        }))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let job = report.job.context("The run has no job")?;
    diesel::sql_query("UPDATE job SET config = json_set(config, '$.registry', ?) WHERE uuid = ?")
        .bind::<diesel::sql_types::Text, _>(&server.url)
        .bind::<diesel::sql_types::Text, _>(job.to_string())
        .execute(&mut server.db_conn())?;
    Ok((job, report.uuid))
}

/// Wait until the job ends, or until `done` says so, which is asked after each read of the job.
async fn wait_for_job<F>(
    server: &TestServer,
    user: &TestUser,
    slug: &str,
    job: JobUuid,
    mut done: F,
) -> Result<JsonJob>
where
    F: FnMut() -> bool,
{
    let started = Instant::now();
    loop {
        let json_job = get_job(server, user, slug, job).await?;
        if ended(&json_job) || done() {
            return Ok(json_job);
        }
        if started.elapsed() > JOB_WAIT {
            bail!("the job was still {} after {JOB_WAIT:?}", json_job.status);
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

pub(super) fn ended(json_job: &JsonJob) -> bool {
    matches!(
        json_job.status,
        JobStatus::Processed | JobStatus::Failed | JobStatus::Canceled
    )
}

pub(super) async fn get_job(
    server: &TestServer,
    user: &TestUser,
    slug: &str,
    job: JobUuid,
) -> Result<JsonJob> {
    Ok(server
        .client
        .get(server.api_url(&format!("/v0/projects/{slug}/jobs/{job}")))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?)
}

pub(super) async fn get_report(
    server: &TestServer,
    user: &TestUser,
    slug: &str,
    report: ReportUuid,
) -> Result<JsonReport> {
    Ok(server
        .client
        .get(server.api_url(&format!("/v0/projects/{slug}/reports/{report}")))
        .header(
            bencher_json::AUTHORIZATION,
            bencher_json::bearer_header(&user.token),
        )
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?)
}

#[cfg(test)]
mod tests {
    use super::{
        BENCHMARK_RUN, CALIBRATING, CALIBRATION, CALIBRATION_RUNS, COUNTED_NOTHING, EMPTY_VM,
        NO_COUNTERS, Step, cannot_count, check_silent, check_steps, steps,
    };

    // Kills a check that fails a runner for a count its host had room for once and not again, and
    // one that lets any other calibration through: a second refill, one with no run before it, one
    // cut short though the runner went on, or a missing or repeated baseline.
    #[test]
    fn a_runner_may_refill_its_baseline_once_after_a_run() {
        let [calibration, runs] = [&CALIBRATION[..], &[Step::Run; 2]];
        let refill = |vms| [vec![Step::Refill], vec![Step::EmptyVm; vms]].concat();
        let whole = refill(CALIBRATION_RUNS);
        let run = &[Step::Run][..];
        let expected = [calibration, runs].concat();
        for steps in [
            vec![calibration, runs],
            vec![calibration, run, &whole, run],
            vec![calibration, runs, &whole],
            vec![calibration, runs, &refill(2)],
            vec![calibration, runs, &refill(0)],
        ] {
            check_steps(steps.concat(), &expected).unwrap();
        }
        for steps in [
            vec![runs],
            vec![calibration, calibration, runs],
            vec![calibration, run, calibration, run],
            vec![calibration, &whole, runs],
            vec![&whole, runs],
            vec![calibration, run, &refill(2), run],
            vec![calibration, run, &whole, run, &whole],
            vec![calibration, runs, &refill(CALIBRATION_RUNS + 1)],
            vec![calibration, run],
        ] {
            let steps = steps.concat();
            assert!(check_steps(steps.clone(), &expected).is_err(), "{steps:?}");
        }
    }

    // Kills a refill read as a first calibration, and a calibration for no reason that passes.
    #[test]
    fn a_calibration_is_read_by_its_reason() {
        let record = |msg: &str, reason: &str| {
            serde_json::json!({ "level": "INFO", "msg": msg, "reason": reason }).to_string()
        };
        let calibrating = "Calibrating the empty VM's counters";
        let lacks = "the shape's baseline lacks the count of Branches in the guest's kernel ring";
        let stderr = [
            record("Executing benchmark run", ""),
            record(calibrating, "this runner has no baseline of the shape"),
            record("Booting an empty VM to calibrate the counters", ""),
            record("Booting VM", ""),
            record(calibrating, lacks),
        ];
        assert_eq!(
            steps(&stderr.join("\n")).unwrap(),
            [Step::Run, Step::Calibration, Step::EmptyVm, Step::Refill]
        );
        steps(&record(calibrating, "")).unwrap_err();
    }

    // Kills a check that passes a runner which tries to count, or says why it does not, for a job
    // that never asked, and one that fails a host whose empty VM has to show that it counts nothing.
    #[test]
    fn a_host_that_refuses_the_events_says_nothing_for_a_job_that_never_asked() {
        let refused = "the host cannot count Instructions in the guest's user ring: No such file or directory (os error 2)";
        let logged = |msg: &str| {
            [BENCHMARK_RUN, msg, "Run metrics"]
                .map(|msg| serde_json::json!({ "level": "INFO", "msg": msg }).to_string())
                .join("\n")
        };
        check_silent(&logged("Booting VM"), refused).unwrap();
        for msg in [
            CALIBRATING,
            EMPTY_VM,
            "Counters not calibrated",
            NO_COUNTERS,
        ] {
            assert!(check_silent(&logged(msg), refused).is_err(), "{msg}");
            check_silent(&logged(msg), COUNTED_NOTHING).unwrap();
        }
    }

    // Kills a check that takes any reason for no counters, which passes on every host once the
    // runner asks for its events wrongly or never calibrates, and one that takes none.
    #[test]
    fn only_a_host_that_cannot_count_gives_its_reasons() {
        let refused = |errno: i32| {
            format!(
                "the host cannot count Instructions in the guest's user ring: {}",
                std::io::Error::from_raw_os_error(errno)
            )
        };
        for errno in [
            libc::ENOENT,
            libc::ENODEV,
            libc::ENOSYS,
            libc::EOPNOTSUPP,
            libc::EACCES,
            libc::EPERM,
        ] {
            assert!(cannot_count(&refused(errno)), "{}", refused(errno));
        }
        assert!(cannot_count(COUNTED_NOTHING));

        for errno in [libc::EINVAL, libc::E2BIG, libc::EMFILE, libc::EBUSY] {
            assert!(!cannot_count(&refused(errno)), "{}", refused(errno));
        }
        for reason in [
            "",
            "the empty VM's baseline is not cached for this shape yet",
            "no event has both a count and a baseline",
            "the VM's cgroup could not be opened: Permission denied (os error 13)",
        ] {
            assert!(!cannot_count(reason), "{reason}");
        }
    }
}
