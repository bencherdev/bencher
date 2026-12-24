use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use camino::{Utf8Path, Utf8PathBuf};
use slog::{Logger, info, warn};

use bencher_json::Iteration;
use bencher_oci::BlobStore;

use crate::JobDeadline;
use crate::artifact::FileRegion;
use crate::error::RunnerError;
use crate::profile::{GuestProfile, NoProfile};
use crate::tuning::{TuningConfig, preflight};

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

    let mut host = crate::jail::HostPreparation::new();

    // Like a Job's, the timeout spans every iteration, and the image is pulled
    // once for all of them.
    let deadline = JobDeadline::start(Duration::from_secs(args.timeout_secs));
    let iter_count = args.iter.as_usize();
    if iter_count == 0 {
        return Ok(());
    }
    let image = PreparedImage::prepare(
        log,
        &config,
        &mut host,
        Some(crate::signal::stop_flag()),
        deadline,
    )?;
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
            &config,
            &mut host,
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
    if args.profile {
        if has_passed {
            run_profile(log, args, &image, &config, &mut host, deadline);
        } else {
            warn!(log, "No profile"; "reason" => %NoProfile::NoPass);
        }
    }
    Ok(())
}

/// Run the image once more for its profile. A run without one still succeeds, since its iterations
/// have their results, which a profile only explains.
fn run_profile(
    log: &Logger,
    args: &RunArgs,
    image: &PreparedImage,
    config: &crate::Config,
    host: &mut crate::jail::HostPreparation,
    deadline: JobDeadline,
) {
    let cancel_flag = Some(crate::signal::stop_flag());
    let path = args.profile_output.as_path();
    let written = image
        .profile(log, config, host, cancel_flag, deadline)
        .and_then(|profile| write_profile(&profile, path));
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
    if marker_present(std::path::Path::new(RUN_DIR)) {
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
    #[cfg_attr(
        not(target_os = "linux"),
        expect(
            unused_variables,
            clippy::needless_pass_by_ref_mut,
            reason = "host preparation is Linux-only, as is the VM executor it prepares for"
        )
    )]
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
            None => PulledImage::pull(log, config, deadline).map(Self::Local),
        }
    }

    /// Runs one iteration, which has only what is left of `deadline`.
    ///
    /// A `cancel_flag` set to `true` aborts the run at its next stage or while
    /// it waits for the VM.
    #[cfg_attr(
        not(target_os = "linux"),
        expect(
            unused_variables,
            clippy::needless_pass_by_ref_mut,
            reason = "host preparation is Linux-only, as is the VM executor it prepares for"
        )
    )]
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
                crate::local::local_execute(log, config, image, cancel_flag, deadline)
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
    /// a command that failed there is one all the same, and only the log says that it failed.
    #[cfg_attr(
        not(target_os = "linux"),
        expect(
            unused_variables,
            clippy::needless_pass_by_ref_mut,
            reason = "host preparation is Linux-only, as is the VM executor it prepares for"
        )
    )]
    pub(crate) fn profile(
        &self,
        log: &Logger,
        config: &crate::Config,
        host: &mut crate::jail::HostPreparation,
        cancel_flag: Option<&AtomicBool>,
        deadline: JobDeadline,
    ) -> Result<FileRegion, NoProfile> {
        let GuestProfile { pprof, exit_code } = match self {
            #[cfg(target_os = "linux")]
            Self::Sandboxed(tree) => {
                crate::vm::vm_profile(log, config, tree, host, cancel_flag, deadline)
            },
            Self::Local(_) => Err(NoProfile::NoSandbox),
        }?;
        match exit_code {
            Ok(0) => {},
            Ok(exit_code) => warn!(log, "The profiled command failed"; "exit_code" => exit_code),
            Err(reason) => {
                warn!(log, "The profiled command may not have finished";
                    "reason" => bencher_logger::capped(&reason),
                );
            },
        }
        Ok(pprof)
    }
}

/// An image pulled and parsed into a temporary directory, which lives as long
/// as the image and holds every tree unpacked from it, with its config and
/// layer blobs in the config's blob store or, without one, beside its
/// manifests.
pub(crate) struct PulledImage {
    /// Held for RAII: dropping this removes the temporary directory.
    #[expect(dead_code, reason = "kept alive for RAII cleanup of temp directory")]
    temp_dir: tempfile::TempDir,
    work_dir: Utf8PathBuf,
    image_dir: Utf8PathBuf,
    store: BlobStore,
    oci_config: ResolvedOciConfig,
}

impl PulledImage {
    /// Resolves the image (a local path, or a pull from its registry) and
    /// parses its config.
    pub(crate) fn pull(
        log: &Logger,
        config: &crate::Config,
        deadline: JobDeadline,
    ) -> Result<Self, RunnerError> {
        let temp_dir = tempfile::tempdir().map_err(crate::error::ConfigError::TempDir)?;
        let work_dir = Utf8Path::from_path(temp_dir.path())
            .ok_or(crate::error::ConfigError::NonUtf8TempDir)?
            .to_path_buf();

        // The store is written only into a state directory the runner has taken.
        #[cfg(unix)]
        if config.blob_store.is_some() {
            crate::jail::StateDir::new(config.state_dir.clone())?.create()?;
        }
        let (image_dir, store) = resolve_oci_image(
            log,
            &config.oci_image,
            config.token.as_ref().map(AsRef::as_ref),
            config.registry_scheme,
            deadline,
            &work_dir,
            config.blob_store.as_ref(),
        )?;

        info!(log, "Parsing OCI image config");
        let oci_image = bencher_oci::OciImage::parse_with_store(&image_dir, &store)?;
        let oci_config = resolve_oci_config(&oci_image, config)?;
        info!(log, "OCI image config";
            "command" => bencher_logger::capped(oci_config.command.join(" ")),
            "work_dir" => bencher_logger::capped(&oci_config.working_dir),
            "env_vars" => oci_config.env.len(),
        );

        Ok(Self {
            temp_dir,
            work_dir,
            image_dir,
            store,
            oci_config,
        })
    }

    /// Unpacks the image's layers into `tree`.
    pub(crate) fn unpack(&self, log: &Logger, tree: &Utf8Path) -> Result<(), RunnerError> {
        info!(log, "Unpacking OCI image"; "unpack_dir" => tree.as_str());
        bencher_oci::unpack_with_store(&self.image_dir, &self.store, tree)?;
        Ok(())
    }

    /// The temporary directory, removed with the image.
    pub(crate) fn work_dir(&self) -> &Utf8Path {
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

/// Resolve an OCI image source to a local path, and the store its config and
/// layer blobs are in.
///
/// If the source is a local path that exists, returns it directly, with its
/// own blobs. If the source looks like a registry reference, pulls from the
/// registry into the provided `pull_dir`, with the blobs in `store` or, without
/// one, beside the manifests in `pull_dir`.
///
/// # Arguments
///
/// * `oci_image` - Local path or registry reference
/// * `token` - Optional JWT token for registry authentication
/// * `deadline` - The Job's deadline, which the pull counts against
/// * `pull_dir` - Directory to pull the index and manifests into
/// * `store` - Where config and layer blobs are kept across pulls, if anywhere
pub fn resolve_oci_image(
    log: &Logger,
    oci_image: &str,
    token: Option<&str>,
    scheme: bencher_oci::RegistryScheme,
    deadline: JobDeadline,
    pull_dir: &Utf8Path,
    store: Option<&BlobStore>,
) -> Result<(Utf8PathBuf, BlobStore), RunnerError> {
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
    let store = store
        .cloned()
        .unwrap_or_else(|| BlobStore::of_layout(&image_dir));

    // Pull from registry
    info!(log, "Pulling from registry"; "image" => bencher_logger::capped(image_ref.full_name()));

    // Create pull directory if it doesn't exist
    std::fs::create_dir_all(pull_dir)?;

    info!(log, "Registry client"; "authenticated" => token.is_some());
    let mut client = if let Some(t) = token {
        bencher_oci::RegistryClient::with_token(t)?
    } else {
        bencher_oci::RegistryClient::new()?
    }
    .with_scheme(scheme)
    .with_timeout(deadline.remaining());

    let bencher_oci::PulledBlobs {
        reused,
        downloaded,
        bytes,
    } = client.pull(&image_ref, &image_dir, &store)?;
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
mod tests {
    use std::io::{self, Read as _, Write as _};
    use std::net::TcpListener;
    use std::sync::mpsc::{self, TryRecvError};
    use std::time::Instant;

    use super::*;

    #[test]
    fn a_stalled_image_pull_fails_the_run_at_its_deadline() {
        // Kills a pull the Job's deadline does not reach, which leaves the
        // runner blocked on a stalled registry rather than failing the Job.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let config = crate::Config::new(format!("{}/bench:v1", listener.local_addr().unwrap()))
            .with_registry_scheme(bencher_oci::RegistryScheme::Http);
        let (release, released) = mpsc::sync_channel(0);
        let registry = std::thread::spawn(move || stall_first_response(&listener, &released));
        let started = Instant::now();

        let result = PreparedImage::prepare(
            &crate::log::discard(),
            &config,
            &mut crate::jail::HostPreparation::new(),
            None,
            JobDeadline::start(Duration::from_millis(750)),
        )
        .map(drop);

        let elapsed = started.elapsed();
        drop(release);
        assert!(
            registry.join().unwrap(),
            "the run never reached the registry"
        );
        assert!(
            matches!(
                result,
                Err(RunnerError::Oci(bencher_oci::OciError::PullTimeout(_)))
            ),
            "{result:?}"
        );
        assert!(elapsed < Duration::from_secs(30), "{elapsed:?}");
    }

    /// Answers the first request with a body it never finishes, holding the
    /// connection open until `released`, and returns whether a request came.
    fn stall_first_response(listener: &TcpListener, released: &mpsc::Receiver<()>) -> bool {
        listener.set_nonblocking(true).unwrap();
        let mut stream = loop {
            match listener.accept() {
                Ok((stream, _)) => break stream,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    if let Err(TryRecvError::Disconnected) = released.try_recv() {
                        return false;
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
            stream.read_exact(&mut byte).unwrap();
            head.extend_from_slice(&byte);
        }
        stream
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 1024\r\n\r\n{")
            .unwrap();
        released.recv().unwrap_err();
        true
    }
}
