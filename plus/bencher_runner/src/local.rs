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

use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use camino::{Utf8Path, Utf8PathBuf};
use slog::{Logger, info, warn};

use crate::JobDeadline;
use crate::artifact::{ArtifactFile, FileRegion};
use crate::cutoff::Cutoff;
use crate::error::RunnerError;
use crate::jail::HostPreparation;
use crate::local_isolation::LocalIsolation;
use crate::metrics::RunMetrics;
use crate::run::{PulledImage, RunOutput};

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
    let tree_dir =
        tempfile::tempdir_in(image.work_dir()).map_err(crate::error::ConfigError::TempDir)?;
    let unpack_dir = Utf8Path::from_path(tree_dir.path())
        .ok_or(crate::error::ConfigError::NonUtf8TempDir)?
        .join("rootfs");
    let ran = execute_in(log, config, image, &unpack_dir, host, cancel_flag, deadline);
    #[cfg(target_os = "linux")]
    host.leftovers()
        .discard(Cutoff::local(cancel_flag, deadline), tree_dir);
    ran
}

/// Unpacks the image into `unpack_dir` and runs its command from there.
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
    unpack_dir: &Utf8Path,
    host: &mut HostPreparation,
    cancel_flag: Option<&AtomicBool>,
    deadline: JobDeadline,
) -> Result<RunOutput, RunnerError> {
    let cutoff = Cutoff::local(cancel_flag, deadline);
    image.unpack(log, unpack_dir, cutoff)?;
    // A cancel during the unpack ends the job here rather than after a spawn.
    if cancel_flag.is_some_and(|flag| flag.load(Ordering::SeqCst)) {
        return Err(crate::error::ExecutionError::Canceled("job was canceled".to_owned()).into());
    }
    // As on the VM path, so the writeback of the tree and of the blobs the
    // pull wrote never runs during the run.
    #[cfg(target_os = "linux")]
    crate::flush::flush_until(
        log,
        vec![unpack_dir.to_owned(), image.store_dir().to_owned()],
        cutoff,
        host.leftovers(),
    )?;
    let oci_config = image.oci_config();

    // Canonicalize unpack_dir *after* unpacking so all symlinks within the
    // rootfs are materialized and we have a stable base for containment checks.
    let canonical_unpack_dir = unpack_dir.canonicalize_utf8().map_err(|e| {
        crate::error::ExecutionError::Setup(format!("Failed to canonicalize unpack dir: {e}"))
    })?;

    // Execute command from the unpacked rootfs
    info!(log, "Running the command on the host");

    let Some(program) = oci_config.command.first() else {
        return Err(crate::error::ConfigError::MissingCommand.into());
    };
    let args = oci_config.command.get(1..).unwrap_or_default();

    // Resolve program path within the unpacked rootfs.
    // Absolute paths are resolved directly; relative/bare names are searched
    // in PATH directories (mirroring how a container runtime resolves commands).
    let canonical_program = resolve_program(
        program,
        &oci_config.env,
        &canonical_unpack_dir,
        config.max_symlinks,
    )?;

    let mut cmd = Command::new(canonical_program.as_str());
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
    let cwd = canonical_unpack_dir.join(oci_config.working_dir.trim_start_matches('/'));
    match canonicalize_within_rootfs(&cwd, &canonical_unpack_dir, config.max_symlinks) {
        Ok(resolved_cwd) => cmd.current_dir(resolved_cwd.as_std_path()),
        Err(err) => {
            warn!(log, "Working directory unresolved, running from the rootfs";
                "work_dir" => bencher_logger::capped(&cwd),
                "error" => bencher_logger::capped(&err),
            );
            cmd.current_dir(canonical_unpack_dir.as_std_path())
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
        &canonical_unpack_dir,
        config.max_symlinks,
    );

    // Opened before the tree goes, so each stays readable for its upload.
    let artifacts = collect_artifacts(
        &config.artifact_paths,
        &canonical_unpack_dir,
        config.max_symlinks,
    );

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

/// Resolve a program name to a canonical path within the unpacked rootfs.
///
/// - Absolute paths (e.g. `/bin/sh`) are resolved directly within the rootfs.
/// - Bare names (e.g. `echo`) are searched in each PATH directory within the
///   rootfs, mirroring how a container runtime resolves commands.
///
/// The resolved path is canonicalized and validated to stay within `unpack_dir`
/// to prevent path traversal.
fn resolve_program(
    program: &str,
    env: &[(String, String)],
    unpack_dir: &Utf8Path,
    max_symlinks: u32,
) -> Result<Utf8PathBuf, RunnerError> {
    if program.starts_with('/') || program.contains('/') {
        // Absolute or relative path — resolve directly
        let program_path = unpack_dir.join(program.trim_start_matches('/'));
        return canonicalize_and_check(program, &program_path, unpack_dir, max_symlinks);
    }

    // Bare command name — search PATH directories within the rootfs
    let path_val = env
        .iter()
        .find(|(k, _)| k == "PATH")
        .map_or(DEFAULT_PATH, |(_, v)| v.as_str());

    for dir in path_val.split(':') {
        let candidate = unpack_dir.join(dir.trim_start_matches('/')).join(program);
        if candidate.exists() {
            return canonicalize_and_check(program, &candidate, unpack_dir, max_symlinks);
        }
    }

    Err(crate::error::ConfigError::BinaryNotFound {
        name: program.to_owned(),
        hint: format!("not found in PATH directories within rootfs (PATH={path_val})"),
    }
    .into())
}

/// Resolve a candidate path within the rootfs, following symlinks without
/// escaping.
///
/// Unlike [`Utf8Path::canonicalize_utf8`], this function re-roots absolute
/// symlink targets within the rootfs and clamps `..` traversal at the rootfs
/// boundary. This prevents OCI images with absolute symlinks (common in
/// Alpine: `/bin` → `/usr/bin`) from resolving to host-system paths.
fn canonicalize_and_check(
    program: &str,
    candidate: &Utf8Path,
    unpack_dir: &Utf8Path,
    max_symlinks: u32,
) -> Result<Utf8PathBuf, RunnerError> {
    canonicalize_within_rootfs(candidate, unpack_dir, max_symlinks).map_err(|e| {
        crate::error::ConfigError::BinaryNotFound {
            name: program.to_owned(),
            hint: format!("{e}"),
        }
        .into()
    })
}

/// Chroot-aware path canonicalization.
///
/// Walks `path` component-by-component, resolving symlinks along the way.
/// Absolute symlink targets are re-interpreted as relative to `rootfs`
/// (identical to how a chroot/container resolves them). `..` components
/// are clamped so they cannot escape `rootfs`.
fn canonicalize_within_rootfs(
    path: &Utf8Path,
    rootfs: &Utf8Path,
    max_symlinks: u32,
) -> Result<Utf8PathBuf, std::io::Error> {
    let relative = path
        .strip_prefix(rootfs)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidInput, e))?;

    let components = relative.components().map(|c| c.as_str().to_owned());

    let mut resolved = rootfs.to_path_buf();
    // Stack of components still to process (LIFO — push reversed segments).
    let mut stack: Vec<String> = components.rev().collect();
    let mut symlink_count = 0u32;

    while let Some(component) = stack.pop() {
        match component.as_str() {
            "" | "." => {},
            ".." => {
                // Clamp at rootfs boundary
                if resolved != *rootfs
                    && let Some(parent) = resolved.parent()
                {
                    resolved = parent.to_path_buf();
                }
            },
            name => {
                resolved.push(name);

                match std::fs::symlink_metadata(resolved.as_std_path()) {
                    Ok(meta) if meta.is_symlink() => {
                        symlink_count += 1;
                        if symlink_count > max_symlinks {
                            return Err(std::io::Error::other(
                                "too many symlinks in path resolution",
                            ));
                        }

                        let target = std::fs::read_link(resolved.as_std_path())?;
                        let target_str = target.to_str().ok_or_else(|| {
                            std::io::Error::new(
                                std::io::ErrorKind::InvalidData,
                                "non-UTF-8 symlink target",
                            )
                        })?;

                        if target_str.starts_with('/') {
                            // Absolute symlink — re-root within rootfs
                            resolved = rootfs.to_path_buf();
                        } else {
                            // Relative symlink — resolve from the symlink's parent
                            resolved.pop();
                        }

                        // Push target components onto the stack (reversed for LIFO)
                        for comp in target_str.split('/').rev() {
                            if !comp.is_empty() {
                                stack.push(comp.to_owned());
                            }
                        }
                    },
                    Ok(_) => {
                        // Regular file or directory — keep going
                    },
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                        return Err(e);
                    },
                    Err(e) => return Err(e),
                }
            },
        }
    }

    // Final existence check
    if !resolved.exists() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!("resolved path does not exist: {resolved}"),
        ));
    }

    Ok(resolved)
}

/// Collect output files from the unpacked rootfs.
///
/// OCI file paths are specified relative to the container root. We resolve them
/// relative to `unpack_dir` and validate they don't escape the rootfs.
fn collect_output_files(
    log: &Logger,
    file_paths: Option<&[Utf8PathBuf]>,
    unpack_dir: &Utf8Path,
    max_symlinks: u32,
) -> Option<Vec<(Utf8PathBuf, Vec<u8>)>> {
    let paths = file_paths?;

    let mut files = Vec::with_capacity(paths.len());
    for path in paths {
        // Resolve the OCI-relative path within the unpacked rootfs
        let host_path = unpack_dir.join(path.as_str().trim_start_matches('/'));
        // Validate the resolved path stays within unpack_dir (rootfs-aware resolution)
        let resolved = match canonicalize_within_rootfs(&host_path, unpack_dir, max_symlinks) {
            Ok(p) => p,
            Err(e) => {
                warn!(log, "Output file unresolved";
                    "path" => bencher_logger::capped(path),
                    "error" => bencher_logger::capped(&e),
                );
                continue;
            },
        };
        match std::fs::read(resolved.as_std_path()) {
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
    unpack_dir: &Utf8Path,
    max_symlinks: u32,
) -> Vec<ArtifactFile> {
    artifact_paths
        .iter()
        .map(|path| {
            let host_path = unpack_dir.join(path.as_str().trim_start_matches('/'));
            let contents = canonicalize_within_rootfs(&host_path, unpack_dir, max_symlinks)
                .map_err(|e| format!("Failed to resolve the file: {e}"))
                .and_then(|resolved| {
                    std::fs::File::open(resolved.as_std_path())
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
    #[cfg(target_os = "linux")]
    use crate::run::tests::local_image;

    // Kills a run that waits past its cutoff until its tree is removed.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_run_out_of_time_does_not_wait_for_its_tree_to_be_gone() {
        let dir = tempfile::tempdir().unwrap();
        let config = local_image(dir.path());
        let over = JobDeadline::start(Duration::ZERO);
        let image = PulledImage::pull(&crate::log::discard(), &config, over).unwrap();
        let mut host = HostPreparation::new();
        let gate = host.leftovers().gate();
        let held = gate.lock();

        local_execute(
            &crate::log::discard(),
            &config,
            &image,
            &mut host,
            None,
            over,
        )
        .unwrap_err();

        assert!(!host.leftovers().are_gone());
        drop(held);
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
    fn output_files_are_collected_in_the_declared_order() {
        let dir = tempfile::tempdir().unwrap();
        let rootfs = Utf8PathBuf::try_from(dir.path().canonicalize().unwrap()).unwrap();
        // Descending, and enough files that neither a sorted nor a hashed order matches.
        let declared: Vec<Utf8PathBuf> = (0..32)
            .rev()
            .map(|n| Utf8PathBuf::from(format!("/{n}.out")))
            .collect();
        for path in &declared {
            std::fs::write(rootfs.join(path.as_str().trim_start_matches('/')), b"x").unwrap();
        }

        let collected =
            collect_output_files(&crate::log::discard(), Some(&declared), &rootfs, 0).unwrap();

        let paths: Vec<Utf8PathBuf> = collected.into_iter().map(|(path, _)| path).collect();
        assert_eq!(paths, declared);
    }
}
