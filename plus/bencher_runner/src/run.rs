use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use camino::{Utf8Path, Utf8PathBuf};
use slog::{Logger, info, warn};

use bencher_json::Iteration;
use bencher_oci::{BlobStore, LayersLimit, Rootfs};

use crate::JobDeadline;
use crate::artifact::FileRegion;
use crate::cutoff::Cutoff;
use crate::error::RunnerError;
use crate::leftovers::Leftovers;
use crate::profile::{GuestProfile, NoProfile};
use crate::tuning::{TuningConfig, preflight};
use crate::work_dir::WorkDir;

/// Output from a benchmark run.
#[derive(Debug)]
pub struct RunOutput {
    /// Exit code from the guest process.
    pub exit_code: i32,
    /// Stdout output from the benchmark.
    pub stdout: String,
    /// Stderr output from the benchmark.
    pub stderr: String,
    /// Optional output files as (path, contents), in the Job's declared order.
    pub output_files: Option<Vec<(Utf8PathBuf, Vec<u8>)>>,
    /// How long the image's command ran, timed by init in a sandbox and by the
    /// runner without one.
    pub duration: Duration,
    /// Each declared artifact, in the Job's declared order, for the runner to upload.
    pub artifacts: Vec<crate::artifact::ArtifactFile>,
    /// The guest's hardware counts less the empty VM's, which only a sandbox has.
    pub counters: Option<Vec<bencher_json::runner::JsonCounter>>,
}

/// Arguments for the `run` subcommand.
#[derive(Debug, Clone)]
pub struct RunArgs {
    /// OCI image (local path or registry reference).
    pub image: String,
    /// JWT token for registry authentication.
    pub token: Option<String>,
    /// Optional vCPU count override.
    pub vcpus: Option<bencher_json::Cpu>,
    /// Optional memory override (in bytes).
    pub memory: Option<bencher_json::Memory>,
    /// Optional disk size override (in bytes).
    pub disk: Option<bencher_json::Disk>,
    /// Execution timeout in seconds, shared by every iteration from the start of the run.
    pub timeout_secs: u64,
    /// Output file paths inside guest.
    pub file_paths: Option<Vec<Utf8PathBuf>>,
    /// Maximum size in bytes for collected stdout/stderr.
    pub max_output_size: Option<usize>,
    /// Maximum number of output files to decode.
    pub max_file_count: Option<u32>,
    /// Maximum number of symlinks to follow during path resolution.
    pub max_symlinks: Option<u32>,
    /// Optional entrypoint override for the container.
    pub entrypoint: Option<Vec<String>>,
    /// Optional command override for the container.
    pub cmd: Option<Vec<String>>,
    /// Optional environment variables for the container.
    pub env: Option<HashMap<String, String>>,
    /// Whether to enable network access in the VM.
    pub network: bool,
    /// Whether to count the guest of each sandboxed iteration, and to run the image once more after
    /// them to profile it.
    pub profile: bool,
    /// Where to write the profile.
    pub profile_output: Utf8PathBuf,
    /// Number of benchmark iterations.
    pub iter: Iteration,
    /// Allow benchmark failure without short-circuiting iterations. Running out
    /// of time still ends the run as timed out.
    pub allow_failure: bool,
    /// Host tuning configuration.
    pub tuning: TuningConfig,
    /// Sandbox process log level.
    pub sandbox_log_level: crate::SandboxLogLevel,
    /// Sandbox mode for benchmark execution.
    pub sandbox: Option<bencher_json::Sandbox>,
    pub state_dir: Utf8PathBuf,
    pub jail_user: crate::jail::JailUser,
}

/// Build a `Config` from CLI `RunArgs`.
///
/// Shared between the Linux and non-Linux debug `run_with_args` paths.
fn build_config_from_run_args(args: &RunArgs) -> Result<crate::Config, crate::error::ConfigError> {
    let mut config = crate::Config::new(args.image.clone())
        .with_timeout_secs(args.timeout_secs)
        .with_network(args.network)
        .with_counters(crate::GuestCounters::from_profile(args.profile));
    if let Some(vcpus) = args.vcpus {
        config = config.with_vcpus(vcpus);
    }
    if let Some(memory) = args.memory {
        config = config.with_memory(memory);
    }
    if let Some(disk) = args.disk {
        config = config.with_disk(disk);
    }
    let config = if let Some(token) = &args.token {
        config.with_token(token.clone())?
    } else {
        config
    };
    let config = if let Some(file_paths) = &args.file_paths {
        config.with_file_paths(file_paths.clone())
    } else {
        config
    };
    let config = if let Some(max_output_size) = args.max_output_size {
        config.with_max_output_size(max_output_size)
    } else {
        config
    };
    let config = if let Some(max_file_count) = args.max_file_count {
        config.with_max_file_count(max_file_count)
    } else {
        config
    };
    let mut config = if let Some(max_symlinks) = args.max_symlinks {
        config.with_max_symlinks(max_symlinks)
    } else {
        config
    };
    config = config
        .with_entrypoint_opt(args.entrypoint.clone())
        .with_cmd_opt(args.cmd.clone())
        .with_env_opt(args.env.clone());
    config.sandbox_log_level = args.sandbox_log_level;
    config = config.with_sandbox(args.sandbox);
    config = config.with_state_dir(args.state_dir.clone());
    config = config.with_jail_user(args.jail_user);
    Ok(config)
}

/// Run the `run` subcommand with parsed arguments.
///
/// Dispatches to Firecracker VM or local host execution based on the sandbox
/// setting in the configuration.
#[cfg_attr(
    not(target_os = "linux"),
    expect(unused_mut, reason = "config only mutated on Linux for CPU isolation")
)]
pub fn run_with_args(log: &Logger, args: &RunArgs) -> Result<(), RunnerError> {
    // A signal cancels the job through its teardown rather than killing the
    // runner and stranding the VMM.
    crate::signal::install_cancel_handlers();

    #[cfg(target_os = "linux")]
    let runner_lock = crate::runner_lock::RunnerLock::acquire(log)?;
    #[cfg(target_os = "linux")]
    crate::jail::prepare_at_startup(log, &runner_lock, args.sandbox.is_some())?;
    #[cfg(target_os = "linux")]
    let Some(_job_lock) = wait_for_turn(log)? else {
        return Err(crate::error::ExecutionError::Canceled("run was canceled".to_owned()).into());
    };

    // Warn about host conditions that limit benchmark accuracy (Linux only)
    preflight::log_host_warnings(log);

    let tuning = &args.tuning;

    // Apply host tuning, which persists until the host reboots (no-op on non-Linux)
    let _tuning_guard = crate::tuning::apply(log, tuning);

    let mut config = build_config_from_run_args(args)?;

    // Detect the CPU layout after tuning (disabling SMT changes the core
    // count), steer kernel work off the benchmark cores, and pin the run
    // to them. Mirrors the `runner up` path. Core pinning is core runner
    // behavior, deliberately independent of --no-tuning: the tuning config
    // only gates the tuning knobs (including the partition and steering).
    #[cfg(target_os = "linux")]
    {
        let cpu_layout = crate::cpu::CpuLayout::detect(log);
        crate::tuning::apply_cpu_scoped(log, tuning, &cpu_layout);
        cpu_layout.log_isolation(log);
        if cpu_layout.has_isolation() {
            config = config.with_cpu_layout(cpu_layout);
        }
    }

    run_on(log, args, &config, crate::jail::HostPreparation::new())
}

/// Runs the image on `host`, and returns once the run's files are gone.
fn run_on(
    log: &Logger,
    args: &RunArgs,
    config: &crate::Config,
    mut host: crate::jail::HostPreparation,
) -> Result<(), RunnerError> {
    let ran = run_image(log, args, config, &mut host);
    if let Err(error) = &ran
        && host.leftovers().hold_files()
    {
        warn!(log, "Run failed, and its files are still being removed";
            "error" => bencher_logger::capped(error),
        );
    }
    ran
}

fn run_image(
    log: &Logger,
    args: &RunArgs,
    config: &crate::Config,
    host: &mut crate::jail::HostPreparation,
) -> Result<(), RunnerError> {
    // Like a Job's, the timeout spans every iteration, and the image is pulled
    // once for all of them.
    let deadline = JobDeadline::start(Duration::from_secs(args.timeout_secs));
    if args.iter.as_usize() == 0 {
        return Ok(());
    }
    let cancel_flag = Some(crate::signal::stop_flag());
    let image = PreparedImage::prepare(log, config, host, cancel_flag, deadline)?;
    let ran = run_iterations(log, args, config, host, &image, deadline);
    if args.profile && matches!(ran, Ok(true)) {
        run_profile(log, args, image, config, host, deadline);
        return Ok(());
    }
    image.discard(host, cancel_flag, deadline);
    let has_passed = ran?;
    if args.profile && !has_passed {
        warn!(log, "No profile"; "reason" => %NoProfile::NoPass);
    }
    Ok(())
}

/// Returns whether any iteration passed.
fn run_iterations(
    log: &Logger,
    args: &RunArgs,
    config: &crate::Config,
    host: &mut crate::jail::HostPreparation,
    image: &PreparedImage,
    deadline: JobDeadline,
) -> Result<bool, RunnerError> {
    let iter_count = args.iter.as_usize();
    let mut has_passed = false;
    for iteration in 0..iter_count {
        if crate::signal::stop_requested() {
            return Err(
                crate::error::ExecutionError::Canceled("run was canceled".to_owned()).into(),
            );
        }
        if deadline.remaining().is_zero() {
            return Err(crate::error::ExecutionError::Timeout(format!(
                "the run timed out after {}s, before iteration {}/{iter_count}",
                deadline.timeout().as_secs(),
                iteration + 1
            ))
            .into());
        }
        match image.execute(
            log,
            config,
            host,
            Some(crate::signal::stop_flag()),
            deadline,
        ) {
            Ok(output) => {
                print_product(&output);
                for counter in output.counters.iter().flatten() {
                    info!(log, "Guest counter";
                        "event" => ?counter.event,
                        "ring" => %counter.ring,
                        "value" => counter.value.0,
                        "raw" => u64::from(counter.raw),
                        "baseline" => u64::from(counter.baseline),
                    );
                }
                if output.exit_code != 0 && !args.allow_failure {
                    return Err(RunnerError::NonZeroExitCode(output.exit_code));
                }
                has_passed |= output.exit_code == 0;
            },
            Err(e) => {
                // A failure with no time left ends the run, since no later
                // iteration could run either.
                if args.allow_failure
                    && !crate::signal::stop_requested()
                    && !deadline.remaining().is_zero()
                {
                    warn!(log, "Iteration failed, skipped under allow_failure";
                        "iteration" => iteration + 1,
                        "iterations" => iter_count,
                        "error" => bencher_logger::capped(&e),
                    );
                    continue;
                }
                return Err(e);
            },
        }
    }
    Ok(has_passed)
}

/// Run the image once more for its profile. A run without one still succeeds, since its iterations
/// have their results, which a profile only explains.
fn run_profile(
    log: &Logger,
    args: &RunArgs,
    image: PreparedImage,
    config: &crate::Config,
    host: &mut crate::jail::HostPreparation,
    deadline: JobDeadline,
) {
    let cancel_flag = Some(crate::signal::stop_flag());
    let path = args.profile_output.as_path();
    let written = image
        .profile(log, config, host, cancel_flag, deadline)
        .and_then(|profile| write_profile(&profile.pprof, path));
    match written {
        Ok(bytes) => {
            info!(log, "Profile written"; "path" => path.as_str(), "bytes" => bytes);
        },
        Err(reason) => warn!(log, "No profile"; "reason" => bencher_logger::capped(&reason)),
    }
}

/// Writes the profile to a new file at `path`, or over the one there, and returns its length.
fn write_profile(profile: &FileRegion, path: &Utf8Path) -> Result<u64, NoProfile> {
    let write = || {
        let mut file = std::fs::File::create(path)?;
        std::io::copy(&mut profile.reader(0, profile.len()), &mut file)
    };
    write().map_err(|source| NoProfile::Write {
        path: path.to_owned(),
        source,
    })
}

/// A run chose its moment, so it warns but runs through a RAID sync or a
/// maintenance marker, and waits out only maintenance that holds the job lock.
#[cfg(target_os = "linux")]
fn wait_for_turn(
    log: &Logger,
) -> Result<Option<crate::job_lock::JobLock>, crate::error::LockError> {
    use bencher_json::runner::PauseReason;

    use crate::host::{SYSFS, md};
    use crate::maintenance::{RUN_DIR, marker_present};

    for reason in md::raid_reasons(&md::arrays(Utf8Path::new(SYSFS))) {
        if let PauseReason::Raid { array, action, .. } = reason {
            warn!(log, "Running during a RAID sync"; "array" => array, "action" => ?action);
        }
    }
    if marker_present(Path::new(RUN_DIR)) {
        warn!(log, "Running although host maintenance is due"; "path" => RUN_DIR);
    }
    crate::job_lock::JobLock::wait(log, crate::signal::stop_requested)
}

/// The benchmark's output is the product of `runner run`, so it goes out raw.
#[expect(
    clippy::print_stdout,
    clippy::print_stderr,
    reason = "the benchmark's output is the product of `runner run`"
)]
fn print_product(output: &RunOutput) {
    println!("{}", output.stdout);
    if !output.stderr.is_empty() {
        eprintln!("{}", output.stderr);
    }
}

/// What every iteration of a Job or a run executes, made ready once before
/// the first.
pub(crate) enum PreparedImage {
    /// Unpacked once, with init in place, for a new guest disk per iteration.
    #[cfg(target_os = "linux")]
    Sandboxed(crate::vm::GuestTree),
    /// Pulled once, and unpacked afresh for each iteration, since the command
    /// writes to its tree.
    Local(PulledImage),
}

impl PreparedImage {
    /// Pulls and parses the image, and with a sandbox unpacks it.
    pub(crate) fn prepare(
        log: &Logger,
        config: &crate::Config,
        host: &mut crate::jail::HostPreparation,
        cancel_flag: Option<&AtomicBool>,
        deadline: JobDeadline,
    ) -> Result<Self, RunnerError> {
        if cancel_flag.is_some_and(|flag| flag.load(Ordering::SeqCst)) {
            return Err(
                crate::error::ExecutionError::Canceled("job was canceled".to_owned()).into(),
            );
        }
        match config.sandbox {
            Some(bencher_json::Sandbox::Firecracker) => {
                #[cfg(target_os = "linux")]
                {
                    crate::vm::GuestTree::prepare(log, config, host, cancel_flag, deadline)
                        .map(Self::Sandboxed)
                }
                #[cfg(not(target_os = "linux"))]
                {
                    Err(crate::error::ConfigError::UnsupportedPlatform(
                        "Firecracker sandbox requires Linux with KVM support".to_owned(),
                    )
                    .into())
                }
            },
            // Not in the state directory, which a runner that needs no root may
            // have no right to.
            None => PulledImage::pull(
                log,
                config,
                host.leftovers(),
                Cutoff::local(cancel_flag, deadline),
                &std::env::temp_dir(),
            )
            .map(Self::Local),
        }
    }

    /// Removes the image and what was unpacked of it, and waits for that until
    /// the Job's cutoff.
    pub(crate) fn discard(
        self,
        host: &mut crate::jail::HostPreparation,
        cancel_flag: Option<&AtomicBool>,
        deadline: JobDeadline,
    ) {
        host.leftovers()
            .discard(Cutoff::local(cancel_flag, deadline), self);
    }

    /// Runs one iteration, which has only what is left of `deadline`.
    ///
    /// A `cancel_flag` set to `true` aborts the run at its next stage or while
    /// it waits for the VM.
    pub(crate) fn execute(
        &self,
        log: &Logger,
        config: &crate::Config,
        host: &mut crate::jail::HostPreparation,
        cancel_flag: Option<&AtomicBool>,
        deadline: JobDeadline,
    ) -> Result<RunOutput, RunnerError> {
        let output = match self {
            #[cfg(target_os = "linux")]
            Self::Sandboxed(tree) => {
                crate::vm::vm_execute(log, config, tree, host, cancel_flag, deadline)
            },
            Self::Local(image) => {
                crate::local::local_execute(log, config, image, host, cancel_flag, deadline)
            },
        }?;
        info!(log, "Command finished";
            "exit_code" => output.exit_code,
            "duration_ms" => u64::try_from(output.duration.as_millis()).unwrap_or(u64::MAX),
        );
        Ok(output)
    }

    /// Runs the image once more to profile its guest, within what is left of `deadline`. No result of
    /// that run is kept, and nothing that goes wrong with it says anything of another run. A profile of
    /// a command that failed there is one all the same.
    ///
    /// It is the last use of the image, which goes as with [`discard`](Self::discard), since its tree
    /// now asks every VM for a profile.
    #[cfg_attr(
        not(target_os = "linux"),
        expect(
            unused_variables,
            reason = "the VM executor that the config is for is Linux-only"
        )
    )]
    pub(crate) fn profile(
        self,
        log: &Logger,
        config: &crate::Config,
        host: &mut crate::jail::HostPreparation,
        cancel_flag: Option<&AtomicBool>,
        deadline: JobDeadline,
    ) -> Result<GuestProfile, NoProfile> {
        let profiled: Result<GuestProfile, NoProfile> = match &self {
            #[cfg(target_os = "linux")]
            Self::Sandboxed(tree) => {
                crate::vm::vm_profile(log, config, tree, host, cancel_flag, deadline)
            },
            Self::Local(_) => Err(NoProfile::NoSandbox),
        };
        self.discard(host, cancel_flag, deadline);
        let profile = profiled?;
        match &profile.exit_code {
            Ok(0) => {},
            Ok(exit_code) => warn!(log, "The profiled command failed"; "exit_code" => *exit_code),
            Err(reason) => {
                warn!(log, "The profiled command may not have finished";
                    "reason" => bencher_logger::capped(reason),
                );
            },
        }
        Ok(profile)
    }
}

/// An image pulled and parsed into a work directory, which lives as long as the
/// image and holds every tree unpacked from it, with its config and layer blobs
/// in the config's blob store or, without one, beside its manifests.
///
/// A clone holds a share of the work directory, for a step that works in it.
#[derive(Clone)]
pub(crate) struct PulledImage {
    work_dir: WorkDir,
    image_dir: Utf8PathBuf,
    store: BlobStore,
    oci_config: ResolvedOciConfig,
}

impl PulledImage {
    /// Resolves the image (a local path, or a pull from its registry) and
    /// parses its config, with its work directory in `parent`, until the cutoff
    /// at the latest.
    pub(crate) fn pull(
        log: &Logger,
        config: &crate::Config,
        leftovers: &mut Leftovers,
        cutoff: Cutoff<'_>,
        parent: &Path,
    ) -> Result<Self, RunnerError> {
        let (log, config, parent) = (log.clone(), config.clone(), parent.to_owned());
        let deadline = cutoff.deadline();
        leftovers.run_until(cutoff, "the image was pulled", move |should_stop| {
            Self::pull_into(&log, &config, deadline, &parent, should_stop)
        })
    }

    fn pull_into(
        log: &Logger,
        config: &crate::Config,
        deadline: JobDeadline,
        parent: &Path,
        should_stop: &AtomicBool,
    ) -> Result<Self, RunnerError> {
        let work_dir = WorkDir::create_in(log, parent)?;

        // The store is written only into a state directory the runner has taken.
        #[cfg(unix)]
        if config.blob_store.is_some() {
            crate::jail::StateDir::new(config.state_dir.clone())?.create()?;
        }
        let (image_dir, store) =
            resolve_oci_image(log, config, deadline, work_dir.path(), should_stop)?;

        info!(log, "Parsing OCI image config");
        let oci_image = bencher_oci::OciImage::parse_with_store(&image_dir, &store)?;
        let oci_config = resolve_oci_config(&oci_image, config)?;
        info!(log, "OCI image config";
            "command" => bencher_logger::capped(oci_config.command.join(" ")),
            "work_dir" => bencher_logger::capped(&oci_config.working_dir),
            "env_vars" => oci_config.env.len(),
        );

        Ok(Self {
            work_dir,
            image_dir,
            store,
            oci_config,
        })
    }

    /// Unpacks the image's layers, which hold at most `limit`, into `tree`, for a
    /// [step](crate::leftovers::Leftovers::run_until) that is told when it
    /// `should_stop`, and then leaves the tree in part.
    pub(crate) fn unpack(
        &self,
        log: &Logger,
        tree: &Utf8Path,
        limit: Option<LayersLimit>,
        should_stop: &AtomicBool,
    ) -> Result<Rootfs, RunnerError> {
        info!(log, "Unpacking OCI image"; "unpack_dir" => tree.as_str());
        Ok(bencher_oci::unpack_with_store(
            &self.image_dir,
            &self.store,
            tree,
            limit,
            &|| should_stop.load(Ordering::SeqCst),
        )?)
    }

    /// The work directory, removed with the last clone of the image.
    pub(crate) fn work_dir(&self) -> &WorkDir {
        &self.work_dir
    }

    /// Where the pull wrote the blobs it missed.
    #[cfg(target_os = "linux")]
    pub(crate) fn store_dir(&self) -> &Utf8Path {
        self.store.dir()
    }

    pub(crate) fn oci_config(&self) -> &ResolvedOciConfig {
        &self.oci_config
    }
}

/// Resolve the OCI image source of `config` to a local path, and the store its
/// config and layer blobs are in.
///
/// If the source is a local path that exists, returns it directly, with its
/// own blobs. If the source looks like a registry reference, pulls from the
/// registry into the provided `pull_dir`, with the blobs in the config's store
/// or, without one, beside the manifests in `pull_dir`. The pull counts against
/// the Job's `deadline`, and ends early once it `should_stop`.
fn resolve_oci_image(
    log: &Logger,
    config: &crate::Config,
    deadline: JobDeadline,
    pull_dir: &Utf8Path,
    should_stop: &AtomicBool,
) -> Result<(Utf8PathBuf, BlobStore), RunnerError> {
    let oci_image = config.oci_image.as_str();
    let path = Utf8Path::new(oci_image);

    // If it's a local path that exists, use it directly
    if path.exists() {
        info!(log, "Using a local OCI image"; "image" => bencher_logger::capped(oci_image));
        return Ok((path.to_owned(), BlobStore::of_layout(path)));
    }

    // Otherwise, treat as a registry reference
    info!(log, "Parsing registry reference"; "image" => bencher_logger::capped(oci_image));
    let image_ref = bencher_oci::ImageReference::parse(oci_image)
        .map_err(|e| bencher_oci::OciError::InvalidReference(e.to_string()))?;

    // Pull into the provided directory
    let image_dir = pull_dir.join("oci-image");
    let store = config
        .blob_store
        .clone()
        .unwrap_or_else(|| BlobStore::of_layout(&image_dir));

    // Pull from registry
    info!(log, "Pulling from registry"; "image" => bencher_logger::capped(image_ref.full_name()));

    // Create pull directory if it doesn't exist
    std::fs::create_dir_all(pull_dir)?;

    info!(log, "Registry client"; "authenticated" => config.token.is_some());
    let mut client = if let Some(token) = &config.token {
        bencher_oci::RegistryClient::with_token(token.as_ref())?
    } else {
        bencher_oci::RegistryClient::new()?
    }
    .with_scheme(config.registry_scheme)
    .with_timeout(deadline.remaining());

    let bencher_oci::PulledBlobs {
        reused,
        downloaded,
        bytes,
    } = client.pull_until(&image_ref, &image_dir, &store, &|| {
        should_stop.load(Ordering::SeqCst)
    })?;
    info!(log, "Image pulled";
        "image_dir" => image_dir.as_str(),
        "blob_store" => store.dir().as_str(),
        "blobs_reused" => reused,
        "blobs_downloaded" => downloaded,
        "bytes_downloaded" => bytes,
    );

    Ok((image_dir, store))
}

/// Resolved OCI image configuration (entrypoint, cmd, env, working directory).
#[derive(Clone)]
pub struct ResolvedOciConfig {
    /// The full command to execute (entrypoint + cmd merged).
    pub command: Vec<String>,
    /// The working directory from the OCI image config.
    pub working_dir: String,
    /// Environment variables (OCI image defaults merged with config overrides).
    pub env: Vec<(String, String)>,
}

/// Parse an OCI image config and resolve entrypoint, cmd, env, and working dir,
/// applying overrides from the runner `Config`.
///
/// Shared between `local.rs` (non-sandboxed) and `vm.rs` (Firecracker) to
/// avoid duplicating the Docker-style entrypoint/cmd merge semantics.
pub fn resolve_oci_config(
    oci_image: &bencher_oci::OciImage,
    config: &crate::Config,
) -> Result<ResolvedOciConfig, RunnerError> {
    // Apply entrypoint/cmd overrides (Config takes precedence over OCI image)
    let entrypoint = config
        .entrypoint
        .clone()
        .unwrap_or_else(|| oci_image.entrypoint());
    // Docker semantics: overriding entrypoint clears image CMD
    let cmd = if config.entrypoint.is_some() {
        config.cmd.clone().unwrap_or_default()
    } else {
        config.cmd.clone().unwrap_or_else(|| oci_image.cmd())
    };
    let command = if entrypoint.is_empty() {
        cmd
    } else {
        let mut c = entrypoint;
        c.extend(cmd);
        c
    };

    let working_dir = oci_image
        .working_dir()
        .filter(|w| !w.is_empty())
        .unwrap_or("/")
        .to_owned();

    // Apply env overrides (Config env merged on top of OCI env)
    let mut env = oci_image.env();
    if let Some(config_env) = &config.env {
        for (key, value) in config_env {
            env.retain(|(k, _)| k != key);
            env.push((key.clone(), value.clone()));
        }
    }
    if command.is_empty() {
        return Err(crate::error::ConfigError::MissingCommand.into());
    }

    Ok(ResolvedOciConfig {
        command,
        working_dir,
        env,
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use std::io::{self, Read as _, Write as _};
    use std::net::TcpListener;
    use std::sync::mpsc::{self, TryRecvError};
    use std::time::Instant;

    use super::*;

    /// What a failed run says that still has files.
    #[cfg(target_os = "linux")]
    const FILES_LEFT: &str = "Run failed, and its files are still being removed";

    // Kills a `runner run` that says why it failed only once all its files are gone, and one that exits
    // before they are.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_failed_run_says_why_before_it_waits_for_its_files_to_be_gone() {
        use crate::leftovers::tests::leave_files;

        let config = crate::Config::new("no reference");
        let messages = crate::log::Messages::default();
        let log = messages.logger();
        let mut host = crate::jail::HostPreparation::new();
        let (release, gone) = leave_files(host.leftovers());

        std::thread::scope(|scope| {
            let run = scope.spawn(|| run_on(&log, &failing_args(), &config, host));
            let started = Instant::now();
            while !messages.contains(FILES_LEFT) && started.elapsed() < Duration::from_secs(10) {
                std::thread::sleep(Duration::from_millis(5));
            }
            let has_ended = run.is_finished();
            drop(release);
            run.join().unwrap().unwrap_err();

            assert!(messages.contains(FILES_LEFT));
            assert!(!has_ended, "it left its files");
            assert!(gone.load(Ordering::SeqCst));
        });
    }

    // Kills the record of a run that failed and left no files, whether nothing at all is left of it or
    // only a step that holds none, for which no exit waits.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_failed_run_says_nothing_of_files_that_are_gone() {
        use crate::leftovers::tests::leave_bare_step;

        for has_step in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let config = local_image(dir.path());
            let messages = crate::log::Messages::default();
            let mut host = crate::jail::HostPreparation::new();
            let _never = has_step.then(|| leave_bare_step(host.leftovers()));

            run_on(&messages.logger(), &failing_args(), &config, host).unwrap_err();

            assert!(!messages.contains(FILES_LEFT), "a step: {has_step}");
        }
    }

    // Kills a run for a profile that waits past its cutoff until its image is removed.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_profile_out_of_time_does_not_wait_for_its_image_to_be_gone() {
        let dir = tempfile::tempdir().unwrap();
        let config = local_image(dir.path());
        let log = crate::log::discard();
        let over = JobDeadline::start(Duration::ZERO);
        let image = PreparedImage::Local(pulled(&config, dir.path()));
        let mut host = crate::jail::HostPreparation::new();
        let gate = host.leftovers().gate();
        let held = gate.lock();

        let profile = image.profile(&log, &config, &mut host, None, over);

        assert!(matches!(profile, Err(NoProfile::NoSandbox)), "{profile:?}");
        assert!(!host.leftovers().are_gone());
        drop(held);
    }

    /// For a run with time enough, of an image that cannot run.
    #[cfg(target_os = "linux")]
    fn failing_args() -> RunArgs {
        RunArgs {
            image: String::new(),
            token: None,
            vcpus: None,
            memory: None,
            disk: None,
            timeout_secs: u64::MAX,
            file_paths: None,
            max_output_size: None,
            max_file_count: None,
            max_symlinks: None,
            entrypoint: None,
            cmd: None,
            env: None,
            network: false,
            profile: false,
            profile_output: Utf8PathBuf::new(),
            iter: "1".parse().unwrap(),
            allow_failure: false,
            tuning: TuningConfig::disabled(),
            sandbox_log_level: crate::SandboxLogLevel::default(),
            sandbox: None,
            state_dir: Utf8PathBuf::new(),
            jail_user: crate::jail::JailUser::default(),
        }
    }

    /// Cuts a `run` of an image whose layer the disk holds, and returns the run's error. Fails if the run
    /// waits for the disk, if its files go while the unpacking still works in them, if the unpacking goes
    /// on once the disk lets it, or if the runner exits before the files are gone. A FIFO stands in for
    /// the layer, and holds the call that opens it until something writes to it.
    #[cfg(target_os = "linux")]
    pub(crate) fn cut_held_unpacking<R>(run: R) -> RunnerError
    where
        R: FnOnce(
                &crate::Config,
                PulledImage,
                &mut crate::jail::HostPreparation,
                JobDeadline,
            ) -> Result<(), RunnerError>
            + Send
            + 'static,
    {
        use nix::sys::stat::Mode;
        use nix::unistd::mkfifo;

        let dir = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let config = local_image(dir.path());
        let image = pulled(&config, work.path());
        // Each other blob is JSON.
        let layer = std::fs::read_dir(dir.path().join("blobs/sha256"))
            .unwrap()
            .map(|blob| blob.unwrap().path())
            .find(|blob| !std::fs::read(blob).unwrap().starts_with(b"{"))
            .unwrap();
        std::fs::remove_file(&layer).unwrap();
        mkfifo(&layer, Mode::S_IRWXU).unwrap();
        let (sender, ended) = mpsc::sync_channel(0);
        let (exit, exits) = mpsc::sync_channel::<()>(0);

        let runner = std::thread::spawn(move || {
            let mut host = crate::jail::HostPreparation::new();
            let soon = JobDeadline::start(Duration::from_millis(200));
            sender.send(run(&config, image, &mut host, soon)).unwrap();
            exits.recv().unwrap_err();
        });

        let ran = ended.recv_timeout(Duration::from_secs(10));
        let left = || std::fs::read_dir(work.path()).unwrap().count();
        let error = ran.expect("the layer held the run").unwrap_err();
        assert_eq!(left(), 1, "the files went beside the unpacking");
        drop(exit);
        // Far more than a pipe holds, so only an unpacking that goes on takes all of it.
        let len = 1 << 20;
        let mut rest = tar::Builder::new(Vec::new());
        let mut header = tar::Header::new_gnu();
        header.set_size(len);
        header.set_mode(0o644);
        rest.append_data(&mut header, "rest", io::repeat(0).take(len))
            .unwrap();
        let mut layer = std::fs::File::options().write(true).open(layer).unwrap();
        let fed = layer.write_all(&rest.into_inner().unwrap());
        assert_eq!(
            fed.map_err(|e| e.kind()),
            Err(io::ErrorKind::BrokenPipe),
            "it unpacked on after the cutoff"
        );
        runner.join().unwrap();
        assert_eq!(left(), 0, "the runner's exit left the files");
        error
    }

    /// For the image that this lays out in `dir`, with 1 file.
    #[cfg(target_os = "linux")]
    pub(crate) fn local_image(dir: &Path) -> crate::Config {
        let mut layer = tar::Builder::new(Vec::new());
        let mut header = tar::Header::new_gnu();
        header.set_size(0);
        header.set_mode(0o755);
        layer
            .append_data(&mut header, "bench", io::empty())
            .unwrap();
        local_image_of(dir, &layer.into_inner().unwrap(), "/bench", "/")
    }

    /// For the image of 1 `layer` that this lays out in `dir`, which runs `command` in `work_dir`.
    pub(crate) fn local_image_of(
        dir: &Path,
        layer: &[u8],
        command: &str,
        work_dir: &str,
    ) -> crate::Config {
        let config = serde_json::json!({ "Cmd": [command], "WorkingDir": work_dir });
        local_image_with(dir, layer, &config)
    }

    /// The same for an image with this `config`.
    fn local_image_with(dir: &Path, layer: &[u8], config: &serde_json::Value) -> crate::Config {
        let dir = Utf8Path::from_path(dir).unwrap();
        let blobs = dir.join("blobs/sha256");
        std::fs::create_dir_all(&blobs).unwrap();
        let put = |media_type: &str, bytes: &[u8]| {
            let digest = bencher_json::Sha256::compute(bytes).to_string();
            std::fs::write(blobs.join(&digest), bytes).unwrap();
            serde_json::json!({
                "mediaType": media_type,
                "digest": format!("sha256:{digest}"),
                "size": bytes.len(),
            })
        };
        let config = serde_json::json!({
            "architecture": "amd64",
            "os": "linux",
            "config": config,
            "rootfs": { "type": "layers", "diff_ids": [] },
        });
        let media_type = |kind| format!("application/vnd.oci.image.{kind}");
        let manifest = serde_json::json!({
            "schemaVersion": 2,
            "mediaType": media_type("manifest.v1+json"),
            "config": put(&media_type("config.v1+json"), config.to_string().as_bytes()),
            "layers": [put(&media_type("layer.v1.tar"), layer)],
        });
        let index = serde_json::json!({
            "schemaVersion": 2,
            "manifests": [put(&media_type("manifest.v1+json"), manifest.to_string().as_bytes())],
        });
        std::fs::write(dir.join("index.json"), index.to_string()).unwrap();
        std::fs::write(dir.join("oci-layout"), r#"{"imageLayoutVersion":"1.0.0"}"#).unwrap();
        crate::Config::new(dir.as_str())
    }

    /// The image, pulled with time enough, with its work directory in `parent`.
    pub(crate) fn pulled(config: &crate::Config, parent: &Path) -> PulledImage {
        PulledImage::pull(
            &crate::log::discard(),
            config,
            &mut Leftovers::default(),
            Cutoff::local(None, JobDeadline::start(Duration::MAX)),
            parent,
        )
        .unwrap()
    }

    /// What a run executes of an image with this config, as `change` asks for it.
    fn resolved(
        config: &serde_json::Value,
        change: impl FnOnce(crate::Config) -> crate::Config,
    ) -> ResolvedOciConfig {
        let dir = tempfile::tempdir().unwrap();
        let config = change(local_image_with(dir.path(), &[], config));
        pulled(&config, dir.path()).oci_config
    }

    // Kills an override that is ignored or added to what it replaces, an entrypoint of the CLI that keeps
    // the image's command, and a command that loses its entrypoint, its arguments, or their order.
    #[test]
    fn a_command_is_the_entrypoint_then_the_arguments_as_docker_has_them() {
        let words =
            |words: &str| -> Vec<String> { words.split_whitespace().map(str::to_owned).collect() };
        for (image, cli, expected) in [
            (("entry -a", "arg b"), (None, None), "entry -a arg b"),
            (("entry -a", ""), (None, None), "entry -a"),
            (("", "cmd arg"), (None, None), "cmd arg"),
            (("entry -a", "arg b"), (Some("new -n"), None), "new -n"),
            (("", "cmd arg"), (Some("new -n"), None), "new -n"),
            (("entry -a", "arg b"), (None, Some("c d")), "entry -a c d"),
            (("", "cmd arg"), (None, Some("c d")), "c d"),
            (
                ("entry -a", "arg b"),
                (Some("new -n"), Some("c d")),
                "new -n c d",
            ),
        ] {
            let config = serde_json::json!({ "Entrypoint": words(image.0), "Cmd": words(image.1) });

            let resolved = resolved(&config, |config| {
                config
                    .with_entrypoint_opt(cli.0.map(words))
                    .with_cmd_opt(cli.1.map(words))
            });

            assert_eq!(resolved.command, words(expected), "{image:?} with {cli:?}");
        }
    }

    // Kills a variable of the image that is lost, cut at a space or an equals sign, or left beside the one
    // that replaces it, and a working directory that is not the image's.
    #[test]
    fn a_command_has_the_images_variables_under_those_of_the_cli() {
        let pair = |key: &str, value: &str| (key.to_owned(), value.to_owned());
        let config = serde_json::json!({
            "Cmd": ["cmd"],
            "Env": ["KEPT=image", "REPLACED=image", "SPACED=a b", "WITH_EQ=k=v", "EMPTY="],
            "WorkingDir": "/work",
        });

        let run = resolved(&config, |config| {
            config.with_env([pair("REPLACED", "cli"), pair("ADDED", "cli")].into())
        });

        let mut env = run.env;
        env.sort();
        let expected = [
            pair("ADDED", "cli"),
            pair("EMPTY", ""),
            pair("KEPT", "image"),
            pair("REPLACED", "cli"),
            pair("SPACED", "a b"),
            pair("WITH_EQ", "k=v"),
        ];
        assert_eq!(env, expected);
        assert_eq!(run.working_dir, "/work");
        let without = serde_json::json!({ "Cmd": ["cmd"], "WorkingDir": "" });
        assert_eq!(resolved(&without, |config| config).working_dir, "/");
    }

    #[test]
    fn a_stalled_image_pull_ends_with_its_run() {
        // Kills a pull the Job's deadline or its cancel does not reach, which
        // leaves the runner blocked on a stalled registry rather than failing
        // the Job, and one that then goes on by itself, which holds the runner's
        // next Job and its exit. A slow machine may meet the deadline before the
        // registry stalls.
        const SOON: Duration = Duration::from_millis(750);
        let canceled = AtomicBool::new(false);
        for (timeout, expected) in [
            (
                SOON,
                "Execution error: Benchmark timeout: the timeout ran out before the image was pulled (timeout 750ms)",
            ),
            (
                Duration::from_hours(1),
                "Execution error: Benchmark canceled: job was canceled",
            ),
        ] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let config = crate::Config::new(format!("{}/bench:v1", listener.local_addr().unwrap()))
                .with_registry_scheme(bencher_oci::RegistryScheme::Http);
            let (release, released) = mpsc::sync_channel(0);
            let registry = std::thread::spawn(move || stall_first_response(&listener, &released));
            let started = Instant::now();
            let mut host = crate::jail::HostPreparation::new();

            let result = std::thread::scope(|scope| {
                if timeout > SOON {
                    scope.spawn(|| {
                        std::thread::sleep(SOON);
                        canceled.store(true, Ordering::SeqCst);
                    });
                }
                PreparedImage::prepare(
                    &crate::log::discard(),
                    &config,
                    &mut host,
                    Some(&canceled),
                    JobDeadline::start(timeout),
                )
                .map(drop)
            });
            // Its exit waits for the pull.
            drop(host);

            let elapsed = started.elapsed();
            drop(release);
            registry.join().unwrap();
            assert_eq!(result.unwrap_err().to_string(), expected);
            assert!(
                (SOON..Duration::from_secs(30)).contains(&elapsed),
                "{elapsed:?}"
            );
        }
    }

    // Kills a pull on the thread that has to end at the cutoff, which the disk can hold for seconds in
    // any call, and one whose files stay for good. A FIFO that nothing writes to stands in for the
    // image's index here, and holds the call that opens it.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_pull_that_the_disk_holds_ends_at_the_cutoff_and_leaves_nothing() {
        use nix::sys::stat::Mode;
        use nix::unistd::mkfifo;

        let dir = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let config = local_image(dir.path());
        let index = dir.path().join("index.json");
        std::fs::remove_file(&index).unwrap();
        mkfifo(&index, Mode::S_IRWXU).unwrap();
        let parent = work.path().to_owned();
        let (sender, ended) = mpsc::sync_channel(0);

        let runner = std::thread::spawn(move || {
            let soon = JobDeadline::start(Duration::from_millis(200));
            let cutoff = Cutoff::local(None, soon);
            let mut leftovers = Leftovers::default();
            let log = crate::log::discard();
            let image = PulledImage::pull(&log, &config, &mut leftovers, cutoff, &parent);
            sender.send(image.map(drop)).unwrap();
        });

        let ended = ended.recv_timeout(Duration::from_secs(10));
        assert_eq!(
            ended
                .expect("the index held the run")
                .unwrap_err()
                .to_string(),
            "Execution error: Benchmark timeout: the timeout ran out before the image was pulled (timeout 200ms)"
        );
        drop(std::fs::File::options().write(true).open(index).unwrap());
        runner.join().unwrap();
        assert_eq!(std::fs::read_dir(work.path()).unwrap().count(), 0);
    }

    /// Answers the first request with a body it never finishes, holding the
    /// connection open until `released`. A client that runs out of time hangs
    /// up on it, or never comes.
    fn stall_first_response(listener: &TcpListener, released: &mpsc::Receiver<()>) {
        listener.set_nonblocking(true).unwrap();
        let mut stream = loop {
            match listener.accept() {
                Ok((stream, _)) => break stream,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    if let Err(TryRecvError::Disconnected) = released.try_recv() {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(10));
                },
                Err(e) => panic!("accept failed: {e}"),
            }
        };
        stream.set_nonblocking(false).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        let mut head = Vec::new();
        let mut byte = [0];
        while !head.ends_with(b"\r\n\r\n") {
            if stream.read_exact(&mut byte).is_err() {
                return;
            }
            head.extend_from_slice(&byte);
        }
        drop(stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 1024\r\n\r\n{"));
        released.recv().unwrap_err();
    }
}
