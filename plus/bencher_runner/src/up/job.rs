use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bencher_json::runner::{
    JobErrorCode, JsonIterationOutput, PROFILE_RESULT_SECS, RunnerMessage, ServerMessage,
};
use bencher_json::{BmfVersion, JsonClaimedJob};
use bencher_oci::OciError;
use camino::Utf8PathBuf;
use slog::{Logger, error, info, o, warn};

use super::UpConfig;
use super::keep_alive::PING_INTERVAL;
use super::state_machine::JobFinishResult;
use super::websocket::JobChannel;
use crate::artifact::ArtifactFile;
#[cfg(target_os = "linux")]
use crate::counter::baseline::VmShape;
#[cfg(target_os = "linux")]
use crate::firecracker::FirecrackerError;
use crate::profile::{GuestProfile, NoProfile};
use crate::run::PreparedImage;
use crate::{ExecutionError, GuestCounters, JobDeadline, RunnerError};

// NUL bytes are invalid in file paths on all OSes (POSIX and Windows),
// so this key can never collide with a real file collected from the VM.
// The server ignores keys (`output.into_values()`), but a collision in
// the BTreeMap would silently drop one entry.
const METRIC_OUTPUT_KEY: &str = "\0bencher";

/// Check whether the sandbox configuration is allowed by the runner.
///
/// Returns `Ok(())` if the job may proceed, or `Err` with a human-readable
/// reason when the runner is not configured to accept the requested sandbox.
fn check_sandbox_allowed(
    sandbox: Option<bencher_json::Sandbox>,
    allow_no_sandbox: bool,
) -> Result<(), &'static str> {
    match sandbox {
        Some(bencher_json::Sandbox::Firecracker) => Ok(()),
        None if allow_no_sandbox => Ok(()),
        None => Err(
            "Job requires non-sandboxed execution but runner was not started with --danger-allow-no-sandbox",
        ),
    }
}

/// Every record of the Job carries its `job`.
pub fn execute_job(
    log: &Logger,
    config: &UpConfig,
    job: &JsonClaimedJob,
    ws: &Arc<Mutex<JobChannel>>,
    host: &mut crate::jail::HostPreparation,
) -> JobFinishResult {
    let log = &log.new(o!("job" => job.uuid.to_string()));
    // The Runner has just sent `Running`, which starts the server's clock too.
    let deadline = start_deadline(job);

    // Only allow jobs with a known sandbox type or explicit opt-in for non-sandboxed.
    if let Err(reason) = check_sandbox_allowed(job.spec.sandbox, config.allow_no_sandbox) {
        return JobFinishResult::Failed {
            error: reason.to_owned(),
            results: Vec::new(),
            error_code: None,
        };
    }

    // Build runner Config from claimed job spec (all values from job spec, no defaults)
    let job_config = match build_config_from_job(config, job) {
        Ok(config) => config,
        Err(e) => {
            return JobFinishResult::Failed {
                error: e.to_string(),
                results: Vec::new(),
                error_code: None,
            };
        },
    };
    let cancel_flag = Arc::new(AtomicBool::new(false));
    let stop_flag = Arc::new(AtomicBool::new(false));
    let (running, done) = mpsc::sync_channel(0);
    let heartbeat = spawn_heartbeat_thread(log, config, ws, &cancel_flag, done);
    let stop_watcher = spawn_stop_watcher(log, config, &cancel_flag, &stop_flag);

    // Passing cancel_flag so the wait for the VM can abort early when the
    // server cancels or the runner stops.
    let (mut run, artifacts) = run_job(log, job, &job_config, host, deadline, &cancel_flag);
    // While the heartbeat still runs, since the server takes the execution's
    // result only after its uploads.
    run.upload_artifacts(log, config, job, artifacts, &cancel_flag, deadline);

    // Stop the heartbeat and stop watcher threads
    drop(running);
    stop_flag.store(true, Ordering::SeqCst);
    if heartbeat.join().is_err() {
        warn!(log, "Thread panicked"; "thread" => "heartbeat");
    }
    let stopped = stop_watcher.join().unwrap_or_else(|_panic| {
        warn!(log, "Thread panicked"; "thread" => "stop watcher");
        false
    });
    if stopped {
        info!(log, "Job stopped with the runner");
        return run.stopped();
    }

    let canceled = cancel_flag.load(Ordering::SeqCst);
    if canceled {
        info!(log, "Job canceled by the server");
    }
    run.finish(canceled)
}

fn start_deadline(job: &JsonClaimedJob) -> JobDeadline {
    let budget = Duration::from_secs(job.config.timeout.as_secs());
    JobDeadline::start(if job.take_profile.unwrap_or_default() {
        budget.saturating_sub(Duration::from_secs(u64::from(PROFILE_RESULT_SECS)))
    } else {
        budget
    })
}

/// Pulls the Job's image and runs it once, since the server sends each of a
/// Job's iterations as a Job of its own, and returns the run with its
/// artifacts: those the Job declared, or for the execution that takes the
/// Job's profile, the profile alone, or why there is none.
fn run_job(
    log: &Logger,
    job: &JsonClaimedJob,
    job_config: &crate::Config,
    host: &mut crate::jail::HostPreparation,
    deadline: JobDeadline,
    cancel_flag: &AtomicBool,
) -> (Run, Vec<ArtifactFile>) {
    let allow_failure = job.config.allow_failure.unwrap_or_default();
    // Pinned when the server accepted the run; a config from before the pin is version 0.
    let bmf_version = job.config.bmf_version.unwrap_or_default();
    let benchmark_name = if job_config.build_time {
        match build_benchmark_name(job) {
            Ok(name) => Some(name),
            Err(e) => {
                warn!(log, "No benchmark name for the build time"; "error" => bencher_logger::capped(&e));
                None
            },
        }
    } else {
        None
    };

    let take_profile = job.take_profile.unwrap_or_default();
    // A profile's VM is never counted, so its shape needs no baseline.
    #[cfg(target_os = "linux")]
    if job_config.sandbox.is_some() && !take_profile {
        crate::vm::note_new_shape(job_config, host);
    }

    // Before the pull, since nothing would run the image.
    if take_profile && job_config.sandbox.is_none() {
        return profile_run(Err(NoProfile::NoSandbox));
    }
    let image = match PreparedImage::prepare(log, job_config, host, Some(cancel_flag), deadline) {
        Ok(image) => image,
        Err(e) => {
            return (Run::failed_with(&e), Vec::new());
        },
    };
    if take_profile {
        return profile_run(image.profile(log, job_config, host, Some(cancel_flag), deadline));
    }
    let mut artifacts = Vec::new();
    let run = run_once(log, allow_failure, deadline, cancel_flag, |deadline| {
        let mut output = image.execute(log, job_config, host, Some(cancel_flag), deadline)?;
        artifacts = std::mem::take(&mut output.artifacts);
        Ok(output_to_iteration(
            log,
            output,
            job_config.build_time,
            job_config.file_size,
            benchmark_name.as_ref(),
            bmf_version,
        ))
    });
    image.discard(host, Some(cancel_flag), deadline);
    (run, artifacts)
}

/// The code of a Job that failed with this error. A registry that failed or did not answer has none,
/// since a tag, a project, or a limit is not the cause.
fn error_code(error: &RunnerError) -> Option<JobErrorCode> {
    if matches!(error, RunnerError::Oci(OciError::Refused { .. })) {
        Some(JobErrorCode::ImagePullRefused)
    } else if is_out_of_time(error) {
        Some(JobErrorCode::JobTimeout)
    } else {
        None
    }
}

/// Whether the time of the Job ran out, before its run or in it.
fn is_out_of_time(error: &RunnerError) -> bool {
    #[cfg(target_os = "linux")]
    if matches!(
        error,
        RunnerError::Firecracker(FirecrackerError::NoTimeToBoot(_) | FirecrackerError::Timeout(_))
    ) {
        return true;
    }
    matches!(error, RunnerError::Execution(ExecutionError::Timeout(_)))
}

/// The run that took the Job's profile, with the profile, or why there is
/// none, which the upload then logs and lists.
fn profile_run(profile: Result<GuestProfile, NoProfile>) -> (Run, Vec<ArtifactFile>) {
    let (contents, exit_code) = match profile {
        Ok(GuestProfile { pprof, exit_code }) => (Ok(pprof), exit_code.unwrap_or_default()),
        Err(reason) => (Err(reason.to_string()), 0),
    };
    let artifact = ArtifactFile {
        path: Utf8PathBuf::from(String::from(bencher_json::ArtifactPath::profile())),
        contents,
    };
    (Run::profile(exit_code), vec![artifact])
}

/// Runs the Job with what is left of `deadline`, unless the server has
/// canceled it or its time has run out.
fn run_once<F>(
    log: &Logger,
    allow_failure: bool,
    deadline: JobDeadline,
    cancel_flag: &AtomicBool,
    run: F,
) -> Run
where
    F: FnOnce(JobDeadline) -> Result<JsonIterationOutput, RunnerError>,
{
    if cancel_flag.load(Ordering::SeqCst) {
        return Run::default();
    }
    if deadline.remaining().is_zero() {
        return Run {
            error_code: Some(JobErrorCode::JobTimeout),
            ..Run::failed("Job timed out: no time was left for its run".to_owned())
        };
    }
    info!(log, "Starting run");
    match run(deadline) {
        Ok(output) => {
            let failure = (output.exit_code != 0 && !allow_failure).then(|| {
                format!(
                    "Benchmark exited with non-zero exit code: {}",
                    output.exit_code
                )
            });
            Run {
                output: Some(output),
                failure,
                error_code: None,
            }
        },
        // A run with no result, which the server drops under allow_failure.
        // A run out of time fails the Job, since the Job is out of time too.
        Err(e) if allow_failure && !deadline.remaining().is_zero() => {
            warn!(log, "Run failed, skipped under allow_failure"; "error" => bencher_logger::capped(&e));
            Run::default()
        },
        Err(e) => Run::failed_with(&e),
    }
}

/// What the Job's run leaves behind for its outcome.
#[derive(Default)]
struct Run {
    output: Option<JsonIterationOutput>,
    /// Why the run failed.
    failure: Option<String>,
    /// The code of the failure, for everyone who can see the Job.
    error_code: Option<JobErrorCode>,
}

impl Run {
    /// The run that took the job's profile, which leaves nothing but the profile and the exit code of
    /// the command, 0 where nothing tells.
    fn profile(exit_code: i32) -> Self {
        Self {
            output: Some(JsonIterationOutput {
                exit_code,
                stdout: None,
                stderr: None,
                output: None,
                failed_artifacts: None,
                counters: None,
            }),
            failure: None,
            error_code: None,
        }
    }

    fn failed_with(error: &RunnerError) -> Self {
        Self {
            error_code: error_code(error),
            ..Self::failed(error.to_string())
        }
    }

    fn failed(error: String) -> Self {
        Self {
            output: None,
            failure: Some(error),
            error_code: None,
        }
    }

    /// A cancel outranks a failure: the server sends one only for a Job it has
    /// already ended, and discards any other outcome as late.
    fn finish(self, canceled: bool) -> JobFinishResult {
        let Self {
            output,
            failure,
            error_code,
        } = self;
        if canceled {
            return JobFinishResult::Canceled;
        }
        let exit_code = output.as_ref().map_or(0, |output| output.exit_code);
        let results = output.into_iter().collect();
        if let Some(error) = failure {
            return JobFinishResult::Failed {
                error,
                results,
                error_code,
            };
        }
        JobFinishResult::Completed { exit_code, results }
    }

    /// Uploads the run's artifacts with the token the Job carries, and lists
    /// each that failed, and why, with the run's output, which a failed upload
    /// never fails. A run with no output, or a canceled one, uploads nothing.
    ///
    /// The uploads stop at the Job's `deadline` and half the server's grace
    /// period, which leaves the other half for the completion to arrive. That
    /// of the Job's profile stops at the `deadline`, since the Job's results
    /// wait for it.
    fn upload_artifacts(
        &mut self,
        log: &Logger,
        config: &UpConfig,
        job: &JsonClaimedJob,
        artifacts: Vec<ArtifactFile>,
        cancel_flag: &AtomicBool,
        deadline: JobDeadline,
    ) {
        let (Some(claimed), Some(output)) = (&job.artifacts, &mut self.output) else {
            return;
        };
        if artifacts.is_empty() || cancel_flag.load(Ordering::SeqCst) {
            return;
        }
        let grace = if job.take_profile.unwrap_or_default() {
            Duration::ZERO
        } else {
            Duration::from_secs(u64::from(claimed.grace_period)) / 2
        };
        let failed = super::artifact::upload_artifacts(
            log,
            &config.host,
            job.config.project,
            claimed,
            artifacts,
            cancel_flag,
            super::artifact::Uploads {
                retry: super::artifact::Retry::DEFAULT,
                cut_off: deadline.extended_by(grace),
            },
        );
        if !failed.is_empty() {
            output.failed_artifacts = Some(failed);
        }
    }

    /// The runner's stop is why the Job failed, whatever ended its run.
    fn stopped(self) -> JobFinishResult {
        JobFinishResult::Failed {
            error: "the runner stopped".to_owned(),
            results: self.output.into_iter().collect(),
            error_code: None,
        }
    }
}

/// Derive the benchmark name for build-time tracking from the job config.
///
/// Precedence: entrypoint+cmd joined string (matches CLI behavior),
/// then image reference, then project@digest as last resort.
fn build_benchmark_name(
    job: &JsonClaimedJob,
) -> Result<bencher_json::BenchmarkName, bencher_json::ValidError> {
    let args = job
        .config
        .entrypoint
        .iter()
        .flatten()
        .chain(job.config.cmd.iter().flatten())
        .map(String::as_str)
        .collect::<Vec<_>>();
    // No arguments, or one empty one, join to an empty name.
    if !matches!(args.as_slice(), [] | [""]) {
        return bencher_json::BenchmarkName::from_args(&args);
    }
    if let Some(image) = &job.config.image {
        return image.to_string().parse();
    }
    format!("{}@{}", job.config.project, job.config.digest).parse()
}

fn output_to_iteration(
    log: &Logger,
    output: crate::RunOutput,
    build_time: bool,
    file_size: bool,
    benchmark_name: Option<&bencher_json::BenchmarkName>,
    bmf_version: BmfVersion,
) -> JsonIterationOutput {
    let file_output = build_metric_output(
        log,
        build_time.then_some(output.duration),
        file_size,
        output.output_files,
        // As in `bencher run`, a command that failed has no build time.
        benchmark_name.filter(|_| output.exit_code == 0),
        bmf_version,
    );
    JsonIterationOutput {
        exit_code: output.exit_code,
        stdout: if output.stdout.is_empty() {
            None
        } else {
            Some(output.stdout)
        },
        stderr: if output.stderr.is_empty() {
            None
        } else {
            Some(output.stderr)
        },
        output: file_output,
        failed_artifacts: None,
        counters: output.counters,
    }
}

fn build_metric_output(
    log: &Logger,
    build_time: Option<Duration>,
    file_size: bool,
    output_files: Option<Vec<(Utf8PathBuf, Vec<u8>)>>,
    benchmark_name: Option<&bencher_json::BenchmarkName>,
    bmf_version: BmfVersion,
) -> Option<BTreeMap<Utf8PathBuf, String>> {
    use bencher_json::{
        JsonNewMetric,
        project::measure::built_in::{self, BuiltInMeasure as _},
        project::metric::{JsonNewResults, MetricResults},
    };

    let has_metrics = build_time.is_some() || file_size;
    if !has_metrics {
        return output_files.map(|files| {
            files
                .into_iter()
                .map(|(path, bytes)| (path, String::from_utf8_lossy(&bytes).into_owned()))
                .collect()
        });
    }

    let mut metric_results: MetricResults = Vec::new();

    if file_size && let Some(files) = &output_files {
        // In declared order, so the last file with a basename wins, as in `bencher run --file-size`.
        for (path, bytes) in files {
            let file_name = path.file_name().unwrap_or(path.as_str());
            match file_name.parse() {
                Ok(name) => {
                    #[expect(clippy::cast_precision_loss, reason = "file size as f64 metric value")]
                    let size = bytes.len() as f64;
                    metric_results.push((
                        name,
                        vec![(
                            built_in::json::FileSize::name_id(),
                            JsonNewMetric {
                                value: size.into(),
                                ..Default::default()
                            },
                        )],
                    ));
                },
                Err(e) => {
                    warn!(log, "File size metric skipped";
                        "path" => bencher_logger::capped(path),
                        "error" => bencher_logger::capped(&e),
                    );
                },
            }
        }
    }

    // After the file sizes, so a build time named like a file wins, as in `bencher run`.
    if let Some(duration) = build_time
        && let Some(name) = benchmark_name
    {
        let seconds = (duration.as_secs_f64() * 100.0).round() / 100.0;
        metric_results.push((
            name.clone(),
            vec![(
                built_in::json::BuildTime::name_id(),
                JsonNewMetric {
                    value: seconds.into(),
                    ..Default::default()
                },
            )],
        ));
    }

    // Empty rather than none for a Job that asked for a build time, since the
    // server parses the stdout of an iteration with no output instead.
    if metric_results.is_empty() {
        return build_time.map(|_| BTreeMap::new());
    }

    let results = JsonNewResults::new(metric_results, bmf_version);
    let bmf_json = match serde_json::to_string(&results) {
        Ok(json) => json,
        Err(e) => {
            warn!(log, "Metrics not serialized"; "error" => bencher_logger::capped(&e));
            return None;
        },
    };
    let mut output = BTreeMap::new();
    output.insert(Utf8PathBuf::from(METRIC_OUTPUT_KEY), bmf_json);
    Some(output)
}

/// The config of an empty VM of `shape` on this runner, or `None` for a shape with a kernel of
/// its own, which `runner up` never boots.
#[cfg(target_os = "linux")]
pub(super) fn calibration_config(up_config: &UpConfig, shape: &VmShape) -> Option<crate::Config> {
    let VmShape {
        vcpus,
        memory,
        disk,
        network,
        artifacts,
        kernel_cmdline,
        kernel,
    } = shape;
    if kernel.is_some() {
        return None;
    }
    let mut config = crate::Config::new(String::new())
        .with_vcpus(*vcpus)
        .with_memory(*memory)
        .with_disk(*disk)
        .with_network(*network)
        .with_state_dir(up_config.state_dir.clone())
        .with_jail_user(up_config.jail_user)
        .with_sandbox(Some(bencher_json::Sandbox::Firecracker));
    config.kernel_cmdline.clone_from(kernel_cmdline);
    config.sandbox_log_level = up_config.sandbox_log_level;
    if *artifacts {
        config = config.with_artifact_paths(vec![Utf8PathBuf::from("/calibration")]);
    }
    if let Some(max_output_size) = up_config.max_output_size {
        config = config.with_max_output_size(max_output_size);
    }
    if let Some(cpu_layout) = up_config
        .cpu_layout
        .as_ref()
        .filter(|layout| layout.has_isolation())
    {
        config = config.with_cpu_layout(cpu_layout.clone());
    }
    Some(config)
}

/// Build a runner Config from the claimed job and up config.
///
/// Resource requirements (cpu, memory, disk, network) come from the spec as
/// strong types and are passed through directly.
/// Execution details (registry, project, digest, entrypoint, cmd, env, timeout,
/// `file_paths`) come from the config. The OCI token is passed through for
/// authenticated image pulls.
///
/// CPU layout from the up config is passed through for core isolation.
///
/// The up config is destructured so a new runner-level setting is a build error
/// until it is passed through here, rather than silently ignored at runtime.
fn build_config_from_job(
    up_config: &UpConfig,
    job: &JsonClaimedJob,
) -> Result<crate::Config, crate::error::ConfigError> {
    let UpConfig {
        // Protocol and identity settings, which do not describe a run.
        host: _,
        key: _,
        runner: _,
        poll_timeout_secs: _,
        tuning: _,
        no_auto_update: _,
        update_channel: _,
        max_download_size: _,
        allow_no_sandbox: _,
        raid_pause: _,
        cpu_layout,
        max_output_size,
        max_file_count,
        max_symlinks,
        sandbox_log_level,
        image_cache_size,
        state_dir,
        jail_user,
    } = up_config;

    let spec = &job.spec;
    let config = &job.config;

    // Build OCI image reference: host:port/project@digest
    // The API's OCI registry routes use the project UUID/slug as the repository
    // name (e.g., /v2/{project}/manifests/{ref}), so no extra path segments needed.
    // ImageReference::parse() expects Docker-style references (host:port/repo@digest),
    // not full URLs with schemes, so strip the scheme from the registry URL.
    let registry_str = config.registry.as_ref().trim_end_matches('/');
    let (registry_scheme, registry_authority) =
        if let Some(authority) = registry_str.strip_prefix("http://") {
            (bencher_oci::RegistryScheme::Http, authority)
        } else if let Some(authority) = registry_str.strip_prefix("https://") {
            (bencher_oci::RegistryScheme::Https, authority)
        } else {
            (bencher_oci::RegistryScheme::Https, registry_str)
        };
    let oci_image = format!("{registry_authority}/{}@{}", config.project, config.digest);

    let mut runner_config = crate::Config::new(oci_image)
        .with_registry_scheme(registry_scheme)
        .with_token(job.oci_token.as_ref())?
        .with_vcpus(spec.cpu)
        .with_memory(spec.memory)
        .with_disk(spec.disk)
        .with_timeout_secs(u64::from(u32::from(config.timeout)))
        .with_network(spec.network)
        .with_build_time(config.build_time.unwrap_or_default())
        .with_file_size(config.file_size.unwrap_or_default())
        .with_counters(GuestCounters::from_profile(
            config.profile.unwrap_or_default(),
        ))
        .with_entrypoint_opt(config.entrypoint.clone())
        .with_cmd_opt(config.cmd.clone())
        .with_env_opt(config.env.clone());

    // Pass all file paths through for multi-file output extraction
    runner_config = runner_config.with_file_paths_opt(config.file_paths.clone());
    runner_config = runner_config.with_artifact_paths(
        config
            .artifact_paths
            .iter()
            .flatten()
            .map(|path| Utf8PathBuf::from(path.as_ref()))
            .collect(),
    );

    runner_config = runner_config.with_state_dir(state_dir.clone());
    runner_config = runner_config.with_jail_user(*jail_user);
    runner_config.blob_store = image_cache_size.map(|_| crate::jail::blob_store(state_dir));

    // Pass through CPU layout for core isolation
    if let Some(cpu_layout) = cpu_layout
        && cpu_layout.has_isolation()
    {
        runner_config = runner_config.with_cpu_layout(cpu_layout.clone());
    }

    // Pass through max output size if configured
    if let Some(max_output_size) = *max_output_size {
        runner_config = runner_config.with_max_output_size(max_output_size);
    }

    // Pass through max file count if configured
    if let Some(max_file_count) = *max_file_count {
        runner_config = runner_config.with_max_file_count(max_file_count);
    }

    // Pass through max symlinks if configured
    if let Some(max_symlinks) = *max_symlinks {
        runner_config = runner_config.with_max_symlinks(max_symlinks);
    }

    // Pass through sandbox log level
    runner_config.sandbox_log_level = *sandbox_log_level;

    // Pass through sandbox mode from the job spec
    runner_config = runner_config.with_sandbox(spec.sandbox);

    Ok(runner_config)
}

fn spawn_heartbeat_thread(
    log: &Logger,
    config: &UpConfig,
    ws: &Arc<Mutex<JobChannel>>,
    cancel_flag: &Arc<AtomicBool>,
    done: Receiver<()>,
) -> std::thread::JoinHandle<()> {
    let ws_heartbeat = Arc::clone(ws);
    let cancel_heartbeat = Arc::clone(cancel_flag);
    let housekeeping_cores = housekeeping_cores(config);
    let log = log.clone();
    std::thread::spawn(move || {
        if let Err(e) = crate::cpu::pin_current_thread(&housekeeping_cores) {
            warn!(log, "Thread not pinned to housekeeping cores"; "thread" => "heartbeat", "error" => %e);
        }
        heartbeat_loop(&log, &ws_heartbeat, &cancel_heartbeat, PING_INTERVAL, &done);
    })
}

/// Sends a heartbeat at each `interval`, and ends as soon as the Job is
/// `done`, whose result waits for it.
fn heartbeat_loop(
    log: &Logger,
    ws: &Arc<Mutex<JobChannel>>,
    cancel_flag: &AtomicBool,
    interval: Duration,
    done: &Receiver<()>,
) {
    while done.recv_timeout(interval) == Err(RecvTimeoutError::Timeout) {
        let mut ws_guard = match ws.lock() {
            Ok(guard) => guard,
            Err(e) => {
                error!(log, "Heartbeat lock poisoned"; "error" => %e);
                break;
            },
        };

        // Send heartbeat, ignoring errors (main thread handles fatal WS errors)
        if ws_guard.send_message(&RunnerMessage::Heartbeat).is_err() {
            break;
        }

        // Check for cancel
        match ws_guard.try_read_message() {
            Ok(Some(ServerMessage::Cancel)) => {
                cancel_flag.store(true, Ordering::SeqCst);
                break;
            },
            Ok(None | Some(ServerMessage::Ack { .. })) => {},
            Ok(Some(
                msg @ (ServerMessage::Job(_) | ServerMessage::NoJob | ServerMessage::Update { .. }),
            )) => {
                warn!(log, "Unexpected server message during the Job";
                    "detail" => bencher_logger::capped(format!("{msg:?}")),
                );
            },
            Err(_) => break,
        }
    }
}

/// How often the stop watcher looks for the runner's stop.
const STOP_POLL_INTERVAL: Duration = Duration::from_millis(50);

/// Turns the runner's stop into the Job's cancel, so the teardown kills the
/// VMM before the service manager's stop timeout kills the runner.
fn spawn_stop_watcher(
    log: &Logger,
    config: &UpConfig,
    cancel_flag: &Arc<AtomicBool>,
    done_flag: &Arc<AtomicBool>,
) -> std::thread::JoinHandle<bool> {
    let cancel = Arc::clone(cancel_flag);
    let done = Arc::clone(done_flag);
    let housekeeping_cores = housekeeping_cores(config);
    let log = log.clone();
    std::thread::spawn(move || {
        if let Err(e) = crate::cpu::pin_current_thread(&housekeeping_cores) {
            warn!(log, "Thread not pinned to housekeeping cores"; "thread" => "stop watcher", "error" => %e);
        }
        cancel_on_stop(crate::signal::stop_flag(), &cancel, &done)
    })
}

/// Sets `cancel_flag` once `runner_stop` is set, until the Job is `done`.
/// True only if the stop ended the Job, not a cancel the server sent first.
fn cancel_on_stop(runner_stop: &AtomicBool, cancel_flag: &AtomicBool, done: &AtomicBool) -> bool {
    loop {
        if done.load(Ordering::SeqCst) {
            return false;
        }
        if runner_stop.load(Ordering::SeqCst) {
            return !cancel_flag.swap(true, Ordering::SeqCst);
        }
        std::thread::sleep(STOP_POLL_INTERVAL);
    }
}

pub(super) fn housekeeping_cores(config: &UpConfig) -> Vec<usize> {
    config
        .cpu_layout
        .as_ref()
        .map_or_default(|l| l.housekeeping.clone())
}

#[cfg(test)]
pub(crate) mod tests {
    use std::collections::HashMap;
    use std::io::{ErrorKind, Read as _, Write as _};
    use std::net::{SocketAddr, TcpListener, TcpStream};
    use std::num::NonZeroU64;
    use std::sync::mpsc::{self, TryRecvError};
    use std::thread::JoinHandle;

    use super::*;
    use camino::{Utf8Path, Utf8PathBuf};

    use crate::deadline::timeout_message::time_named;
    use crate::local::local_execute;
    use crate::log::{Messages, discard};
    use crate::run::tests::pulled;
    use crate::units::mib_to_bytes;
    use crate::up::keep_alive::tests::{Heard, with_server};
    use bencher_json::{Cpu, Disk, JsonClaimedArtifacts, Memory};
    use tungstenite::{Message, WebSocket};

    use super::super::state_machine::{
        ChannelStateMachine, Effect, Input, Probe, build_terminal_message, test_claimed_job,
    };
    use super::super::{EffectResult, Host, drive, execute_effect};

    /// Construct a `JsonClaimedJob` for testing by building the JSON
    /// with the proper nested structure and deserializing.
    fn test_job(
        cpu: u32,
        memory_bytes: u64,
        disk_bytes: u64,
        timeout: u32,
        network: bool,
    ) -> JsonClaimedJob {
        test_job_with_options(
            cpu,
            memory_bytes,
            disk_bytes,
            timeout,
            network,
            None,
            None,
            None,
            None,
        )
    }

    #[expect(
        clippy::too_many_arguments,
        clippy::needless_pass_by_value,
        reason = "test helper with many config fields"
    )]
    fn test_job_with_options(
        cpu: u32,
        memory_bytes: u64,
        disk_bytes: u64,
        timeout: u32,
        network: bool,
        entrypoint: Option<Vec<String>>,
        cmd: Option<Vec<String>>,
        env: Option<HashMap<String, String>>,
        file_paths: Option<Vec<String>>,
    ) -> JsonClaimedJob {
        let json = serde_json::json!({
            "uuid": "550e8400-e29b-41d4-a716-446655440000",
            "spec": {
                "uuid": "00000000-0000-0000-0000-000000000001",
                "name": "test-spec",
                "slug": "test-spec",
                "os": "linux",
                "architecture": "x86_64",
                "cpu": cpu,
                "memory": memory_bytes,
                "disk": disk_bytes,
                "network": network,
                "created": "2025-01-01T00:00:00Z",
                "modified": "2025-01-01T00:00:00Z"
            },
            "config": {
                "registry": "https://registry.bencher.dev",
                "project": "11111111-2222-3333-4444-555555555555",
                "digest": "sha256:a665a45920422f9d417e4867efdc4fb8a04a1f3fff1fa07e998e86f7f7a27ae3",
                "entrypoint": entrypoint,
                "cmd": cmd,
                "env": env,
                "timeout": timeout,
                "file_paths": file_paths,
            },
            "oci_token": OCI_TOKEN,
            "timeout": timeout,
            "created": "2025-01-01T00:00:00Z"
        });
        serde_json::from_value(json).expect("Failed to construct test JsonClaimedJob")
    }

    const OCI_TOKEN: &str = "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJzdWIiOiIxMjM0NTY3ODkwIiwibmFtZSI6IkpvaG4gRG9lIiwiYWRtaW4iOnRydWV9.TJVA95OrM7E2cBab30RMHrHDcEfxjoYZgeFONFh7HgQ";

    // --- build_config_from_job ---

    pub(crate) fn test_up_config() -> UpConfig {
        UpConfig {
            host: url::Url::parse("https://api.bencher.dev").unwrap(),
            key: "bencher_runner_aB3xY9mN2pQ7rS4tU8vW1zK5jL0fGh"
                .parse()
                .unwrap(),
            runner: "test-runner".parse().unwrap(),
            poll_timeout_secs: 30,
            tuning: crate::TuningConfig::disabled(),
            cpu_layout: Some(crate::cpu::CpuLayout::with_core_count(4)),
            max_output_size: None,
            max_file_count: None,
            max_symlinks: None,
            sandbox_log_level: crate::SandboxLogLevel::default(),
            allow_no_sandbox: false,
            raid_pause: true,
            no_auto_update: false,
            update_channel: bencher_valid::UpdateChannel::default(),
            max_download_size: None,
            image_cache_size: None,
            state_dir: Utf8PathBuf::from(crate::jail::DEFAULT_STATE_DIR),
            jail_user: crate::jail::JailUser::default(),
        }
    }

    // Kills a calibration of a VM other than the one that had no baseline, whose baseline no
    // later run of that shape finds.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_calibration_boots_the_shape_that_had_no_baseline() {
        for artifacts in [false, true] {
            let shape = VmShape {
                vcpus: 3.try_into().unwrap(),
                memory: Memory::from_mib(3 * 1024).unwrap(),
                disk: Disk::from_mib(5 * 1024).unwrap(),
                network: true,
                artifacts,
                kernel_cmdline: "console=ttyS1".to_owned(),
                kernel: None,
            };

            let config = calibration_config(&test_up_config(), &shape).unwrap();

            assert_eq!(VmShape::of(&config).unwrap(), shape);
        }
    }

    #[test]
    fn uses_job_spec_vcpus() {
        let up_config = test_up_config();
        let job = test_job(4, mib_to_bytes(512), mib_to_bytes(1024), 300, false);
        let result = build_config_from_job(&up_config, &job).unwrap();
        assert_eq!(result.vcpus, Cpu::try_from(4).unwrap());
    }

    #[test]
    fn converts_memory_from_job() {
        let up_config = test_up_config();
        let job = test_job(1, mib_to_bytes(2048), mib_to_bytes(1024), 300, false);
        let result = build_config_from_job(&up_config, &job).unwrap();
        assert_eq!(result.memory, Memory::from_mib(2048).unwrap());
    }

    #[test]
    fn converts_disk_from_job() {
        let up_config = test_up_config();
        let job = test_job(1, mib_to_bytes(512), mib_to_bytes(10240), 300, false);
        let result = build_config_from_job(&up_config, &job).unwrap();
        assert_eq!(result.disk, Disk::from_mib(10240).unwrap());
    }

    #[test]
    fn memory_preserves_bytes() {
        let up_config = test_up_config();
        // 512 MiB + 1 byte - strong type preserves exact byte value
        let job = test_job(1, mib_to_bytes(512) + 1, mib_to_bytes(1024), 300, false);
        let result = build_config_from_job(&up_config, &job).unwrap();
        assert_eq!(result.memory.to_mib(), 513);
    }

    #[test]
    fn timeout_converts_u32_to_u64() {
        let up_config = test_up_config();
        let job = test_job(1, mib_to_bytes(512), mib_to_bytes(1024), 600, false);
        let result = build_config_from_job(&up_config, &job).unwrap();
        assert_eq!(result.timeout_secs, 600);
    }

    #[test]
    fn builds_oci_image_url() {
        let up_config = test_up_config();
        let job = test_job(1, mib_to_bytes(512), mib_to_bytes(1024), 300, false);
        let result = build_config_from_job(&up_config, &job).unwrap();
        assert_eq!(
            result.oci_image,
            "registry.bencher.dev/11111111-2222-3333-4444-555555555555@sha256:a665a45920422f9d417e4867efdc4fb8a04a1f3fff1fa07e998e86f7f7a27ae3"
        );
    }

    #[test]
    fn builds_oci_image_url_http_scheme() {
        let up_config = test_up_config();
        let json = serde_json::json!({
            "uuid": "550e8400-e29b-41d4-a716-446655440000",
            "spec": {
                "uuid": "00000000-0000-0000-0000-000000000001",
                "name": "test-spec",
                "slug": "test-spec",
                "os": "linux",
                "architecture": "x86_64",
                "cpu": 1,
                "memory": mib_to_bytes(512),
                "disk": mib_to_bytes(1024),
                "network": false,
                "created": "2025-01-01T00:00:00Z",
                "modified": "2025-01-01T00:00:00Z"
            },
            "config": {
                "registry": "http://localhost:6610",
                "project": "11111111-2222-3333-4444-555555555555",
                "digest": "sha256:a665a45920422f9d417e4867efdc4fb8a04a1f3fff1fa07e998e86f7f7a27ae3",
                "timeout": 300,
            },
            "oci_token": "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJzdWIiOiIxMjM0NTY3ODkwIiwibmFtZSI6IkpvaG4gRG9lIiwiYWRtaW4iOnRydWV9.TJVA95OrM7E2cBab30RMHrHDcEfxjoYZgeFONFh7HgQ",
            "timeout": 300,
            "created": "2025-01-01T00:00:00Z"
        });
        let job: JsonClaimedJob =
            serde_json::from_value(json).expect("Failed to construct test JsonClaimedJob");
        let result = build_config_from_job(&up_config, &job).unwrap();
        assert_eq!(
            result.oci_image,
            "localhost:6610/11111111-2222-3333-4444-555555555555@sha256:a665a45920422f9d417e4867efdc4fb8a04a1f3fff1fa07e998e86f7f7a27ae3"
        );
    }

    #[test]
    fn oci_token_passed_through() {
        let up_config = test_up_config();
        let job = test_job(1, mib_to_bytes(512), mib_to_bytes(1024), 300, false);
        let result = build_config_from_job(&up_config, &job).unwrap();
        assert!(
            result.token.is_some(),
            "OCI token should be passed to config"
        );
    }

    #[test]
    fn network_enabled() {
        let up_config = test_up_config();
        let job = test_job(1, mib_to_bytes(512), mib_to_bytes(1024), 300, true);
        let result = build_config_from_job(&up_config, &job).unwrap();
        assert!(result.network);
    }

    #[test]
    fn network_disabled() {
        let up_config = test_up_config();
        let job = test_job(1, mib_to_bytes(512), mib_to_bytes(1024), 300, false);
        let result = build_config_from_job(&up_config, &job).unwrap();
        assert!(!result.network);
    }

    #[test]
    fn entrypoint_and_cmd() {
        let up_config = test_up_config();
        let job = test_job_with_options(
            1,
            mib_to_bytes(512),
            mib_to_bytes(1024),
            300,
            false,
            Some(vec!["/bin/sh".to_owned()]),
            Some(vec!["-c".to_owned(), "cargo bench".to_owned()]),
            None,
            None,
        );
        let result = build_config_from_job(&up_config, &job).unwrap();
        assert_eq!(result.entrypoint.unwrap(), vec!["/bin/sh"]);
        assert_eq!(result.cmd.unwrap(), vec!["-c", "cargo bench"]);
    }

    #[test]
    fn env_vars() {
        let up_config = test_up_config();
        let mut env = HashMap::new();
        env.insert("RUST_LOG".to_owned(), "debug".to_owned());
        env.insert("CI".to_owned(), "true".to_owned());

        let job = test_job_with_options(
            1,
            mib_to_bytes(512),
            mib_to_bytes(1024),
            300,
            false,
            None,
            None,
            Some(env.clone()),
            None,
        );
        let result = build_config_from_job(&up_config, &job).unwrap();
        let result_env = result.env.unwrap();
        assert_eq!(&result_env["RUST_LOG"], "debug");
        assert_eq!(&result_env["CI"], "true");
    }

    #[test]
    fn file_paths_passed_through() {
        let up_config = test_up_config();
        let job = test_job_with_options(
            1,
            mib_to_bytes(512),
            mib_to_bytes(1024),
            300,
            false,
            None,
            None,
            None,
            Some(vec!["/tmp/results.json".to_owned()]),
        );
        let result = build_config_from_job(&up_config, &job).unwrap();
        assert_eq!(
            result.file_paths.as_deref(),
            Some([Utf8PathBuf::from("/tmp/results.json")].as_slice())
        );
    }

    #[test]
    fn multiple_file_paths_passed_through() {
        let up_config = test_up_config();
        let job = test_job_with_options(
            1,
            mib_to_bytes(512),
            mib_to_bytes(1024),
            300,
            false,
            None,
            None,
            None,
            Some(vec![
                "/tmp/results.json".to_owned(),
                "/tmp/metrics.csv".to_owned(),
            ]),
        );
        let result = build_config_from_job(&up_config, &job).unwrap();
        let paths = result.file_paths.unwrap();
        assert_eq!(paths.len(), 2);
        assert_eq!(paths[0], Utf8PathBuf::from("/tmp/results.json"));
        assert_eq!(paths[1], Utf8PathBuf::from("/tmp/metrics.csv"));
    }

    #[test]
    fn all_options() {
        let up_config = test_up_config();
        let mut env = HashMap::new();
        env.insert("KEY".to_owned(), "value".to_owned());

        let job = test_job_with_options(
            8,
            mib_to_bytes(4096),
            mib_to_bytes(20480),
            900,
            true,
            Some(vec!["/bin/bash".to_owned()]),
            Some(vec!["-c".to_owned(), "make bench".to_owned()]),
            Some(env),
            Some(vec!["/output/bench.txt".to_owned()]),
        );
        let result = build_config_from_job(&up_config, &job).unwrap();
        assert_eq!(result.vcpus, Cpu::try_from(8).unwrap());
        assert_eq!(result.memory, Memory::from_mib(4096).unwrap());
        assert_eq!(result.disk, Disk::from_mib(20480).unwrap());
        assert_eq!(result.timeout_secs, 900);
        assert!(result.network);
        assert!(result.entrypoint.is_some());
        assert!(result.cmd.is_some());
        assert!(result.env.is_some());
        assert!(result.token.is_some());
        assert_eq!(
            result.file_paths.as_deref(),
            Some([Utf8PathBuf::from("/output/bench.txt")].as_slice())
        );
    }

    #[test]
    fn state_dir_passed_through() {
        // A job that builds its jail outside the daemon's swept state directory
        // leaks a chroot on every unclean exit.
        let mut up_config = test_up_config();
        up_config.state_dir = Utf8PathBuf::from("/mnt/fast/runner-state");
        let job = test_job(1, mib_to_bytes(512), mib_to_bytes(1024), 300, false);

        let result = build_config_from_job(&up_config, &job).unwrap();

        assert_eq!(
            result.state_dir,
            Utf8PathBuf::from("/mnt/fast/runner-state")
        );
    }

    #[test]
    fn state_dir_defaults_when_the_daemon_uses_the_default() {
        let up_config = test_up_config();
        let job = test_job(1, mib_to_bytes(512), mib_to_bytes(1024), 300, false);

        let result = build_config_from_job(&up_config, &job).unwrap();

        assert_eq!(result.state_dir, crate::jail::DEFAULT_STATE_DIR);
    }

    #[test]
    fn jail_user_passed_through() {
        // Without the override, the VMM can share a uid with a local account
        // that can signal it.
        let mut up_config = test_up_config();
        up_config.jail_user = crate::jail::JailUser::new(4242, 4243).unwrap();
        let job = test_job(1, mib_to_bytes(512), mib_to_bytes(1024), 300, false);

        let result = build_config_from_job(&up_config, &job).unwrap();

        assert_eq!(result.jail_user.uid(), 4242);
        assert_eq!(result.jail_user.gid(), 4243);
    }

    #[test]
    fn cpu_layout_passed_through() {
        let up_config = test_up_config();
        let job = test_job(4, mib_to_bytes(512), mib_to_bytes(1024), 300, false);
        let result = build_config_from_job(&up_config, &job).unwrap();
        // CPU layout should be passed through from up config
        assert!(result.cpu_layout.is_some());
        let layout = result.cpu_layout.unwrap();
        assert_eq!(layout.housekeeping, vec![0]);
        assert_eq!(layout.benchmark, vec![1, 2, 3]);
    }

    #[test]
    fn cpu_layout_not_passed_when_no_isolation() {
        let mut up_config = test_up_config();
        // Single core - no isolation possible
        up_config.cpu_layout = Some(crate::cpu::CpuLayout::with_core_count(1));
        let job = test_job(1, mib_to_bytes(512), mib_to_bytes(1024), 300, false);
        let result = build_config_from_job(&up_config, &job).unwrap();
        // CPU layout should not be passed through when no isolation is possible
        assert!(result.cpu_layout.is_none());
    }

    // --- check_sandbox_allowed ---

    #[test]
    fn sandbox_firecracker_always_allowed() {
        check_sandbox_allowed(Some(bencher_json::Sandbox::Firecracker), false).unwrap();
        check_sandbox_allowed(Some(bencher_json::Sandbox::Firecracker), true).unwrap();
    }

    #[test]
    fn sandbox_none_rejected_without_flag() {
        check_sandbox_allowed(None, false).unwrap_err();
    }

    #[test]
    fn sandbox_none_allowed_with_flag() {
        check_sandbox_allowed(None, true).unwrap();
    }

    // --- Run::finish ---

    #[test]
    fn a_failure_without_a_cancel_ends_the_job_failed() {
        // Prevents the cancel check passing every Job, which reports a Job
        // that failed on its own as canceled.
        let run = Run::failed("Benchmark exited with non-zero exit code: 1".to_owned());

        let outcome = run.finish(false);

        assert!(
            matches!(&outcome, JobFinishResult::Failed { error, .. } if error.ends_with("exit code: 1")),
            "a Job no one canceled ends with its own failure, got: {outcome:?}"
        );
    }

    #[test]
    fn a_cancel_that_ends_the_run_ends_the_job_canceled() {
        // Prevents the error a server cancel leaves in result collection
        // outranking the cancel, which reports a canceled Job as failed.
        let run = Run::failed(
            RunnerError::from(ExecutionError::Canceled("job was canceled".to_owned())).to_string(),
        );

        let outcome = run.finish(true);

        assert!(
            matches!(outcome, JobFinishResult::Canceled),
            "a Job the server canceled ends canceled, got: {outcome:?}"
        );
    }

    // --- run_once ---

    #[test]
    fn a_non_zero_exit_fails_the_job_without_allow_failure() {
        // Kills a non-zero exit reported as completed, which gives the server
        // a Job to keep that the user asked to fail.
        let run = run_once(
            &discard(),
            false,
            JobDeadline::start(Duration::from_mins(1)),
            &AtomicBool::new(false),
            |_deadline| Ok(exit_output(3)),
        );

        let outcome = run.finish(false);
        assert!(
            matches!(&outcome, JobFinishResult::Failed { error, results, error_code: None } if error.ends_with("exit code: 3") && results.len() == 1),
            "the run's failure and its result are kept: {outcome:?}"
        );
    }

    #[test]
    fn a_non_zero_exit_completes_the_job_under_allow_failure() {
        // Kills allow_failure ignored for a non-zero exit, which fails a Job
        // whose user allowed the benchmark to fail.
        let run = run_once(
            &discard(),
            true,
            JobDeadline::start(Duration::from_mins(1)),
            &AtomicBool::new(false),
            |_deadline| Ok(exit_output(3)),
        );

        let outcome = run.finish(false);
        assert!(
            matches!(&outcome, JobFinishResult::Completed { exit_code: 3, results } if results.len() == 1),
            "the run completes with its exit code: {outcome:?}"
        );
    }

    #[test]
    fn no_run_starts_once_the_jobs_timeout_has_run_out() {
        // Prevents a VM booting with no time left, after the server's limit.
        let mut started = false;

        let run = run_once(
            &discard(),
            true,
            JobDeadline::start(Duration::ZERO),
            &AtomicBool::new(false),
            |_deadline| {
                started = true;
                Ok(iteration_output())
            },
        );

        assert!(!started, "the run had no time to start");
        let outcome = run.finish(false);
        assert!(
            matches!(&outcome, JobFinishResult::Failed { error, results, error_code: Some(JobErrorCode::JobTimeout) } if error.contains("timed out") && results.is_empty()),
            "a Job out of time ends failed: {outcome:?}"
        );
    }

    #[test]
    fn no_run_starts_once_the_server_has_canceled() {
        // Kills a run started for a cancel that landed after the pull, which
        // spawns the benchmark of a Job the server has ended.
        let mut started = false;

        let run = run_once(
            &discard(),
            false,
            JobDeadline::start(Duration::from_mins(1)),
            &AtomicBool::new(true),
            |_deadline| {
                started = true;
                Ok(iteration_output())
            },
        );

        assert!(!started, "the canceled Job never runs");
        assert!(matches!(run.finish(true), JobFinishResult::Canceled));
    }

    #[test]
    fn running_out_of_time_ends_the_job_whatever_allow_failure_says() {
        // Prevents allow_failure skipping a timeout, which reports a Job that
        // ran out of time as completed.

        // The error on a machine too slow to start the run in time.
        let mut expected = "no time was left for its run";
        let run = run_once(
            &discard(),
            true,
            JobDeadline::start(Duration::from_millis(250)),
            &AtomicBool::new(false),
            |deadline| {
                expected = "the guest was still running";
                spend(deadline);
                Err(ExecutionError::Timeout(expected.to_owned()).into())
            },
        );

        let outcome = run.finish(false);
        assert!(
            matches!(&outcome, JobFinishResult::Failed { error, error_code: Some(JobErrorCode::JobTimeout), .. } if error.contains(expected)),
            "the run's own error is kept: {outcome:?}"
        );
    }

    #[test]
    fn a_run_tells_the_server_that_its_time_ran_out() {
        // Kills a run that ends at the Job's timeout and that the server cannot tell from any other
        // failure, on the host, before its VM boots, and in its VM, and the code on a run that had
        // time left.
        let late = Some(JobErrorCode::JobTimeout);
        let late_message = || "late".to_owned();
        for (error, expected) in [
            (ExecutionError::Timeout(late_message()).into(), late),
            #[cfg(target_os = "linux")]
            (FirecrackerError::NoTimeToBoot(late_message()).into(), late),
            #[cfg(target_os = "linux")]
            (FirecrackerError::Timeout(late_message()).into(), late),
            #[cfg(target_os = "linux")]
            (FirecrackerError::Cancelled.into(), None),
            (ExecutionError::Canceled("stop".to_owned()).into(), None),
            (
                RunnerError::from(OciError::LayerExtraction("not an archive".to_owned())),
                None,
            ),
        ] {
            let named = format!("{error}");
            let run = run_once(
                &discard(),
                false,
                JobDeadline::start(Duration::from_mins(1)),
                &AtomicBool::new(false),
                |_deadline| Err(error),
            );

            let (message, _) =
                build_terminal_message(bencher_json::JobUuid::new(), run.finish(false));
            assert!(
                matches!(
                    &message,
                    RunnerMessage::Failed { error, error_code, .. }
                        if *error_code == expected && *error == named
                ),
                "{named}: {message:?}"
            );
        }
    }

    #[test]
    fn allow_failure_still_skips_a_failure_with_time_left() {
        // Prevents the timeout check swallowing allow_failure for every failure.
        let run = run_once(
            &discard(),
            true,
            JobDeadline::start(Duration::from_mins(1)),
            &AtomicBool::new(false),
            |_deadline| Err(OciError::LayerExtraction("not an archive".to_owned()).into()),
        );

        let outcome = run.finish(false);
        assert!(
            matches!(&outcome, JobFinishResult::Completed { results, .. } if results.is_empty()),
            "a failure with time left is skipped, got: {outcome:?}"
        );
    }

    // --- the runner's stop ---

    #[test]
    fn a_runner_stop_cancels_the_running_job() {
        // Prevents a stop that leaves the Job running, so the service
        // manager's stop timeout kills the runner and strands the VMM.
        let runner_stop = AtomicBool::new(false);
        let cancel_flag = AtomicBool::new(false);

        let stopped = std::thread::scope(|scope| {
            scope.spawn(|| {
                std::thread::sleep(STOP_POLL_INTERVAL * 2);
                runner_stop.store(true, Ordering::SeqCst);
            });
            cancel_on_stop(&runner_stop, &cancel_flag, &AtomicBool::new(false))
        });

        assert!(
            cancel_flag.load(Ordering::SeqCst),
            "the stop cancels the Job"
        );
        assert!(stopped, "the stop is why the Job ended");
    }

    #[test]
    fn a_cancel_the_server_sent_first_stays_a_cancel() {
        // Prevents the stop claiming a Job the server already canceled, which
        // reports it failed.
        let stopped = cancel_on_stop(
            &AtomicBool::new(true),
            &AtomicBool::new(true),
            &AtomicBool::new(false),
        );

        assert!(!stopped, "the server's cancel came first");
    }

    #[test]
    fn a_stop_once_the_job_is_done_leaves_its_outcome() {
        // Prevents a stop after the run throwing away a Job that finished.
        let cancel_flag = AtomicBool::new(false);

        let stopped = cancel_on_stop(&AtomicBool::new(true), &cancel_flag, &AtomicBool::new(true));

        assert!(
            !stopped && !cancel_flag.load(Ordering::SeqCst),
            "the Job ended on its own"
        );
    }

    #[test]
    fn a_job_the_runner_stopped_fails_with_why() {
        // Prevents a stopped Job reporting the cancel its teardown left, or
        // losing the result of its run.
        let run = Run {
            output: Some(iteration_output()),
            failure: Some(
                RunnerError::from(ExecutionError::Canceled("job was canceled".to_owned()))
                    .to_string(),
            ),
            error_code: None,
        };

        let outcome = run.stopped();

        let JobFinishResult::Failed { error, results, .. } = outcome else {
            panic!("a stopped Job ends failed, got: {outcome:?}");
        };
        assert_eq!(error, "the runner stopped", "the user sees why");
        assert_eq!(results.len(), 1, "the run's result is kept");
    }

    fn iteration_output() -> JsonIterationOutput {
        exit_output(0)
    }

    fn exit_output(exit_code: i32) -> JsonIterationOutput {
        JsonIterationOutput {
            exit_code,
            stdout: Some("ran".to_owned()),
            stderr: None,
            output: None,
            failed_artifacts: None,
            counters: None,
        }
    }

    /// Stands in for a run that lasts until the Job is out of time.
    fn spend(deadline: JobDeadline) {
        while !deadline.remaining().is_zero() {
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    // --- build_config_from_job: build_time / file_size ---

    #[test]
    fn build_time_passed_through() {
        let up_config = test_up_config();
        let json = serde_json::json!({
            "uuid": "550e8400-e29b-41d4-a716-446655440000",
            "spec": {
                "uuid": "00000000-0000-0000-0000-000000000001",
                "name": "test-spec", "slug": "test-spec",
                "os": "linux", "architecture": "x86_64",
                "cpu": 1, "memory": mib_to_bytes(512), "disk": mib_to_bytes(1024),
                "network": false,
                "created": "2025-01-01T00:00:00Z", "modified": "2025-01-01T00:00:00Z"
            },
            "config": {
                "registry": "https://registry.bencher.dev",
                "project": "11111111-2222-3333-4444-555555555555",
                "digest": "sha256:a665a45920422f9d417e4867efdc4fb8a04a1f3fff1fa07e998e86f7f7a27ae3",
                "timeout": 300,
                "build_time": true,
            },
            "oci_token": "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJzdWIiOiIxMjM0NTY3ODkwIiwibmFtZSI6IkpvaG4gRG9lIiwiYWRtaW4iOnRydWV9.TJVA95OrM7E2cBab30RMHrHDcEfxjoYZgeFONFh7HgQ",
            "timeout": 300,
            "created": "2025-01-01T00:00:00Z"
        });
        let job: JsonClaimedJob = serde_json::from_value(json).unwrap();
        let result = build_config_from_job(&up_config, &job).unwrap();
        assert!(result.build_time);
    }

    #[test]
    fn file_size_passed_through() {
        let up_config = test_up_config();
        let json = serde_json::json!({
            "uuid": "550e8400-e29b-41d4-a716-446655440000",
            "spec": {
                "uuid": "00000000-0000-0000-0000-000000000001",
                "name": "test-spec", "slug": "test-spec",
                "os": "linux", "architecture": "x86_64",
                "cpu": 1, "memory": mib_to_bytes(512), "disk": mib_to_bytes(1024),
                "network": false,
                "created": "2025-01-01T00:00:00Z", "modified": "2025-01-01T00:00:00Z"
            },
            "config": {
                "registry": "https://registry.bencher.dev",
                "project": "11111111-2222-3333-4444-555555555555",
                "digest": "sha256:a665a45920422f9d417e4867efdc4fb8a04a1f3fff1fa07e998e86f7f7a27ae3",
                "timeout": 300,
                "file_size": true,
            },
            "oci_token": "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJzdWIiOiIxMjM0NTY3ODkwIiwibmFtZSI6IkpvaG4gRG9lIiwiYWRtaW4iOnRydWV9.TJVA95OrM7E2cBab30RMHrHDcEfxjoYZgeFONFh7HgQ",
            "timeout": 300,
            "created": "2025-01-01T00:00:00Z"
        });
        let job: JsonClaimedJob = serde_json::from_value(json).unwrap();
        let result = build_config_from_job(&up_config, &job).unwrap();
        assert!(result.file_size);
    }

    // Kills a runner that waits for a job that asks for its counts before it takes a shape's first
    // baseline, one that forgets the shape of such a job that ends before it has any, and one that
    // calibrates for a job with no VM, or for the profile's, whose VM is never counted.
    #[cfg(target_os = "linux")]
    #[test]
    fn every_sandboxed_job_notes_its_shape_at_its_start() {
        use crate::counter::{Lack, tests::digested};

        let dir = tempfile::tempdir().unwrap();
        let up_config = UpConfig {
            state_dir: Utf8PathBuf::try_from(dir.path().to_path_buf()).unwrap(),
            ..test_up_config()
        };
        let sandbox = Some(bencher_json::Sandbox::Firecracker);
        for (sandbox, profile, take_profile, noted) in [
            (sandbox, false, None, true),
            (sandbox, true, None, true),
            (sandbox, false, Some(true), false),
            (None, false, None, false),
        ] {
            let mut job = test_job(2, mib_to_bytes(512), mib_to_bytes(1024), 300, false);
            job.spec.sandbox = sandbox;
            job.config.profile = Some(profile);
            job.take_profile = take_profile;
            let config = build_config_from_job(&up_config, &job).unwrap();
            let mut host = crate::jail::HostPreparation::new();
            digested(host.counting());

            // Canceled, so the job ends before it pulls its image.
            let (run, _artifacts) = run_job(
                &discard(),
                &job,
                &config,
                &mut host,
                JobDeadline::start(Duration::from_secs(300)),
                &AtomicBool::new(true),
            );

            assert!(run.output.is_none());
            let shape = noted.then(|| (VmShape::of(&config).unwrap(), Lack::Baseline));
            assert_eq!(
                host.counting().next_uncalibrated(),
                shape,
                "sandbox: {sandbox:?}, profile: {profile}, take_profile: {take_profile:?}"
            );
        }
    }

    // Kills a job whose flag never reaches its run, and one that is counted though it never asked.
    #[test]
    fn a_run_is_counted_only_if_its_job_asks() {
        let mut job = test_job(1, mib_to_bytes(512), mib_to_bytes(1024), 300, false);
        for (profile, counters) in [
            (None, GuestCounters::Off),
            (Some(false), GuestCounters::Off),
            (Some(true), GuestCounters::On),
        ] {
            job.config.profile = profile;
            let config = build_config_from_job(&test_up_config(), &job).unwrap();
            assert_eq!(config.counters, counters, "{profile:?}");
        }
    }

    #[test]
    fn build_time_default_false() {
        let up_config = test_up_config();
        let job = test_job(1, mib_to_bytes(512), mib_to_bytes(1024), 300, false);
        let result = build_config_from_job(&up_config, &job).unwrap();
        assert!(!result.build_time);
    }

    #[test]
    fn file_size_default_false() {
        let up_config = test_up_config();
        let job = test_job(1, mib_to_bytes(512), mib_to_bytes(1024), 300, false);
        let result = build_config_from_job(&up_config, &job).unwrap();
        assert!(!result.file_size);
    }

    // --- build_benchmark_name ---

    #[test]
    fn build_benchmark_name_joins_the_entrypoint_and_cmd() {
        let job = command_job(Some(&["/usr/bin/env"]), Some(&["make"]));
        assert_eq!(
            build_benchmark_name(&job).unwrap().as_ref(),
            "/usr/bin/env make"
        );
    }

    #[test]
    fn build_benchmark_name_is_the_cmd_without_an_entrypoint() {
        let job = command_job(None, Some(&["make"]));
        assert_eq!(build_benchmark_name(&job).unwrap().as_ref(), "make");
    }

    #[test]
    fn build_benchmark_name_falls_back_to_the_image() {
        const IMAGE: &str = "alpine:3.18";
        // A lone empty argument joins to an empty name, as no command does.
        for cmd in [None, Some(&[""][..])] {
            let mut job = command_job(None, cmd);
            job.config.image = Some(IMAGE.parse().unwrap());
            assert_eq!(
                build_benchmark_name(&job).unwrap().as_ref(),
                IMAGE,
                "{cmd:?}"
            );
        }
        // A command too long to name is an error, not a fallback.
        let long = "a".repeat(bencher_json::BenchmarkName::MAX_LEN - "make".len());
        let mut job = command_job(None, Some(&["make", long.as_str()]));
        job.config.image = Some(IMAGE.parse().unwrap());
        build_benchmark_name(&job).unwrap_err();
    }

    fn command_job(entrypoint: Option<&[&str]>, cmd: Option<&[&str]>) -> JsonClaimedJob {
        let to_owned = |args: &[&str]| args.iter().map(|&arg| arg.to_owned()).collect();
        test_job_with_options(
            1,
            mib_to_bytes(512),
            mib_to_bytes(1024),
            300,
            false,
            entrypoint.map(to_owned),
            cmd.map(to_owned),
            None,
            None,
        )
    }

    // --- output_to_iteration ---

    fn default_benchmark_name() -> bencher_json::BenchmarkName {
        "benchmark".parse().unwrap()
    }

    fn test_output(stdout: &str, output_files: Option<Vec<(&str, &[u8])>>) -> crate::RunOutput {
        crate::RunOutput {
            exit_code: 0,
            stdout: stdout.to_owned(),
            stderr: "some stderr".to_owned(),
            output_files: output_files.map(|files| {
                files
                    .into_iter()
                    .map(|(k, v)| (Utf8PathBuf::from(k), v.to_vec()))
                    .collect()
            }),
            duration: Duration::ZERO,
            artifacts: Vec::new(),
            counters: None,
        }
    }

    #[test]
    fn output_no_metrics_no_files() {
        let output = test_output("hello stdout", None);
        let result = output_to_iteration(&discard(), output, false, false, None, BmfVersion::V0);
        assert_eq!(result.exit_code, 0);
        assert_eq!(result.stdout.as_deref(), Some("hello stdout"));
        assert_eq!(result.stderr.as_deref(), Some("some stderr"));
        assert!(result.output.is_none());
    }

    #[test]
    fn output_no_metrics_with_files() {
        let output = test_output("hello", Some(vec![("/tmp/out.json", b"{\"data\":1}")]));
        let result = output_to_iteration(&discard(), output, false, false, None, BmfVersion::V0);
        assert_eq!(result.stdout.as_deref(), Some("hello"));
        let files = result.output.unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(
            &files[Utf8PathBuf::from("/tmp/out.json").as_path()],
            "{\"data\":1}"
        );
    }

    #[test]
    fn output_build_time_only_no_files() {
        let name = default_benchmark_name();
        let output = crate::RunOutput {
            duration: Duration::from_millis(3140),
            ..test_output("hello", None)
        };
        let result =
            output_to_iteration(&discard(), output, true, false, Some(&name), BmfVersion::V0);
        assert_eq!(result.stdout.as_deref(), Some("hello"));
        let files = result.output.unwrap();
        assert_eq!(files.len(), 1);
        let bmf_json = files.values().next().unwrap();
        let parsed: serde_json::Value = serde_json::from_str(bmf_json).unwrap();
        let benchmark = parsed.get("benchmark").unwrap();
        let build_time = benchmark.get("build-time").unwrap();
        let value = build_time.get("value").unwrap().as_f64().unwrap();
        #[expect(
            clippy::approx_constant,
            reason = "testing a specific rounded value, not pi"
        )]
        let expected = 3.14;
        assert!((value - expected).abs() < 0.01);
    }

    #[test]
    fn output_build_time_replaces_file_contents() {
        let name = default_benchmark_name();
        let output = crate::RunOutput {
            duration: Duration::from_secs(1),
            ..test_output("hello", Some(vec![("/tmp/out.json", b"file data")]))
        };
        let result =
            output_to_iteration(&discard(), output, true, false, Some(&name), BmfVersion::V0);
        assert_eq!(result.stdout.as_deref(), Some("hello"));
        let files = result.output.unwrap();
        assert!(files.values().any(|v| v.contains("build-time")));
        assert!(!files.values().any(|v| v.contains("file data")));
    }

    #[test]
    fn output_file_size_with_files() {
        let output = test_output("hello", Some(vec![("/tmp/out.bin", &[0u8; 1024])]));
        let result = output_to_iteration(&discard(), output, false, true, None, BmfVersion::V0);
        assert_eq!(result.stdout.as_deref(), Some("hello"));
        let files = result.output.unwrap();
        let bmf_json = files.values().next().unwrap();
        let parsed: serde_json::Value = serde_json::from_str(bmf_json).unwrap();
        let file_entry = parsed.get("out.bin").unwrap();
        let file_size = file_entry.get("file-size").unwrap();
        let value = file_size.get("value").unwrap().as_f64().unwrap();
        assert!((value - 1024.0).abs() < f64::EPSILON);
    }

    #[test]
    fn output_file_size_of_a_shared_basename_is_the_last_declared_file() {
        // Each name is declared twice, the last 1 byte longer and sorting first, so a
        // sorted order picks the first for every name and a hash map's for about half.
        let names: Vec<String> = (0..32).map(|n| format!("{n}.bin")).collect();
        let first: Vec<String> = names.iter().map(|name| format!("/z/{name}")).collect();
        let last: Vec<String> = names.iter().map(|name| format!("/a/{name}")).collect();
        let files = first
            .iter()
            .map(|path| (path.as_str(), b"x".as_slice()))
            .chain(last.iter().map(|path| (path.as_str(), b"xx".as_slice())))
            .collect();
        let result = output_to_iteration(
            &discard(),
            test_output("hello", Some(files)),
            false,
            true,
            None,
            BmfVersion::V0,
        );
        let files = result.output.unwrap();
        let bmf_json = files.values().next().unwrap();
        let parsed: serde_json::Value = serde_json::from_str(bmf_json).unwrap();
        let sizes: BTreeMap<String, Option<f64>> = parsed
            .as_object()
            .unwrap()
            .iter()
            .map(|(name, measures)| {
                let size = measures
                    .get("file-size")
                    .and_then(|metric| metric.get("value"))
                    .and_then(serde_json::Value::as_f64);
                (name.clone(), size)
            })
            .collect();
        let expected: BTreeMap<String, Option<f64>> =
            names.into_iter().map(|name| (name, Some(2.0))).collect();
        assert_eq!(sizes, expected);
    }

    #[test]
    fn output_file_size_no_files() {
        let output = test_output("hello", None);
        let result = output_to_iteration(&discard(), output, false, true, None, BmfVersion::V0);
        assert_eq!(result.stdout.as_deref(), Some("hello"));
        assert!(result.output.is_none());
    }

    #[test]
    fn output_build_time_and_file_size() {
        let name: bencher_json::BenchmarkName = "-c cargo bench".parse().unwrap();
        let output = crate::RunOutput {
            duration: Duration::from_millis(2500),
            ..test_output("hello", Some(vec![("/tmp/result.bin", &[0u8; 512])]))
        };
        let result =
            output_to_iteration(&discard(), output, true, true, Some(&name), BmfVersion::V0);
        assert_eq!(result.stdout.as_deref(), Some("hello"));
        let files = result.output.unwrap();
        let bmf_json = files.values().next().unwrap();
        let parsed: serde_json::Value = serde_json::from_str(bmf_json).unwrap();
        assert!(
            parsed
                .get("-c cargo bench")
                .unwrap()
                .get("build-time")
                .is_some()
        );
        assert!(parsed.get("result.bin").unwrap().get("file-size").is_some());
    }

    #[test]
    fn output_build_time_wins_over_a_file_of_the_same_name() {
        let name: bencher_json::BenchmarkName = "make".parse().unwrap();
        let output = crate::RunOutput {
            duration: Duration::from_secs(2),
            ..test_output("hello", Some(vec![("/out/make", b"binary")]))
        };
        let result =
            output_to_iteration(&discard(), output, true, true, Some(&name), BmfVersion::V0);
        let files = result.output.unwrap();
        let bmf_json = files.values().next().unwrap();
        let parsed: serde_json::Value = serde_json::from_str(bmf_json).unwrap();
        let measures: Vec<&str> = parsed
            .get("make")
            .unwrap()
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(measures, ["build-time"]);
    }

    #[test]
    fn output_build_time_and_file_size_at_version_1() {
        // Kills a version 1 Job's build time or file size written at version 0,
        // which the server refuses.
        let name: bencher_json::BenchmarkName = "-c cargo bench".parse().unwrap();
        let output = crate::RunOutput {
            duration: Duration::from_millis(2500),
            ..test_output("hello", Some(vec![("/tmp/result.bin", &[0u8; 512])]))
        };
        let result =
            output_to_iteration(&discard(), output, true, true, Some(&name), BmfVersion::V1);
        let files = result.output.unwrap();
        let bmf_json = files.values().next().unwrap();
        let parsed: serde_json::Value = serde_json::from_str(bmf_json).unwrap();
        assert_eq!(
            parsed,
            serde_json::json!({
                "-c cargo bench": [{ "measures": { "build-time": { "value": 2.5 } } }],
                "result.bin": [{ "measures": { "file-size": { "value": 512.0 } } }],
            })
        );
    }

    #[test]
    fn output_build_time_and_file_size_no_files() {
        let name = default_benchmark_name();
        let output = crate::RunOutput {
            duration: Duration::from_secs(5),
            ..test_output("hello", None)
        };
        let result =
            output_to_iteration(&discard(), output, true, true, Some(&name), BmfVersion::V0);
        assert_eq!(result.stdout.as_deref(), Some("hello"));
        let files = result.output.unwrap();
        let bmf_json = files.values().next().unwrap();
        let parsed: serde_json::Value = serde_json::from_str(bmf_json).unwrap();
        assert!(parsed.get("benchmark").unwrap().get("build-time").is_some());
    }

    #[test]
    fn output_preserves_exit_code() {
        let name = default_benchmark_name();
        let output = crate::RunOutput {
            exit_code: 42,
            duration: Duration::from_secs(1),
            ..test_output("hello", None)
        };
        let result =
            output_to_iteration(&discard(), output, true, true, Some(&name), BmfVersion::V0);
        assert_eq!(result.exit_code, 42);
    }

    #[test]
    fn a_failed_command_reports_no_build_time() {
        // Kills a build time for a command that exited non-zero, which under
        // allow_failure lands in the series as the time the command took to
        // fail, handing on the files a build time Job replaces, and no metrics
        // map at all, which has the server parse the stdout and fail the Job.
        let name = default_benchmark_name();
        let output = crate::RunOutput {
            exit_code: 1,
            duration: Duration::from_secs(1),
            ..test_output("hello", Some(vec![("/tmp/out.json", b"file data")]))
        };
        let result =
            output_to_iteration(&discard(), output, true, false, Some(&name), BmfVersion::V0);
        assert_eq!(result.exit_code, 1);
        assert_eq!(result.output, Some(BTreeMap::new()));
    }

    #[test]
    fn output_preserves_stderr() {
        let name = default_benchmark_name();
        let output = crate::RunOutput {
            duration: Duration::from_secs(1),
            ..test_output("hello", None)
        };
        let result =
            output_to_iteration(&discard(), output, true, false, Some(&name), BmfVersion::V0);
        assert_eq!(result.stderr.as_deref(), Some("some stderr"));
    }

    #[test]
    fn output_build_time_uses_command_name() {
        let name: bencher_json::BenchmarkName = "/bin/sh -c cargo build".parse().unwrap();
        let output = crate::RunOutput {
            duration: Duration::from_millis(1500),
            ..test_output("hello", None)
        };
        let result =
            output_to_iteration(&discard(), output, true, false, Some(&name), BmfVersion::V0);
        let files = result.output.unwrap();
        let bmf_json = files.values().next().unwrap();
        let parsed: serde_json::Value = serde_json::from_str(bmf_json).unwrap();
        assert!(parsed.get("/bin/sh -c cargo build").is_some());
        assert!(parsed.get("benchmark").is_none());
    }

    #[test]
    fn output_build_time_entrypoint_and_cmd_combined() {
        let name: bencher_json::BenchmarkName = "/bin/sh -c cargo bench".parse().unwrap();
        let output = crate::RunOutput {
            duration: Duration::from_millis(1500),
            ..test_output("hello", None)
        };
        let result =
            output_to_iteration(&discard(), output, true, false, Some(&name), BmfVersion::V0);
        let files = result.output.unwrap();
        let bmf_json = files.values().next().unwrap();
        let parsed: serde_json::Value = serde_json::from_str(bmf_json).unwrap();
        assert!(parsed.get("/bin/sh -c cargo bench").is_some());
    }

    #[test]
    fn output_no_build_time_no_benchmark_name() {
        let output = crate::RunOutput {
            duration: Duration::from_millis(1500),
            ..test_output("hello", None)
        };
        let result = output_to_iteration(&discard(), output, true, false, None, BmfVersion::V0);
        // No build time without a name, and an empty map, so the stdout is not parsed.
        assert_eq!(result.output, Some(BTreeMap::new()));
    }

    // --- run_job ---

    #[test]
    fn a_job_runs_its_image_once() {
        // Kills a Job that runs its image more than once, or not at all, for
        // the 1 iteration the server sends.
        let registry = TestRegistry::start(None);
        let job = registry.job(false);
        let messages = Messages::default();

        let outcome = run_test_job(&messages.logger(), &job, &AtomicBool::new(false)).finish(false);

        assert_eq!(
            registry.stop(),
            Requests {
                manifests: 1,
                blobs: 2
            }
        );
        assert_eq!(messages.count("Command finished"), 1, "the image ran once");
        let JobFinishResult::Completed { exit_code, results } = outcome else {
            panic!("a clean run completes, got: {outcome:?}");
        };
        let stdout: Vec<_> = results
            .iter()
            .map(|output| output.stdout.as_deref())
            .collect();
        assert_eq!((exit_code, stdout), (0, vec![Some("ran\n")]));
    }

    #[test]
    fn a_jobs_build_time_is_at_the_version_it_was_accepted_at() {
        // Kills a Job's parts built at one version whatever its config pinned,
        // and a config with no version read as version 1.
        let v0 = serde_json::json!({
            "build-time": { "value": 0.0, "lower_value": null, "upper_value": null },
        });
        let v1 = serde_json::json!([{ "measures": { "build-time": { "value": 0.0 } } }]);
        for (bmf_version, payload, value) in [
            (None, &v0, "/build-time/value"),
            (Some(BmfVersion::V0), &v0, "/build-time/value"),
            (Some(BmfVersion::V1), &v1, "/0/measures/build-time/value"),
        ] {
            let registry = TestRegistry::start(None);
            let mut job = registry.job(false);
            job.config.build_time = Some(true);
            job.config.bmf_version = bmf_version;

            let run = run_test_job(&discard(), &job, &AtomicBool::new(false));

            registry.stop();
            let Some(output) = run.output.as_ref() else {
                panic!("one run: {:?}", run.failure);
            };
            let metrics = output.output.as_ref().unwrap();
            let mut parsed: serde_json::Value =
                serde_json::from_str(metrics.values().next().unwrap()).unwrap();
            let benchmark = format!("{}@{}", job.config.project, job.config.digest);
            // The command's duration varies, so only the payload's shape is compared.
            if let Some(duration) = parsed.pointer_mut(&format!("/{benchmark}{value}")) {
                *duration = serde_json::json!(0.0);
            }
            assert_eq!(
                parsed,
                serde_json::json!({ benchmark: payload }),
                "{bmf_version:?}"
            );
        }
    }

    #[test]
    fn the_run_has_only_the_time_the_pull_left() {
        // Kills a run given a deadline of its own, which runs a benchmark past
        // the time the server gave the Job. On a slow machine no time may be
        // left for the run, whose error then names the step that ran out of it.
        const TIMEOUT: Duration = Duration::from_secs(1);
        const PULL: Duration = Duration::from_millis(500);
        let registry = TestRegistry::serve(None, b"#!/bin/sh\nexec /bin/sleep 30\n", PULL);
        let job = registry.job(false);
        let deadline = JobDeadline::start(TIMEOUT);

        let outcome = run_job(
            &discard(),
            &job,
            &host_config(&job),
            &mut crate::jail::HostPreparation::new(),
            deadline,
            &AtomicBool::new(false),
        )
        .0
        .finish(false);

        assert!(deadline.remaining().is_zero(), "ended early: {outcome:?}");
        registry.stop();
        let JobFinishResult::Failed {
            error,
            results,
            error_code: Some(JobErrorCode::JobTimeout),
        } = &outcome
        else {
            panic!("the run outlasts the Job, or does not say why it ended: {outcome:?}");
        };
        assert!(results.is_empty(), "{outcome:?}");
        if let Some(had) = time_named(error) {
            assert!(
                had + PULL <= TIMEOUT,
                "the run had {had:?}, past the time the pull left"
            );
        } else {
            assert!(
                error.contains("timed out") || error.contains("the timeout ran out before"),
                "{error}"
            );
        }
    }

    #[test]
    fn a_pull_that_fails_ends_the_job_before_its_run() {
        // Kills a failed pull skipped like a failed run under allow_failure,
        // which completes a Job that never ran.
        let registry = TestRegistry::start(None);
        let mut job = registry.job(true);
        job.config.digest = sha256(b"not in the registry").parse().unwrap();

        let run = run_test_job(&discard(), &job, &AtomicBool::new(false));

        assert_eq!(
            registry.stop(),
            Requests {
                manifests: 1,
                blobs: 0
            }
        );
        let outcome = run.finish(false);
        assert!(
            matches!(&outcome, JobFinishResult::Failed { error, results, .. } if results.is_empty() && error.contains("404")),
            "the pull's failure ends the Job: {outcome:?}"
        );
    }

    #[test]
    fn a_refused_pull_tells_the_server_its_code() {
        // Kills a refused pull whose code stops short of the server, one that
        // allow_failure skips, one lost with the rest of an answer that never
        // comes, a code for a registry that failed, which has nothing to do
        // with the Job's image, and a pull that ends with the Job's time and
        // does not say so.
        const LATE: Duration = Duration::from_millis(500);
        let refused = |status| TestRegistry::answering(Answer::Empty(status), Duration::ZERO);
        let stalled =
            || TestRegistry::answering(Answer::Stalled("429 Too Many Requests"), Duration::ZERO);
        let code = Some(JobErrorCode::ImagePullRefused);
        for (registry, timeout, expected, named) in [
            (refused("429 Too Many Requests"), PULL, code, "429"),
            (refused("401 Unauthorized"), PULL, code, "401"),
            (refused("404 Not Found"), PULL, code, "404"),
            (stalled(), PULL, code, "429"),
            // Less time than the runner waits for the answer's body.
            (stalled(), Duration::from_secs(3), code, "429"),
            (refused("500 Internal Server Error"), PULL, None, "500"),
            (refused("503 Service Unavailable"), PULL, None, "503"),
            (
                TestRegistry::answering(Answer::Empty("429 Too Many Requests"), LATE),
                LATE / 5,
                Some(JobErrorCode::JobTimeout),
                // The pull and the runner that waits for it end at the same
                // time, and each names the timeout in its own words.
                "timeout",
            ),
        ] {
            let job = registry.job(true);

            let outcome = run_job(
                &discard(),
                &job,
                &host_config(&job),
                &mut crate::jail::HostPreparation::new(),
                JobDeadline::start(timeout),
                &AtomicBool::new(false),
            )
            .0
            .finish(false);

            registry.stop();
            let (message, _) = build_terminal_message(job.uuid, outcome);
            assert!(
                matches!(
                    &message,
                    RunnerMessage::Failed { error, error_code, .. }
                        if *error_code == expected && error.contains(named)
                ),
                "{named}: {message:?}"
            );
        }
    }

    /// Longer than any pull of the test registry takes.
    const PULL: Duration = Duration::from_mins(1);

    #[test]
    fn a_job_that_ran_or_was_stopped_has_no_error_code() {
        // Kills a code left on a Job whose pull is not why it failed: one whose
        // command failed, and one whose runner stopped.
        let registry = TestRegistry::serve(None, b"#!/bin/sh\nexit 3\n", Duration::ZERO);
        let ran = run_test_job(&discard(), &registry.job(false), &AtomicBool::new(false));
        registry.stop();
        let refused = Run {
            error_code: Some(JobErrorCode::ImagePullRefused),
            ..Run::failed("refused".to_owned())
        };

        for outcome in [ran.finish(false), refused.stopped()] {
            assert!(
                matches!(
                    &outcome,
                    JobFinishResult::Failed {
                        error_code: None,
                        ..
                    }
                ),
                "{outcome:?}"
            );
        }
    }

    #[test]
    fn a_cancel_during_the_pull_ends_the_job_before_its_run() {
        // Kills a run started once the server's cancel has landed during the
        // pull, which unpacks and spawns the benchmark of a Job the server has
        // ended.
        let cancel_flag = Arc::new(AtomicBool::new(false));
        let registry = TestRegistry::start(Some(Arc::clone(&cancel_flag)));
        let job = registry.job(false);
        let messages = Messages::default();

        let run = run_test_job(&messages.logger(), &job, &cancel_flag);

        assert_eq!(
            registry.stop().manifests,
            1,
            "the cancel landed in the pull"
        );
        assert!(
            !messages.contains("Starting run") && run.output.is_none(),
            "no run started: {:?}",
            run.output
        );
    }

    // Kills a job that keeps its result until its image is removed, however long that takes past its
    // cutoff.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_canceled_job_does_not_wait_for_its_image_to_be_gone() {
        let cancel_flag = AtomicBool::new(false);
        let script = b"#!/bin/sh\nexec /bin/sleep 60\n";
        let registry = TestRegistry::serve(None, script, Duration::ZERO);
        let job = registry.job(false);
        let messages = Messages::default();
        let mut host = crate::jail::HostPreparation::new();
        let gate = host.leftovers().gate();
        let held = gate.lock();

        let (run, _artifacts) = std::thread::scope(|scope| {
            scope.spawn(|| {
                while !messages.contains("Running the command on the host") {
                    std::thread::sleep(Duration::from_millis(5));
                }
                cancel_flag.store(true, Ordering::SeqCst);
            });
            run_job(
                &messages.logger(),
                &job,
                &host_config(&job),
                &mut host,
                JobDeadline::start(Duration::from_mins(1)),
                &cancel_flag,
            )
        });

        registry.stop();
        assert!(run.output.is_none());
        assert!(!host.leftovers().are_gone());
        drop(held);
    }

    #[test]
    fn a_cancel_before_the_pull_pulls_nothing() {
        // Kills a pull for a Job canceled before its preparation starts, which
        // downloads the whole image for a Job the server has ended.
        let registry = TestRegistry::start(None);
        let job = registry.job(false);

        let run = run_test_job(&discard(), &job, &AtomicBool::new(true));

        assert_eq!(registry.stop(), Requests::default());
        assert!(run.output.is_none(), "nothing ran: {:?}", run.output);
    }

    #[test]
    fn no_tree_outlives_its_run_and_no_pull_its_image() {
        // Kills a tree a run leaves behind, and a pull's directory kept
        // once its image is dropped, either of which fills the runner's disk
        // Job after Job.
        let registry = TestRegistry::start(None);
        let config = host_config(&registry.job(false));
        let deadline = JobDeadline::start(Duration::from_mins(1));
        let image = pulled(&config, &std::env::temp_dir());
        let mut host = crate::jail::HostPreparation::new();

        for _ in 0..2 {
            local_execute(&discard(), &config, &image, &mut host, None, deadline).unwrap();
            assert_eq!(
                files_in(image.work_dir().path()),
                ["oci-image"],
                "only the pull outlives a run"
            );
        }
        let work_dir = image.work_dir().path().to_owned();
        drop(image);
        registry.stop();
        assert!(!work_dir.exists(), "{work_dir} outlived its image");
    }

    #[test]
    fn no_unpacking_begins_past_the_cutoff_and_the_image_stays_as_it_was() {
        // Kills a run that unpacks its image although the Job's time is up or
        // the Job is canceled, a tree left behind, and an image that is of no
        // use to the next run.
        let registry = TestRegistry::start(None);
        let config = host_config(&registry.job(false));
        let in_time = JobDeadline::start(Duration::from_mins(1));
        let image = pulled(&config, &std::env::temp_dir());
        registry.stop();
        let mut host = crate::jail::HostPreparation::new();
        let canceled = AtomicBool::new(true);

        for (cancel_flag, deadline, expected) in [
            (
                None,
                JobDeadline::start(Duration::ZERO),
                "the timeout ran out before the image was unpacked (timeout 0ns)",
            ),
            (Some(&canceled), in_time, "job was canceled"),
        ] {
            let result = local_execute(
                &discard(),
                &config,
                &image,
                &mut host,
                cancel_flag,
                deadline,
            );

            let Err(RunnerError::Execution(
                ExecutionError::Timeout(message) | ExecutionError::Canceled(message),
            )) = result
            else {
                panic!("{expected}: {result:?}");
            };
            assert_eq!(message, expected);
            assert_eq!(files_in(image.work_dir().path()), ["oci-image"]);
        }

        let output = local_execute(&discard(), &config, &image, &mut host, None, in_time).unwrap();
        assert_eq!(output.stdout, "ran\n");
    }

    fn files_in(dir: &Utf8Path) -> Vec<String> {
        std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect()
    }

    #[test]
    fn a_second_job_downloads_no_blob_the_store_holds() {
        // Kills a Job that pulls past the runner's store, which downloads every
        // blob of an image the runner has run before.
        let state_dir = tempfile::tempdir().unwrap();
        let state_dir = Utf8Path::from_path(state_dir.path()).unwrap();
        fill_store(state_dir);
        let registry = TestRegistry::start(None);

        let run = run_stored_job(&registry.job(false), state_dir);

        assert_eq!(
            registry.stop(),
            Requests {
                manifests: 1,
                blobs: 0
            }
        );
        assert_eq!(
            run.output.and_then(|output| output.stdout).as_deref(),
            Some("ran\n"),
            "{:?}",
            run.failure
        );
    }

    #[test]
    fn a_job_whose_token_is_refused_fails_with_every_blob_in_the_store() {
        // Kills serving the manifest from the store, or skipping its request
        // when the store holds every blob, either of which runs the image of a
        // Job whose token the registry refuses.
        let state_dir = tempfile::tempdir().unwrap();
        let state_dir = Utf8Path::from_path(state_dir.path()).unwrap();
        fill_store(state_dir);
        let registry = TestRegistry::start(None);
        let mut job = registry.job(false);
        let (claims, _signature) = OCI_TOKEN.rsplit_once('.').unwrap();
        job.oci_token = format!("{claims}.c2lnbmVk").parse().unwrap();

        let outcome = run_stored_job(&job, state_dir).finish(false);

        assert_eq!(
            registry.stop(),
            Requests {
                manifests: 1,
                blobs: 0
            }
        );
        assert!(
            matches!(&outcome, JobFinishResult::Failed { error, results, .. } if results.is_empty() && error.contains("401")),
            "the refused manifest ends the Job: {outcome:?}"
        );
    }

    #[test]
    fn a_job_keeps_no_blob_in_a_state_directory_not_its_own() {
        // Kills writing the store without taking the state directory first,
        // which fills a directory somebody else owns with blobs every later Job
        // trusts.
        let foreign = tempfile::tempdir().unwrap();
        let foreign = Utf8Path::from_path(foreign.path()).unwrap();
        std::fs::create_dir(foreign.join("dpkg")).unwrap();
        let registry = TestRegistry::start(None);

        let outcome = run_stored_job(&registry.job(false), foreign).finish(false);

        assert_eq!(registry.stop(), Requests::default());
        assert!(
            matches!(&outcome, JobFinishResult::Failed { error, results, .. } if results.is_empty() && error.contains("dpkg")),
            "the foreign state directory ends the Job: {outcome:?}"
        );
        assert!(!foreign.join("blobs").exists());
    }

    /// Runs the image once, so the store in `state_dir` holds its every blob.
    fn fill_store(state_dir: &Utf8Path) {
        let registry = TestRegistry::start(None);
        let run = run_stored_job(&registry.job(false), state_dir);
        assert_eq!(
            registry.stop(),
            Requests {
                manifests: 1,
                blobs: 2
            }
        );
        assert!(run.failure.is_none(), "{:?}", run.failure);
    }

    /// Runs `job` as the runner does with its blob store in `state_dir`.
    fn run_stored_job(job: &JsonClaimedJob, state_dir: &Utf8Path) -> Run {
        let up_config = UpConfig {
            cpu_layout: None,
            image_cache_size: NonZeroU64::new(1 << 30),
            state_dir: state_dir.to_owned(),
            ..test_up_config()
        };
        run_job(
            &discard(),
            job,
            &build_config_from_job(&up_config, job).unwrap(),
            &mut crate::jail::HostPreparation::new(),
            JobDeadline::start(Duration::from_mins(1)),
            &AtomicBool::new(false),
        )
        .0
    }

    /// Runs `job` on the host, with no CPU isolation.
    fn run_test_job(log: &Logger, job: &JsonClaimedJob, cancel_flag: &AtomicBool) -> Run {
        run_job(
            log,
            job,
            &host_config(job),
            &mut crate::jail::HostPreparation::new(),
            JobDeadline::start(Duration::from_mins(1)),
            cancel_flag,
        )
        .0
    }

    #[test]
    fn uploads_that_outlast_the_jobs_time_end_at_the_cut_off_and_keep_the_run() {
        // Kills uploads with no cut-off, whose completion reaches the server past its deadline,
        // which cancels the Job and loses its results, and uploads that get none of the grace
        // period, or all of it.
        let registry = TestRegistry::serve(
            None,
            b"#!/bin/sh\necho ran\nprintf slow > out.bin\n",
            Duration::ZERO,
        );
        // Each answer comes after the cut-off, but before the end of the whole grace period.
        let uploads = super::super::artifact::tests::TestServer::start(
            super::super::artifact::tests::Faults::slow(Duration::from_secs(1)),
        );
        let mut job = registry.job(false);
        job.config.artifact_paths = Some(vec!["out.bin".parse().unwrap()]);
        // A grace period of 1 s, so the uploads stop 500 ms past the Job's timeout.
        job.artifacts = Some(JsonClaimedArtifacts {
            grace_period: 1,
            ..super::super::artifact::tests::TestServer::claimed()
        });
        let up_config = UpConfig {
            host: uploads.host().clone(),
            cpu_layout: None,
            ..test_up_config()
        };
        let cancel_flag = AtomicBool::new(false);

        let (mut run, artifacts) = run_job(
            &discard(),
            &job,
            &build_config_from_job(&up_config, &job).unwrap(),
            &mut crate::jail::HostPreparation::new(),
            JobDeadline::start(Duration::from_hours(1)),
            &cancel_flag,
        );
        // Started after the run, so a slow run takes none of the uploads' time.
        let deadline = JobDeadline::start(Duration::from_millis(250));
        run.upload_artifacts(
            &discard(),
            &up_config,
            &job,
            artifacts,
            &cancel_flag,
            deadline,
        );
        let ended = deadline.started_at().elapsed();
        let outcome = run.finish(false);

        registry.stop();
        assert!(
            ended >= Duration::from_millis(750),
            "the uploads ended {ended:?} after their deadline started, before its 250 ms and half the 1 s grace had passed"
        );
        let JobFinishResult::Completed { results, .. } = outcome else {
            panic!("a run out of time for its uploads still completes: {outcome:?}");
        };
        assert_eq!(results[0].stdout.as_deref(), Some("ran\n"));
        let failed: Vec<(String, String)> = results[0]
            .failed_artifacts
            .iter()
            .flatten()
            .map(|failed| (failed.path.to_string(), failed.error.clone()))
            .collect();
        assert_eq!(
            failed,
            [(
                "out.bin".to_owned(),
                "The execution's time ran out before the file was stored".to_owned()
            )]
        );
    }

    #[test]
    fn a_job_uploads_each_declared_artifact_after_its_run_and_names_each_that_failed() {
        // Kills a runner that sends artifacts in the result, uploads none, or fails the run over
        // an artifact the run never wrote.
        let registry = TestRegistry::serve(
            None,
            b"#!/bin/sh\necho ran\nprintf hello > out.bin\n",
            Duration::ZERO,
        );
        let uploads = super::super::artifact::tests::TestServer::start(
            super::super::artifact::tests::Faults::default(),
        );
        let mut job = registry.job(false);
        job.config.artifact_paths = Some(vec![
            "out.bin".parse().unwrap(),
            "missing.bin".parse().unwrap(),
        ]);
        job.artifacts = Some(super::super::artifact::tests::TestServer::claimed());
        let up_config = UpConfig {
            host: uploads.host().clone(),
            cpu_layout: None,
            ..test_up_config()
        };
        let cancel_flag = AtomicBool::new(false);

        let (mut run, artifacts) = run_job(
            &discard(),
            &job,
            &build_config_from_job(&up_config, &job).unwrap(),
            &mut crate::jail::HostPreparation::new(),
            JobDeadline::start(Duration::from_mins(1)),
            &cancel_flag,
        );
        run.upload_artifacts(
            &discard(),
            &up_config,
            &job,
            artifacts,
            &cancel_flag,
            JobDeadline::start(Duration::from_mins(1)),
        );
        let outcome = run.finish(false);

        registry.stop();
        assert_eq!(
            uploads.stored(),
            [("out.bin".to_owned(), b"hello".to_vec())]
        );
        let JobFinishResult::Completed { results, .. } = outcome else {
            panic!("a failed upload keeps the run: {outcome:?}");
        };
        let failed: Vec<String> = results[0]
            .failed_artifacts
            .iter()
            .flatten()
            .map(|failed| failed.path.to_string())
            .collect();
        assert_eq!(failed, ["missing.bin"]);
        assert_eq!(results[0].stdout.as_deref(), Some("ran\n"));
    }

    // Kills a profile that uses its budget up, whose result then comes after it.
    #[test]
    fn the_profile_leaves_time_for_its_result() {
        for (take_profile, budget, timeout) in
            [(None, 60, 60), (Some(true), 60, 59), (Some(true), 1, 0)]
        {
            let mut job = test_job(1, mib_to_bytes(512), mib_to_bytes(1024), budget, false);
            job.take_profile = take_profile;

            assert_eq!(
                start_deadline(&job).timeout(),
                Duration::from_secs(timeout),
                "{take_profile:?} of {budget}s"
            );
        }
    }

    // Kills a heartbeat that sleeps its second out once the job has ended, which takes the time that
    // the profile leaves for its result.
    #[test]
    fn the_outcome_of_a_job_waits_for_no_heartbeat() {
        /// Enough that the seconds of their heartbeats far outlast the jobs, on a slow machine too.
        const JOBS: u32 = 20;
        with_server(|channel, _heard| {
            let up_config = UpConfig {
                allow_no_sandbox: true,
                ..test_up_config()
            };
            let mut job = test_job(1, mib_to_bytes(512), mib_to_bytes(1024), 60, false);
            job.spec.sandbox = None;
            job.take_profile = Some(true);
            let started = std::time::Instant::now();

            for _ in 0..JOBS {
                let outcome = execute_job(
                    &discard(),
                    &up_config,
                    &job,
                    channel,
                    &mut crate::jail::HostPreparation::new(),
                );
                assert!(
                    matches!(outcome, JobFinishResult::Completed { .. }),
                    "{outcome:?}"
                );
            }

            let took = started.elapsed();
            assert!(
                took < PING_INTERVAL * JOBS / 2,
                "the outcomes of {JOBS} jobs took {took:?}"
            );
        });
    }

    // Kills a heartbeat that never goes out, whose Job the server gives up on.
    #[test]
    fn a_running_job_sends_heartbeats() {
        with_server(|channel, heard| {
            let (running, done) = mpsc::sync_channel(0);
            std::thread::scope(|scope| {
                scope.spawn(move || {
                    heartbeat_loop(
                        &discard(),
                        channel,
                        &AtomicBool::new(false),
                        Duration::from_millis(10),
                        &done,
                    );
                });
                let first = heard.recv().unwrap();
                drop(running);
                assert_eq!(first, Heard::Text(r#"{"event":"heartbeat"}"#.to_owned()));
            });
        });
    }

    // Kills a runner that takes the answer to `Running` for the one to its result, as a job shorter
    // than its first heartbeat leaves it unread.
    #[test]
    fn the_answer_to_running_ends_no_result() {
        assert_result_goes_out_again(NEVER, &ack());
    }

    // Kills a runner that takes the answer to a heartbeat for the one to its result.
    #[test]
    fn the_answer_to_a_heartbeat_ends_no_result() {
        assert_result_goes_out_again(Duration::from_millis(1), &ack());
    }

    // Kills a runner that forgets its result for a cancel that crosses with it.
    #[test]
    fn a_cancel_that_crosses_with_a_result_does_not_end_it() {
        assert_result_goes_out_again(Duration::from_millis(1), &ServerMessage::Cancel);
    }

    /// Far longer than any test takes.
    const NEVER: Duration = Duration::from_hours(1);

    /// Runs a job that sends a heartbeat at each `interval`, on a server that answers each of its
    /// messages only once the next one came. So the job's result meets the `answer` to the message
    /// before it, and then the server hangs up, and the runner has to say its result again.
    fn assert_result_goes_out_again(interval: Duration, answer: &ServerMessage) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = url::Url::parse(&format!("ws://{}/", listener.local_addr().unwrap())).unwrap();
        let (heartbeats, heard) = mpsc::sync_channel(1);
        let first = std::thread::scope(|scope| {
            let server = scope.spawn(move || hang_up_on_a_result(&listener, &heartbeats, answer));
            run_jobs_until_back(&url, |channel| {
                let (running, done) = mpsc::sync_channel(0);
                std::thread::scope(|scope| {
                    scope.spawn(move || {
                        let cancel_flag = AtomicBool::new(false);
                        heartbeat_loop(&discard(), channel, &cancel_flag, interval, &done);
                    });
                    if interval != NEVER {
                        heard.recv().unwrap();
                    }
                    drop(running);
                });
            });
            server.join().unwrap()
        });
        assert!(
            matches!(first, RunnerMessage::Completed { .. }),
            "the runner came back with {first:?}"
        );
    }

    /// The one answer of the server to each message of the job.
    fn ack() -> ServerMessage {
        ServerMessage::Ack {
            job: Some(test_claimed_job().uuid),
        }
    }

    /// Returns what the runner says first on its next channel.
    fn hang_up_on_a_result(
        listener: &TcpListener,
        heartbeats: &mpsc::SyncSender<()>,
        answer: &ServerMessage,
    ) -> RunnerMessage {
        let accept = || tungstenite::accept(listener.accept().unwrap().0).unwrap();
        let hear = |ws: &mut WebSocket<TcpStream>| -> RunnerMessage {
            serde_json::from_str(ws.read().unwrap().to_text().unwrap()).unwrap()
        };
        let say = |ws: &mut WebSocket<TcpStream>, message: &ServerMessage| {
            let text = serde_json::to_string(message).unwrap();
            ws.send(Message::Text(text.into())).unwrap();
        };

        let mut ws = accept();
        assert!(matches!(hear(&mut ws), RunnerMessage::Ready(_)));
        say(&mut ws, &ServerMessage::Job(test_claimed_job()));
        assert!(matches!(hear(&mut ws), RunnerMessage::Running));
        while matches!(hear(&mut ws), RunnerMessage::Heartbeat) {
            say(&mut ws, &ack());
            // The job waits for the first one alone.
            let _is_first = heartbeats.try_send(());
        }
        say(&mut ws, answer);
        drop(ws);

        hear(&mut accept())
    }

    /// Drives the runner on real channels, with `run` in place of each job, until it has said
    /// something on its second one.
    fn run_jobs_until_back<R>(url: &url::Url, run: R)
    where
        R: Fn(&Arc<Mutex<JobChannel>>),
    {
        let mut channel = None;
        let mut channels = 0;
        let mut host = Host::default();
        let mut machine = ChannelStateMachine::new(30, None);
        let execute = |effect| {
            if matches!(effect, Effect::SleepBeforeReconnect(_)) {
                return EffectResult::Continue;
            }
            if matches!(effect, Effect::Probe) {
                return EffectResult::Input(Input::Probed(Probe {
                    reasons: Vec::new(),
                    health: None,
                    now: bencher_json::DateTime::now(),
                }));
            }
            if matches!(effect, Effect::ExecuteJob(_)) {
                run(channel.as_ref().unwrap());
                return EffectResult::Input(Input::JobFinished(JobFinishResult::Completed {
                    exit_code: 0,
                    results: Vec::new(),
                }));
            }
            if channels == 2 && matches!(effect, Effect::Receive(_) | Effect::WaitForJob(_)) {
                return EffectResult::Exit;
            }
            if matches!(effect, Effect::Connect) {
                channels += 1;
            }
            let config = test_up_config();
            execute_effect(
                &discard(),
                effect,
                &config,
                url,
                "key",
                &mut channel,
                &mut host,
                || false,
            )
        };
        drive(&discard(), &mut machine, || false, execute).unwrap();
    }

    // Kills a slow upload that goes on past the budget, for as long as those of an iteration may,
    // while the job's results wait for the profile.
    #[test]
    fn a_slow_upload_of_a_profile_ends_with_its_budget() {
        // Each answer comes after the budget, but well before the end of an iteration's uploads, so
        // what was stored tells which one applied.
        let uploads = super::super::artifact::tests::TestServer::start(
            super::super::artifact::tests::Faults::slow(Duration::from_secs(1)),
        );
        let mut job = test_job(1, mib_to_bytes(512), mib_to_bytes(1024), 60, false);
        job.take_profile = Some(true);
        job.artifacts = Some(JsonClaimedArtifacts {
            grace_period: 60,
            ..super::super::artifact::tests::TestServer::claimed()
        });
        let up_config = UpConfig {
            host: uploads.host().clone(),
            ..test_up_config()
        };
        let mut run = Run::profile(0);

        run.upload_artifacts(
            &discard(),
            &up_config,
            &job,
            vec![super::super::artifact::tests::artifact(
                "profile.pprof",
                b"samples",
            )],
            &AtomicBool::new(false),
            JobDeadline::start(Duration::from_millis(500)),
        );

        let JobFinishResult::Completed { results, .. } = run.finish(false) else {
            panic!("a profile that is not stored still completes");
        };
        let failed: Vec<_> = results[0]
            .failed_artifacts
            .iter()
            .flatten()
            .map(|failed| (failed.error.as_str(), failed.reason))
            .collect();
        assert_eq!(
            failed,
            [(
                "The execution's time ran out before the file was stored",
                Some(bencher_json::runner::ArtifactFailureReason::UploadFailed)
            )]
        );
    }

    // Kills a command that failed while it was profiled in silence, one that fails its run for it, and
    // one said to have failed where nothing tells how it ended.
    #[test]
    fn the_run_of_a_profile_ends_with_the_exit_code_of_its_command() {
        for (ended, expected) in [
            (Ok(0), 0),
            (Ok(3), 3),
            (Ok(139), 139),
            (Err(NoProfile::OutOfTime), 0),
        ] {
            let case = format!("{ended:?}");
            let file = Arc::new(tempfile::tempfile().unwrap());

            let (run, artifacts) = profile_run(Ok(GuestProfile {
                pprof: crate::artifact::FileRegion::new(file, 0, 0),
                exit_code: ended,
            }));

            assert!(
                matches!(&artifacts[..], [file] if file.contents.is_ok()),
                "{case}"
            );
            let JobFinishResult::Completed { exit_code, results } = run.finish(false) else {
                panic!("the run of a stored profile completes: {case}");
            };
            assert_eq!(exit_code, expected, "{case}");
            assert_eq!(results[0].exit_code, expected, "{case}");
        }
    }

    #[test]
    fn a_job_without_a_sandbox_says_why_it_has_no_profile() {
        // Kills a runner that takes the marker for an iteration and says nothing of the profile, one
        // that uploads anything else, one that pulls an image it will never run, and one that logs
        // the 1 missing profile twice.
        let messages = Messages::default();
        let registry = TestRegistry::serve(None, b"#!/bin/sh\necho ran\n", Duration::ZERO);
        let uploads = super::super::artifact::tests::TestServer::start(
            super::super::artifact::tests::Faults::default(),
        );
        let mut job = registry.job(false);
        job.take_profile = Some(true);
        job.artifacts = Some(super::super::artifact::tests::TestServer::claimed());
        let up_config = UpConfig {
            host: uploads.host().clone(),
            cpu_layout: None,
            ..test_up_config()
        };
        let cancel_flag = AtomicBool::new(false);
        let deadline = JobDeadline::start(Duration::from_mins(1));

        let (mut run, artifacts) = run_job(
            &messages.logger(),
            &job,
            &build_config_from_job(&up_config, &job).unwrap(),
            &mut crate::jail::HostPreparation::new(),
            deadline,
            &cancel_flag,
        );
        run.upload_artifacts(
            &messages.logger(),
            &up_config,
            &job,
            artifacts,
            &cancel_flag,
            deadline,
        );
        let outcome = run.finish(false);

        assert_eq!(registry.stop(), Requests::default());
        assert_eq!(
            (
                messages.count("No profile"),
                messages.count("Artifact not stored")
            ),
            (0, 1)
        );
        assert_eq!(uploads.stored(), Vec::new());
        let JobFinishResult::Completed { results, .. } = outcome else {
            panic!("a run with no profile still completes: {outcome:?}");
        };
        let failed: Vec<_> = results[0]
            .failed_artifacts
            .iter()
            .flatten()
            .map(|failed| (failed.path.clone(), failed.error.as_str(), failed.reason))
            .collect();
        assert_eq!(
            failed,
            [(
                bencher_json::ArtifactPath::profile(),
                "only a sandboxed run has a profile",
                Some(bencher_json::runner::ArtifactFailureReason::NoFile)
            )]
        );
        assert_eq!(results[0].stdout, None, "the run's own output is not sent");
    }

    fn host_config(job: &JsonClaimedJob) -> crate::Config {
        let up_config = UpConfig {
            cpu_layout: None,
            ..test_up_config()
        };
        build_config_from_job(&up_config, job).unwrap()
    }

    /// A registry on localhost serving one image, by default one whose command
    /// prints `ran`, to the test Job's token alone, that counts what it is
    /// asked for.
    struct TestRegistry {
        address: SocketAddr,
        digest: String,
        release: mpsc::SyncSender<()>,
        server: JoinHandle<Requests>,
    }

    /// A status that the registry answers with, whatever it is asked for.
    #[derive(Clone, Copy)]
    enum Answer {
        /// With no body.
        Empty(&'static str),
        /// With a body that never comes, on a connection that stays open.
        Stalled(&'static str),
    }

    #[derive(Debug, Default, PartialEq, Eq)]
    struct Requests {
        manifests: usize,
        blobs: usize,
    }

    impl TestRegistry {
        /// Sets `cancel_flag`, if any, as it serves the manifest, as a cancel
        /// that lands during the pull does.
        fn start(cancel_flag: Option<Arc<AtomicBool>>) -> Self {
            Self::serve(cancel_flag, b"#!/bin/sh\necho ran\n", Duration::ZERO)
        }

        /// Serves an image whose `/bench` is `script`, with each manifest
        /// `manifest_delay` late.
        fn serve(
            cancel_flag: Option<Arc<AtomicBool>>,
            script: &[u8],
            manifest_delay: Duration,
        ) -> Self {
            Self::with_answer(cancel_flag, script, manifest_delay, None)
        }

        /// Gives every request the `answer`, `late`.
        fn answering(answer: Answer, late: Duration) -> Self {
            Self::with_answer(None, b"", late, Some(answer))
        }

        fn with_answer(
            cancel_flag: Option<Arc<AtomicBool>>,
            script: &[u8],
            manifest_delay: Duration,
            answer: Option<Answer>,
        ) -> Self {
            let layer = bench_layer(script);
            let config = serde_json::to_vec(&serde_json::json!({
                "architecture": "amd64",
                "os": "linux",
                "config": { "Cmd": ["/bench"] },
                "rootfs": { "type": "layers", "diff_ids": [sha256(&layer)] },
            }))
            .unwrap();
            let manifest = serde_json::to_vec(&serde_json::json!({
                "schemaVersion": 2,
                "mediaType": "application/vnd.oci.image.manifest.v1+json",
                "config": {
                    "mediaType": "application/vnd.oci.image.config.v1+json",
                    "digest": sha256(&config),
                    "size": config.len(),
                },
                "layers": [{
                    "mediaType": "application/vnd.oci.image.layer.v1.tar",
                    "digest": sha256(&layer),
                    "size": layer.len(),
                }],
            }))
            .unwrap();
            let digest = sha256(&manifest);
            let by_digest: HashMap<String, Vec<u8>> = [manifest, config, layer]
                .into_iter()
                .map(|bytes| (sha256(&bytes), bytes))
                .collect();
            let bearer = bencher_json::bearer_header(OCI_TOKEN);
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            listener.set_nonblocking(true).unwrap();
            let address = listener.local_addr().unwrap();
            let (release, released) = mpsc::sync_channel(0);
            let server = std::thread::spawn(move || {
                let mut requests = Requests::default();
                while let Err(TryRecvError::Empty) = released.try_recv() {
                    let accepted = listener.accept();
                    if let Err(e) = &accepted
                        && e.kind() == ErrorKind::WouldBlock
                    {
                        std::thread::sleep(Duration::from_millis(10));
                        continue;
                    }
                    let (mut stream, _) = accepted.unwrap();
                    stream.set_nonblocking(false).unwrap();
                    let Some(head) = request_head(&mut stream) else {
                        continue;
                    };
                    let path = head.split(' ').nth(1).unwrap();
                    let (kind, digest) = path.rsplit_once('/').unwrap();
                    if kind.ends_with("/manifests") {
                        requests.manifests += 1;
                        if let Some(flag) = &cancel_flag {
                            flag.store(true, Ordering::SeqCst);
                        }
                        std::thread::sleep(manifest_delay);
                    } else {
                        requests.blobs += 1;
                    }
                    let authorized = head.lines().any(|line| {
                        line.split_once(':').is_some_and(|(name, value)| {
                            name.eq_ignore_ascii_case("authorization") && value.trim() == bearer
                        })
                    });
                    let (status, body) = match (answer, authorized, by_digest.get(digest)) {
                        (Some(Answer::Empty(status)), _, _) => (status, [].as_slice()),
                        (Some(Answer::Stalled(status)), _, _) => {
                            let head = format!("HTTP/1.1 {status}\r\nContent-Length: 1000\r\n\r\n");
                            stream.write_all(head.as_bytes()).unwrap();
                            // Until the client hangs up.
                            stream.set_read_timeout(None).unwrap();
                            drop(stream.read(&mut [0]));
                            continue;
                        },
                        (None, false, _) => ("401 Unauthorized", [].as_slice()),
                        (None, true, None) => ("404 Not Found", [].as_slice()),
                        (None, true, Some(body)) => ("200 OK", body.as_slice()),
                    };
                    respond(&mut stream, status, body);
                }
                requests
            });
            Self {
                address,
                digest,
                release,
                server,
            }
        }

        /// A Job that runs the image.
        fn job(&self, allow_failure: bool) -> JsonClaimedJob {
            let mut job = test_job(1, mib_to_bytes(512), mib_to_bytes(1024), 60, false);
            job.config.registry = format!("http://{}", self.address).parse().unwrap();
            job.config.digest = self.digest.parse().unwrap();
            job.config.allow_failure = Some(allow_failure);
            job
        }

        /// Shuts the registry down and returns what it was asked for.
        fn stop(self) -> Requests {
            let Self {
                address: _,
                digest: _,
                release,
                server,
            } = self;
            drop(release);
            server.join().unwrap()
        }
    }

    /// A layer holding `/bench`, the executable `script`.
    fn bench_layer(script: &[u8]) -> Vec<u8> {
        let mut header = tar::Header::new_gnu();
        header.set_size(u64::try_from(script.len()).unwrap());
        header.set_mode(0o755);
        header.set_cksum();
        let mut layer = tar::Builder::new(Vec::new());
        layer.append_data(&mut header, "bench", script).unwrap();
        layer.into_inner().unwrap()
    }

    fn sha256(bytes: &[u8]) -> String {
        use sha2::Digest as _;

        format!("sha256:{}", hex::encode(sha2::Sha256::digest(bytes)))
    }

    /// None from a client that ran out of time and hung up first.
    fn request_head(stream: &mut TcpStream) -> Option<String> {
        stream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        let mut head = Vec::new();
        let mut byte = [0];
        while !head.ends_with(b"\r\n\r\n") {
            stream.read_exact(&mut byte).ok()?;
            head.extend_from_slice(&byte);
        }
        Some(String::from_utf8(head).unwrap())
    }

    fn respond(stream: &mut TcpStream, status: &str, body: &[u8]) {
        let mut response = format!(
            "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        )
        .into_bytes();
        response.extend_from_slice(body);
        // A client that has run out of time has already hung up.
        drop(stream.write_all(&response));
    }
}
