//! Non-sandboxed host execution — runs commands directly on the host system.
//!
//! # Trust Model
//!
//! Non-sandboxed mode is intended for **trusted workloads only**. The benchmark
//! process runs with full host privileges — there is no filesystem sandboxing
//! and no network restrictions. The OCI image layers are unpacked to a temporary
//! directory and the command executes from there. The host environment is cleared
//! and only OCI-derived environment variables are set.
//!
//! The `--danger-allow-no-sandbox` flag on `runner up` (or omitting `--sandbox`
//! on `runner run`) gates this mode to prevent accidental use.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use bencher_oci::Rootfs;
use camino::Utf8PathBuf;
use slog::{Logger, info, warn};

use crate::JobDeadline;
use crate::artifact::{ArtifactFile, FileRegion};
use crate::cutoff::Cutoff;
use crate::error::RunnerError;
use crate::jail::HostPreparation;
use crate::local_isolation::LocalIsolation;
use crate::metrics::RunMetrics;
use crate::run::{PulledImage, RunOutput};
use crate::work_dir::WorkDir;

/// Execute a single benchmark run locally on the host system.
///
/// Unpacks the pulled image into a tree of the run's own, then runs the
/// command directly via `std::process::Command` from that tree, until
/// `deadline`. No sandboxing is applied.
pub fn local_execute(
    log: &Logger,
    config: &crate::Config,
    image: &PulledImage,
    host: &mut HostPreparation,
    cancel_flag: Option<&AtomicBool>,
    deadline: JobDeadline,
) -> Result<RunOutput, RunnerError> {
    info!(log, "Executing benchmark run, non-sandboxed";
        "image" => bencher_logger::capped(&config.oci_image),
        "timeout_secs" => config.timeout_secs,
    );

    // The command writes to its tree and its output files are collected from
    // it, so no tree outlives its run and no two runs share one.
    let cutoff = Cutoff::local(cancel_flag, deadline);
    let (tree_dir, rootfs) = host
        .leftovers()
        .run_until(cutoff, "the image was unpacked", {
            let (log, image) = (log.clone(), image.clone());
            move |should_stop| {
                let tree_dir = WorkDir::create_in(&log, image.work_dir().path().as_std_path())?;
                let rootfs =
                    image.unpack(&log, &tree_dir.path().join("rootfs"), None, should_stop)?;
                Ok((tree_dir, rootfs))
            }
        })?;
    let ran = execute_in(log, config, image, &rootfs, host, cancel_flag, deadline);
    host.leftovers().discard(cutoff, tree_dir);
    ran
}

/// Runs the image's command from its unpacked `rootfs`.
#[cfg_attr(
    not(target_os = "linux"),
    expect(
        unused_variables,
        clippy::needless_pass_by_ref_mut,
        reason = "only Linux flushes the run's files, and keeps what a flush leaves"
    )
)]
fn execute_in(
    log: &Logger,
    config: &crate::Config,
    image: &PulledImage,
    rootfs: &Rootfs,
    host: &mut HostPreparation,
    cancel_flag: Option<&AtomicBool>,
    deadline: JobDeadline,
) -> Result<RunOutput, RunnerError> {
    // A cancel during the unpack ends the job here rather than after a spawn.
    if cancel_flag.is_some_and(|flag| flag.load(Ordering::SeqCst)) {
        return Err(crate::error::ExecutionError::Canceled("job was canceled".to_owned()).into());
    }
    // As on the VM path, so the writeback of the tree and of the blobs the
    // pull wrote never runs during the run.
    #[cfg(target_os = "linux")]
    crate::flush::flush_until(
        log,
        vec![
            image.work_dir().path().to_owned(),
            image.store_dir().to_owned(),
        ],
        Cutoff::local(cancel_flag, deadline),
        host.leftovers(),
    )?;
    let oci_config = image.oci_config();

    // Execute command from the unpacked rootfs
    info!(log, "Running the command on the host");

    let Some(program) = oci_config.command.first() else {
        return Err(crate::error::ConfigError::MissingCommand.into());
    };
    let args = oci_config.command.get(1..).unwrap_or_default();

    // Resolve program path within the unpacked rootfs.
    // Absolute paths are resolved directly; relative/bare names are searched
    // in PATH directories (mirroring how a container runtime resolves commands).
    let resolved_program = resolve_program(program, &oci_config.env, rootfs, config.max_symlinks)?;

    let mut cmd = Command::new(resolved_program);
    cmd.args(args);
    cmd.stdout(std::process::Stdio::piped());
    cmd.stderr(std::process::Stdio::piped());

    // Clear parent env and set only OCI-derived variables
    cmd.env_clear();
    for (key, value) in &oci_config.env {
        cmd.env(key, value);
    }

    // Set working directory inside the unpacked rootfs.
    // Resolve symlinks within the rootfs context to avoid escaping.
    match rootfs.resolve(Path::new(&oci_config.working_dir), config.max_symlinks) {
        Ok(resolved_cwd) => cmd.current_dir(resolved_cwd),
        Err(err) => {
            warn!(log, "Working directory unresolved, running from the rootfs";
                "work_dir" => bencher_logger::capped(&oci_config.working_dir),
                "error" => bencher_logger::capped(&err),
            );
            cmd.current_dir(rootfs.path())
        },
    };

    // Isolate the benchmark on the benchmark cores (cgroup cpuset with a
    // CPU affinity fallback), mirroring the Firecracker path. Best-effort:
    // failures degrade to no isolation with a warning.
    let isolation = LocalIsolation::prepare(log, config.cpu_layout.as_ref());
    isolation.configure_command(&mut cmd);

    let start = Instant::now();
    // No metrics are emitted on spawn failure: nothing ran, so there is
    // no wall clock or cgroup usage to report.
    let child = spawn_in_time(&mut cmd, program, deadline)?;

    let output = match wait_with_timeout(child, deadline, cancel_flag) {
        Ok(output) => output,
        Err(e) => {
            let timed_out = matches!(
                e,
                RunnerError::Execution(crate::error::ExecutionError::Timeout(_))
            );
            // Reap any grandchildren the direct-child kill missed before
            // reading metrics and removing the cgroup.
            isolation.kill_all();
            log_run_metrics(log, start.elapsed(), timed_out, &isolation);
            return Err(e);
        },
    };
    let duration = output.exited.duration_since(start);
    log_run_metrics(log, duration, false, &isolation);

    // Collect output files from the unpacked rootfs
    let output_files = collect_output_files(
        log,
        config.file_paths.as_deref(),
        rootfs,
        config.max_symlinks,
    );

    // Opened before the tree goes, so each stays readable for its upload.
    let artifacts = collect_artifacts(&config.artifact_paths, rootfs, config.max_symlinks);

    Ok(RunOutput {
        exit_code: output.exit_code,
        stdout: output.stdout,
        stderr: output.stderr,
        output_files,
        duration,
        artifacts,
        counters: None,
    })
}

/// Spawns the benchmark only with time left on `deadline`, as no VM boots
/// without it.
fn spawn_in_time(
    cmd: &mut Command,
    program: &str,
    deadline: JobDeadline,
) -> Result<std::process::Child, RunnerError> {
    if deadline.remaining().is_zero() {
        return Err(crate::error::ExecutionError::Timeout(format!(
            "the timeout ran out before the process started (timeout {:?})",
            deadline.timeout()
        ))
        .into());
    }
    cmd.spawn().map_err(|e| {
        crate::error::ConfigError::BinaryNotFound {
            name: program.to_owned(),
            hint: format!("Failed to spawn process: {e}"),
        }
        .into()
    })
}

/// Reads cgroup metrics before the isolation (and with it the cgroup) is
/// dropped.
fn log_run_metrics(log: &Logger, elapsed: Duration, timed_out: bool, isolation: &LocalIsolation) {
    let run_metrics = RunMetrics {
        wall_clock_ms: u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX),
        timed_out,
        transport: "local".to_owned(),
        cgroup: isolation.read_metrics(),
    };
    info!(log, "Run metrics"; &run_metrics);
}

/// Output from waiting on a child process.
struct WaitOutput {
    exit_code: i32,
    stdout: String,
    stderr: String,
    /// Taken as the wait returns, not at the next poll.
    exited: Instant,
}

/// Wait for a child process with timeout and cancellation support.
///
/// Spawns a background thread to call `wait_with_output`. The main thread
/// polls for timeout or cancellation, killing the child process if either
/// triggers. On timeout/cancel the thread is joined to ensure cleanup.
fn wait_with_timeout(
    child: std::process::Child,
    deadline: JobDeadline,
    cancel_flag: Option<&AtomicBool>,
) -> Result<WaitOutput, RunnerError> {
    // Acquire a handle to the child process before the thread consumes it.
    // On Linux, this attempts to use pidfd_open for a race-free handle;
    // on other platforms (or old kernels) it falls back to the raw PID.
    let child_handle = ChildHandle::new(&child);
    let had = deadline.remaining();

    let handle = std::thread::spawn(move || (child.wait_with_output(), Instant::now()));

    // Poll for completion, timeout, or cancellation
    loop {
        if handle.is_finished() {
            break;
        }

        if deadline.remaining().is_zero() {
            child_handle.kill();
            drop(handle.join());
            return Err(crate::error::ExecutionError::Timeout(format!(
                "process did not complete within the {had:.1?} it had"
            ))
            .into());
        }

        if let Some(flag) = cancel_flag
            && flag.load(Ordering::SeqCst)
        {
            child_handle.kill();
            drop(handle.join());
            return Err(
                crate::error::ExecutionError::Canceled("job was canceled".to_owned()).into(),
            );
        }

        std::thread::sleep(Duration::from_millis(100));
    }

    let (output, exited) = handle.join().map_err(|panic| {
        let msg = panic
            .downcast_ref::<&str>()
            .copied()
            .or_else(|| panic.downcast_ref::<String>().map(String::as_str))
            .unwrap_or("unknown panic");
        std::io::Error::other(format!("child thread panicked: {msg}"))
    })?;
    let output = output?;

    let exit_code = output.status.code().unwrap_or_else(|| {
        #[cfg(unix)]
        {
            use std::os::unix::process::ExitStatusExt as _;
            output.status.signal().map_or(-1, |sig| 128 + sig)
        }
        #[cfg(not(unix))]
        {
            -1
        }
    });
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();

    Ok(WaitOutput {
        exit_code,
        stdout,
        stderr,
        exited,
    })
}

/// Handle to a child process for race-free killing.
///
/// On Linux, attempts to open a pidfd via `pidfd_open` for a stable process
/// reference that is immune to PID reuse. Falls back to raw PID if the
/// syscall is unavailable (kernels < 5.3).
///
/// On non-Linux platforms, always uses the raw PID.
struct ChildHandle {
    pid: u32,
    /// File descriptor from `pidfd_open` (Linux only). `-1` means unavailable.
    #[cfg(target_os = "linux")]
    pidfd: i32,
}

impl ChildHandle {
    /// Create a new handle from a live child process.
    fn new(child: &std::process::Child) -> Self {
        let pid = child.id();
        #[cfg(target_os = "linux")]
        {
            // SAFETY: pidfd_open takes a valid PID and flags=0.
            // If unsupported, returns -1 and we fall back to raw PID.
            // The return value is a file descriptor (small int) or -1, so
            // truncation from c_long to i32 is safe.
            #[expect(
                unsafe_code,
                clippy::cast_possible_wrap,
                clippy::cast_possible_truncation,
                reason = "pidfd_open syscall requires unsafe FFI; PID fits in i32"
            )]
            // SAFETY: `SYS_pidfd_open` is a valid syscall on Linux 5.3+.
            // If unsupported, it returns -1 and we fall back to raw PID.
            let pidfd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid as i32, 0) } as i32;
            Self { pid, pidfd }
        }
        #[cfg(not(target_os = "linux"))]
        {
            Self { pid }
        }
    }

    /// Send SIGKILL to the child process. Best-effort; errors are silently
    /// ignored because the process may have already exited.
    fn kill(&self) {
        #[cfg(target_os = "linux")]
        {
            if self.pidfd >= 0 {
                // SAFETY: pidfd_send_signal sends a signal via the stable fd.
                // If the process has already exited the fd is still valid but
                // the call returns ESRCH, which we ignore.
                #[expect(unsafe_code, reason = "pidfd_send_signal requires unsafe FFI")]
                unsafe {
                    libc::syscall(
                        libc::SYS_pidfd_send_signal,
                        self.pidfd,
                        libc::SIGKILL,
                        std::ptr::null::<libc::siginfo_t>(),
                        0,
                    );
                }
                return;
            }
            #[expect(
                unsafe_code,
                clippy::cast_possible_wrap,
                reason = "libc::kill requires unsafe FFI; PID fits in i32"
            )]
            // SAFETY: Fall back to kill-by-PID. We send SIGKILL to a known
            // child PID; if already exited, returns ESRCH (harmless).
            unsafe {
                libc::kill(self.pid as i32, libc::SIGKILL);
            }
        }
        #[cfg(all(unix, not(target_os = "linux")))]
        {
            #[expect(
                unsafe_code,
                clippy::cast_possible_wrap,
                reason = "libc::kill requires unsafe FFI; PID fits in i32"
            )]
            // SAFETY: We send SIGKILL to a known child PID. If the process has
            // already exited the call is harmless (returns ESRCH).
            unsafe {
                libc::kill(self.pid as i32, libc::SIGKILL);
            }
        }
        #[cfg(not(unix))]
        {
            // On Windows, `taskkill /F /PID <pid>` forcefully terminates.
            drop(
                std::process::Command::new("taskkill")
                    .args(["/F", "/PID", &self.pid.to_string()])
                    .output(),
            );
        }
    }
}

#[cfg(target_os = "linux")]
impl Drop for ChildHandle {
    fn drop(&mut self) {
        if self.pidfd >= 0 {
            // SAFETY: Closing our owned file descriptor.
            #[expect(unsafe_code, reason = "closing owned pidfd requires unsafe FFI")]
            unsafe {
                libc::close(self.pidfd);
            }
        }
    }
}

/// Default PATH used when the OCI image does not specify one.
const DEFAULT_PATH: &str = "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin";

/// Resolve a program name to a path within the unpacked rootfs.
///
/// - Absolute paths (e.g. `/bin/sh`) are resolved directly within the rootfs.
/// - Bare names (e.g. `echo`) are searched in each PATH directory within the
///   rootfs, mirroring how a container runtime resolves commands.
fn resolve_program(
    program: &str,
    env: &[(String, String)],
    rootfs: &Rootfs,
    max_symlinks: u32,
) -> Result<PathBuf, RunnerError> {
    if program.contains('/') {
        // Absolute or relative path, resolved directly
        return rootfs
            .resolve(Path::new(program), max_symlinks)
            .map_err(|e| {
                crate::error::ConfigError::BinaryNotFound {
                    name: program.to_owned(),
                    hint: e.to_string(),
                }
                .into()
            });
    }

    // Bare command name, searched in the PATH directories within the rootfs
    let path_val = env
        .iter()
        .find(|(k, _)| k == "PATH")
        .map_or(DEFAULT_PATH, |(_, v)| v.as_str());

    path_val
        .split(':')
        .find_map(|dir| {
            rootfs
                .resolve(&Path::new(dir).join(program), max_symlinks)
                .ok()
        })
        .ok_or_else(|| {
            crate::error::ConfigError::BinaryNotFound {
                name: program.to_owned(),
                hint: format!("not found in PATH directories within rootfs (PATH={path_val})"),
            }
            .into()
        })
}

/// Collect output files from the unpacked rootfs.
///
/// OCI file paths are specified relative to the container root, which is how
/// they are resolved.
fn collect_output_files(
    log: &Logger,
    file_paths: Option<&[Utf8PathBuf]>,
    rootfs: &Rootfs,
    max_symlinks: u32,
) -> Option<Vec<(Utf8PathBuf, Vec<u8>)>> {
    let paths = file_paths?;

    let mut files = Vec::with_capacity(paths.len());
    for path in paths {
        let resolved = match rootfs.resolve(path.as_std_path(), max_symlinks) {
            Ok(p) => p,
            Err(e) => {
                warn!(log, "Output file unresolved";
                    "path" => bencher_logger::capped(path),
                    "error" => bencher_logger::capped(&e),
                );
                continue;
            },
        };
        match std::fs::read(resolved) {
            Ok(contents) => {
                files.push((path.clone(), contents));
            },
            Err(e) => {
                warn!(log, "Output file unreadable";
                    "path" => bencher_logger::capped(path),
                    "error" => %e,
                );
            },
        }
    }

    if files.is_empty() { None } else { Some(files) }
}

/// Opens each declared artifact in the unpacked rootfs, resolved as an output
/// file is, or names why it cannot.
fn collect_artifacts(
    artifact_paths: &[Utf8PathBuf],
    rootfs: &Rootfs,
    max_symlinks: u32,
) -> Vec<ArtifactFile> {
    artifact_paths
        .iter()
        .map(|path| {
            let contents = rootfs
                .resolve(path.as_std_path(), max_symlinks)
                .map_err(|e| format!("Failed to resolve the file: {e}"))
                .and_then(|resolved| {
                    std::fs::File::open(resolved)
                        .and_then(FileRegion::whole)
                        .map_err(|e| format!("Failed to open the file: {e}"))
                });
            ArtifactFile {
                path: path.clone(),
                contents,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::io::Read as _;

    use camino::Utf8PathBuf;

    use super::*;
    use crate::deadline::timeout_message::assert_names_the_time_left;
    use crate::error::ExecutionError;
    use crate::run::tests::local_image_of;
    #[cfg(target_os = "linux")]
    use crate::run::tests::{cut_held_unpacking, local_image};

    // Kills a run that waits past its cutoff until its tree is removed.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_run_out_of_time_does_not_wait_for_its_tree_to_be_gone() {
        let dir = tempfile::tempdir().unwrap();
        let config = local_image(dir.path());
        let log = crate::log::discard();
        let in_time = JobDeadline::start(Duration::MAX);
        let image = PulledImage::pull(&log, &config, in_time, dir.path()).unwrap();
        let mut host = HostPreparation::new();
        let gate = host.leftovers().gate();
        let held = gate.lock();

        // Longer until the image is unpacked in time, however slow the disk. Its command cannot run.
        let has_left = (0..10).any(|doublings| {
            let soon = JobDeadline::start(Duration::from_millis(100 << doublings));
            local_execute(&log, &config, &image, &mut host, None, soon).unwrap_err();
            !host.leftovers().are_gone()
        });

        assert!(has_left);
        drop(held);
    }

    // Kills an unpacking on the thread that has to end at the cutoff, and one whose image is removed while
    // it still unpacks.
    #[cfg(target_os = "linux")]
    #[test]
    fn an_unpacking_that_the_disk_holds_ends_at_the_cutoff_and_leaves_nothing() {
        let error = cut_held_unpacking(|config, image, host, deadline| {
            let log = crate::log::discard();
            let ran = local_execute(&log, config, &image, host, None, deadline);
            let cutoff = Cutoff::local(None, deadline);
            host.leftovers().discard(cutoff, image);
            ran.map(drop)
        });

        assert_eq!(
            error.to_string(),
            "Execution error: Benchmark timeout: the timeout ran out before the image was unpacked (timeout 200ms)"
        );
    }

    #[test]
    fn no_process_starts_once_the_timeout_has_run_out() {
        // Prevents spawning the benchmark on the host with no time left, where
        // it runs unsandboxed until the first timeout poll kills it.
        let mut cmd = Command::new("true");

        let result = spawn_in_time(&mut cmd, "true", JobDeadline::start(Duration::ZERO));

        assert!(
            matches!(
                result,
                Err(RunnerError::Execution(ExecutionError::Timeout(_)))
            ),
            "a process with no time left is never spawned, got: {result:?}"
        );
    }

    #[test]
    fn a_timeout_names_the_time_the_process_had_not_the_whole_timeout() {
        // Kills a message that names the whole timeout, which under a Job's
        // budget says "within 2s" of a process that had a fraction of it, and
        // one that names any fixed time, which two processes with different
        // times left cannot share.
        let sooner = JobDeadline::start(Duration::from_millis(600));
        let later = JobDeadline::start(Duration::from_millis(1200));
        std::thread::sleep(Duration::from_millis(300));

        for deadline in [sooner, later] {
            let (mut waited_on, line) = std::io::pipe().unwrap();
            // The wait closes the process's input as it begins, and the process
            // then writes a line.
            let child = Command::new("sh")
                .args(["-c", "read closed; echo; exec sleep 10"])
                .stdin(std::process::Stdio::piped())
                .stdout(line)
                .spawn()
                .unwrap();
            let before = deadline.remaining();
            let after = std::thread::spawn(move || {
                // Nothing comes from a process killed before its line.
                drop(waited_on.read(&mut [0]));
                deadline.remaining()
            });

            let Err(error) = wait_with_timeout(child, deadline, None) else {
                panic!("the process must time out");
            };
            let after = after.join().unwrap();

            let RunnerError::Execution(ExecutionError::Timeout(message)) = error else {
                panic!("the process must time out, got: {error}");
            };
            assert_names_the_time_left(&message, after..=before);
        }
    }

    #[test]
    fn a_process_has_only_the_time_left_not_the_whole_timeout() {
        // Kills a wait that gives the process the whole timeout again, which
        // runs a benchmark past the time the server gave the Job. The process
        // outlasts a stall of up to 4 seconds, so a wait late by less passes.
        let child = Command::new("sleep").arg("4").spawn().unwrap();
        let deadline = JobDeadline::passed(Duration::from_mins(1));

        let result = wait_with_timeout(child, deadline, None).map(|output| output.exit_code);

        assert!(
            matches!(
                result,
                Err(RunnerError::Execution(ExecutionError::Timeout(_)))
            ),
            "a process still up at its deadline must time out, got: {result:?}"
        );
    }

    #[test]
    fn a_process_that_times_out_is_logged_as_timed_out() {
        // Kills a run on the host whose metrics call its timeout an end of its own.
        const BENCH: &[u8] = b"#!/bin/sh\nexec sleep 60\n";
        let dir = tempfile::tempdir().unwrap();
        let mut layer = tar::Builder::new(Vec::new());
        let mut header = tar::Header::new_gnu();
        header.set_size(BENCH.len() as u64);
        header.set_mode(0o755);
        layer.append_data(&mut header, "bench", BENCH).unwrap();
        let config = local_image_of(dir.path(), &layer.into_inner().unwrap(), "/bench", "/");
        let log = crate::log::discard();
        let in_time = JobDeadline::start(Duration::from_mins(10));
        let image = PulledImage::pull(&log, &config, in_time, dir.path()).unwrap();

        // Longer until the process starts in time, since its files are flushed first, however slow the disk.
        let timed_out = (0..7).find_map(|doublings| {
            let messages = crate::log::Messages::default();
            local_execute(
                &messages.logger(),
                &config,
                &image,
                &mut HostPreparation::new(),
                None,
                JobDeadline::start(Duration::from_millis(500 << doublings)),
            )
            .unwrap_err();
            messages.field("Run metrics", "timed_out")
        });

        assert_eq!(timed_out.as_deref(), Some("true"));
    }

    #[test]
    fn output_files_are_collected_in_the_declared_order() {
        let dir = tempfile::tempdir().unwrap();
        let rootfs = Rootfs::open(dir.path()).unwrap();
        // Descending, and enough files that neither a sorted nor a hashed order matches.
        let declared: Vec<Utf8PathBuf> = (0..32)
            .rev()
            .map(|n| Utf8PathBuf::from(format!("/{n}.out")))
            .collect();
        for path in &declared {
            let name = path.as_str().trim_start_matches('/');
            std::fs::write(rootfs.path().join(name), b"x").unwrap();
        }

        let collected =
            collect_output_files(&crate::log::discard(), Some(&declared), &rootfs, 0).unwrap();

        let paths: Vec<Utf8PathBuf> = collected.into_iter().map(|(path, _)| path).collect();
        assert_eq!(paths, declared);
    }

    #[test]
    fn a_run_uses_the_files_of_its_image_and_none_of_the_host() {
        // Kills a program, a working directory, an output file, or an artifact
        // taken from where a link of the image leads on the host.
        use std::io::Read as _;

        let dir = tempfile::tempdir().unwrap();
        let host = dir.path().canonicalize().unwrap().join("host");
        std::fs::create_dir(&host).unwrap();
        let mut layer = tar::Builder::new(Vec::new());
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(tar::EntryType::Symlink);
        header.set_size(0);
        layer.append_link(&mut header, "link", &host).unwrap();
        // The same names on both sides of the link, so only the contents tell.
        for (name, contents) in [
            ("bench", "#!/bin/sh\nread -r here < here\necho \"$here\"\n"),
            ("here", "image\n"),
            ("out", "image\n"),
        ] {
            let mut header = tar::Header::new_gnu();
            header.set_size(contents.len() as u64);
            header.set_mode(0o755);
            layer
                .append_data(&mut header, format!("link/{name}"), contents.as_bytes())
                .unwrap();
            std::fs::write(host.join(name), "host\n").unwrap();
        }
        let layer = layer.into_inner().unwrap();
        let config = local_image_of(dir.path(), &layer, "/link/bench", "/link")
            .with_file_paths(vec!["/link/out".into()])
            .with_artifact_paths(vec!["/link/out".into()]);
        let deadline = JobDeadline::start(Duration::from_mins(10));
        let image =
            PulledImage::pull(&crate::log::discard(), &config, deadline, dir.path()).unwrap();

        let output = local_execute(
            &crate::log::discard(),
            &config,
            &image,
            &mut HostPreparation::new(),
            None,
            deadline,
        )
        .unwrap();

        assert_eq!(output.stdout, "image\n", "{}", output.stderr);
        assert_eq!(
            output.output_files,
            Some(vec![("/link/out".into(), b"image\n".to_vec())])
        );
        let mut artifact = String::new();
        let region = output.artifacts[0].contents.as_ref().unwrap();
        region.reader(0, 16).read_to_string(&mut artifact).unwrap();
        assert_eq!(artifact, "image\n");
    }

    #[test]
    fn a_program_is_searched_for_in_the_image_alone() {
        // Kills a search that looks for the program where a link of the image
        // leads on the host, which misses one that only the image has and stops
        // at one that only the host has.
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().unwrap();
        let host_only = dir.path().join("host");
        std::fs::create_dir(&host_only).unwrap();
        std::fs::write(host_only.join("tool"), "host").unwrap();
        let root = dir.path().join("rootfs");
        std::fs::create_dir_all(root.join("opt/image")).unwrap();
        std::fs::write(root.join("opt/image/tool"), "image").unwrap();
        symlink(&host_only, root.join("first")).unwrap();
        symlink("/opt/image", root.join("second")).unwrap();
        let rootfs = Rootfs::open(&root).unwrap();
        let env = [("PATH".to_owned(), "/first::/second".to_owned())];

        let program = resolve_program("tool", &env, &rootfs, 40).unwrap();

        assert_eq!(program, rootfs.path().join("opt/image/tool"));
    }
}
