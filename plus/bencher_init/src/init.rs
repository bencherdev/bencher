//! Linux init implementation.

#![expect(unsafe_code, reason = "Linux init requires direct syscalls")]

use std::ffi::CString;
use std::fs::{self, File};
use std::io::{self, Read as _};
use std::os::unix::io::RawFd;
use std::path::Path;
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use bencher_output_protocol::artifacts;
use bencher_output_protocol::results::{self, Record};
use camino::{Utf8Path, Utf8PathBuf};
use serde::Deserialize;

use crate::profile::{self, Profiler, Watch};

/// Config file path.
const CONFIG_PATH: &str = "/etc/bencher/config.json";

/// The drive after the root device, which the host reads once the guest is gone.
const RESULTS_DRIVE: &str = "/dev/vdb";

/// The drive after the results drive, which the host adds only for a job that declares artifacts.
pub(crate) const ARTIFACTS_DRIVE: &str = "/dev/vdc";

/// Signal flag for graceful shutdown.
static SHUTDOWN_REQUESTED: AtomicBool = AtomicBool::new(false);

/// Default maximum output size: 25 MiB, matching the host's default.
const fn default_max_output_size() -> usize {
    25 * 1024 * 1024
}

/// Benchmark configuration read from config file.
#[derive(Debug, Deserialize)]
struct Config {
    /// Command to execute (first element is the program).
    command: Vec<String>,
    /// Working directory.
    #[serde(default = "default_workdir")]
    workdir: Utf8PathBuf,
    /// Environment variables.
    #[serde(default)]
    env: Vec<(String, String)>,
    /// Optional output file paths to send back.
    file_paths: Option<Vec<Utf8PathBuf>>,
    /// Artifacts to copy to the artifacts drive, for the host to upload.
    #[serde(default)]
    artifact_paths: Vec<Utf8PathBuf>,
    /// Maximum size in bytes for collected stdout, stderr, and output files.
    #[serde(default = "default_max_output_size")]
    max_output_size: usize,
    /// Only in a profile VM.
    profile: Option<profile::Settings>,
}

fn default_workdir() -> Utf8PathBuf {
    Utf8PathBuf::from("/")
}

/// Write a message to the console for debugging.
/// Uses direct serial port I/O on `x86_64` for reliable early boot output.
pub(crate) fn console_log(msg: &str) {
    let formatted = format!("[bencher-init] {msg}\n");
    let bytes = formatted.as_bytes();

    // Use direct serial port I/O for reliable output even before /dev is mounted
    #[cfg(target_arch = "x86_64")]
    {
        serial_write(bytes);
    }

    // Fallback for non-x86_64 architectures
    #[cfg(not(target_arch = "x86_64"))]
    {
        use std::io::Write as _;
        // Try stdout first
        // SAFETY: Writing to stdout with a valid buffer and correct length.
        let written =
            unsafe { libc::write(libc::STDOUT_FILENO, bytes.as_ptr().cast(), bytes.len()) };
        if written > 0 {
            return;
        }

        // Try /dev/ttyS0 (serial console the kernel uses)
        if let Ok(mut f) = fs::OpenOptions::new().write(true).open("/dev/ttyS0") {
            drop(f.write_all(bytes));
            drop(f.flush());
            return;
        }

        // Fall back to stderr
        eprint!("{}", String::from_utf8_lossy(bytes));
    }
}

/// Write bytes directly to the serial port (COM1 at 0x3F8).
/// This works even before /dev is mounted.
#[cfg(target_arch = "x86_64")]
#[expect(
    clippy::inline_asm_x86_intel_syntax,
    reason = "Intel syntax is clearer for x86 I/O port access"
)]
fn serial_write(data: &[u8]) {
    const COM1_DATA: u16 = 0x3F8;
    const COM1_LSR: u16 = 0x3FD;
    const LSR_THRE: u8 = 0x20; // Transmit Holding Register Empty

    // SAFETY: Called as PID 1 (root) to enable direct I/O port access for serial output.
    unsafe {
        let _ = libc::iopl(3);
    }

    for &byte in data {
        // Wait for transmit holding register to be empty
        #[expect(
            clippy::multiple_unsafe_ops_per_block,
            reason = "polling LSR then writing data register is a single serial-port transaction"
        )]
        // SAFETY: We have iopl(3) access. Reading COM1 LSR and writing COM1 data
        // register are standard x86 serial port operations.
        unsafe {
            loop {
                let status: u8;
                std::arch::asm!(
                    "in al, dx",
                    in("dx") COM1_LSR,
                    out("al") status,
                    options(nostack, nomem, preserves_flags)
                );
                if status & LSR_THRE != 0 {
                    break;
                }
            }
            // Write byte to data register
            std::arch::asm!(
                "out dx, al",
                in("dx") COM1_DATA,
                in("al") byte,
                options(nostack, nomem, preserves_flags)
            );
        }
    }
}

/// Main entry point for the init process, which leaves the benchmark's record on
/// the results drive and reboots, on every path.
pub fn run() -> ExitCode {
    console_log("starting...");

    // Ensure we're PID 1
    if std::process::id() != 1 {
        console_log("warning: not running as PID 1");
    }

    let record = run_init().unwrap_or_else(|e| {
        console_log(&format!("fatal error: {e}"));
        Record {
            exit_code: 1,
            stderr: format!("init error: {e}").into_bytes(),
            ..Record::default()
        }
    });

    // Not closed before the reboot, so the record never relies on the writeback
    // of a last close.
    let _drive = match write_record(&record) {
        Ok(drive) => {
            console_log("results written");
            Some(drive)
        },
        Err(e) => {
            console_log(&format!("results not written: {e}"));
            None
        },
    };

    console_log("rebooting...");
    // SAFETY: `reboot` takes a plain command and touches no memory.
    unsafe {
        libc::reboot(libc::RB_AUTOBOOT);
    }
    // Only a failed reboot gets here: init exiting panics the kernel, and
    // `panic=1` reboots it.
    ExitCode::FAILURE
}

fn write_artifacts(paths: &[Utf8PathBuf]) -> io::Result<()> {
    let mut drive = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(ARTIFACTS_DRIVE)?;
    artifacts::write(&mut drive, paths)
}

fn write_record(record: &Record) -> io::Result<File> {
    let mut drive = fs::OpenOptions::new().write(true).open(RESULTS_DRIVE)?;
    results::write(&mut drive, record)?;
    Ok(drive)
}

fn run_init() -> Result<Record, InitError> {
    console_log("mounting filesystems...");
    // Step 1: Mount essential filesystems
    mount_filesystems()?;
    console_log("filesystems mounted");

    // Step 2: Set up signal handlers
    setup_signal_handlers()?;
    console_log("signal handlers set up");

    // Step 3: Read config
    console_log("reading config...");
    let config = read_config()?;
    console_log(&format!("config loaded: command={:?}", config.command));

    // Step 4: Change to working directory
    std::env::set_current_dir(&config.workdir)
        .map_err(|e| InitError::Io(format!("chdir to {}: {e}", config.workdir)))?;
    console_log(&format!("changed to workdir: {}", config.workdir));

    // Step 5: Set environment variables
    for (key, value) in &config.env {
        // SAFETY: We're the init process, no other threads exist yet.
        unsafe {
            std::env::set_var(key, value);
        }
    }

    // Step 6: Run the benchmark
    if config.command.is_empty() {
        console_log("no command to run");
        return Ok(Record::no_command());
    }
    console_log(&format!("running benchmark: {}", config.command.join(" ")));
    let (result, profiler) = match &config.profile {
        None => (run_benchmark(&config, &mut ())?, None),
        Some(settings) => {
            let mut profiler = Profiler::start(settings)?;
            (run_benchmark(&config, &mut profiler)?, Some(profiler))
        },
    };
    console_log(&format!(
        "benchmark finished: exit_code={}, stdout_len={}, stderr_len={}",
        result.exit_code,
        result.stdout.len(),
        result.stderr.len()
    ));

    // Step 7: Read the output files
    let mut output_files = config
        .file_paths
        .as_deref()
        .map_or_default(encode_output_files);
    // Cut at the cap the host sized the drive for, which fails the host's decode.
    output_files.truncate(config.max_output_size);

    // Step 8: Copy the artifacts, which the host finds missing if this fails
    if !config.artifact_paths.is_empty() {
        match write_artifacts(&config.artifact_paths) {
            Ok(()) => console_log("artifacts written"),
            Err(e) => console_log(&format!("artifacts not written: {e}")),
        }
    }

    if let Some(profiler) = profiler
        && let Err(e) = profiler.finish()
    {
        console_log(&format!("profile not finished: {e}"));
    }

    Ok(Record {
        exit_code: result.exit_code,
        stdout: result.stdout,
        stderr: result.stderr,
        output_files,
        duration: result.duration,
    })
}

/// Remount the root filesystem read-write.
///
/// The kernel always mounts root read-only initially. The init process
/// must remount it read-write so we can create directories like /proc, /sys, etc.
fn remount_root_rw() -> Result<(), InitError> {
    let source = c"none";
    let target = c"/";

    // SAFETY: All pointers are valid CStr literals. MS_REMOUNT with null fstype
    // is a valid remount operation.
    let ret = unsafe {
        libc::mount(
            source.as_ptr(),
            target.as_ptr(),
            std::ptr::null(),
            libc::MS_REMOUNT,
            std::ptr::null(),
        )
    };

    if ret != 0 {
        return Err(InitError::Mount(format!(
            "remount / rw: {}",
            io::Error::last_os_error()
        )));
    }

    console_log("remounted / read-write");
    Ok(())
}

/// Mount essential filesystems.
fn mount_filesystems() -> Result<(), InitError> {
    // Remount root filesystem read-write first.
    // The kernel initially mounts root read-only even with 'rw' in cmdline;
    // init is responsible for remounting it read-write.
    remount_root_rw()?;

    // Create mount points if they don't exist
    drop(fs::create_dir_all("/proc"));
    drop(fs::create_dir_all("/sys"));
    drop(fs::create_dir_all("/dev"));
    drop(fs::create_dir_all("/tmp"));
    drop(fs::create_dir_all("/run"));

    // Mount proc (if not already mounted)
    if is_mounted("/proc") {
        console_log("proc already mounted");
    } else {
        mount("proc", "/proc", "proc", 0, None)?;
    }

    // Mount sysfs (if not already mounted)
    if is_mounted("/sys") {
        console_log("sysfs already mounted");
    } else {
        mount("sysfs", "/sys", "sysfs", 0, None)?;
    }

    // Mount devtmpfs (if not already mounted)
    if is_mounted("/dev") {
        console_log("devtmpfs already mounted");
    } else {
        mount("devtmpfs", "/dev", "devtmpfs", 0, None)?;
    }

    // Mount tmpfs on /run
    if !is_mounted("/run") {
        mount("tmpfs", "/run", "tmpfs", 0, Some("mode=755"))?;
    }

    Ok(())
}

/// Check if a path is already a mount point.
fn is_mounted(path: &str) -> bool {
    // Check /proc/mounts to see if the path is mounted
    if let Ok(contents) = fs::read_to_string("/proc/self/mounts") {
        for line in contents.lines() {
            let parts: Vec<&str> = line.split_whitespace().collect();
            if let Some(&mountpoint) = parts.get(1)
                && mountpoint == path
            {
                return true;
            }
        }
    }
    // If we can't read /proc/mounts (e.g., /proc not mounted yet),
    // check if the path looks like it has a filesystem mounted
    // by comparing device IDs of the path and its parent
    if let (Ok(path_stat), Ok(parent_stat)) = (
        fs::metadata(path),
        fs::metadata(Path::new(path).parent().unwrap_or(Path::new("/"))),
    ) {
        use std::os::unix::fs::MetadataExt as _;
        // Different device ID means different filesystem = mounted
        return path_stat.dev() != parent_stat.dev();
    }
    false
}

/// Wrapper around mount(2).
pub(crate) fn mount(
    source: &str,
    target: &str,
    fstype: &str,
    flags: libc::c_ulong,
    data: Option<&str>,
) -> Result<(), InitError> {
    let source =
        CString::new(source).map_err(|e| InitError::Mount(format!("invalid source: {e}")))?;
    let target =
        CString::new(target).map_err(|e| InitError::Mount(format!("invalid target: {e}")))?;
    let fstype =
        CString::new(fstype).map_err(|e| InitError::Mount(format!("invalid fstype: {e}")))?;
    let data = data
        .map(CString::new)
        .transpose()
        .map_err(|e| InitError::Mount(format!("invalid data: {e}")))?;

    // SAFETY: All pointers come from valid CStrings. Flags and data are correct.
    let ret = unsafe {
        libc::mount(
            source.as_ptr(),
            target.as_ptr(),
            fstype.as_ptr(),
            flags,
            data.as_ref()
                .map_or(std::ptr::null(), |d| d.as_ptr().cast()),
        )
    };

    if ret != 0 {
        return Err(InitError::Mount(format!(
            "mount {} on {}: {}",
            source.to_string_lossy(),
            target.to_string_lossy(),
            io::Error::last_os_error()
        )));
    }

    Ok(())
}

/// Set up signal handlers for graceful shutdown.
fn setup_signal_handlers() -> Result<(), InitError> {
    #[expect(
        clippy::multiple_unsafe_ops_per_block,
        reason = "signal handler registration is a single logical setup step"
    )]
    // SAFETY: `handle_signal` has the correct `extern "C" fn(c_int)` signature
    // required by `libc::signal`. We register handlers before spawning any threads.
    unsafe {
        // SIGTERM - graceful shutdown request
        if libc::signal(
            libc::SIGTERM,
            handle_signal as *const () as libc::sighandler_t,
        ) == libc::SIG_ERR
        {
            return Err(InitError::Signal("failed to set SIGTERM handler".into()));
        }
        // SIGINT - also graceful shutdown
        if libc::signal(
            libc::SIGINT,
            handle_signal as *const () as libc::sighandler_t,
        ) == libc::SIG_ERR
        {
            return Err(InitError::Signal("failed to set SIGINT handler".into()));
        }
        // Use default SIGCHLD handler - we reap children explicitly via waitpid.
        // Do NOT use SIG_IGN, as that causes children to be auto-reaped and
        // waitpid(-1) to return ECHILD, preventing exit code collection.
        libc::signal(libc::SIGCHLD, libc::SIG_DFL);
    }

    Ok(())
}

/// Signal handler function.
extern "C" fn handle_signal(_sig: libc::c_int) {
    SHUTDOWN_REQUESTED.store(true, Ordering::SeqCst);
}

/// Read benchmark configuration from config file.
fn read_config() -> Result<Config, InitError> {
    let content = fs::read_to_string(CONFIG_PATH)
        .map_err(|e| InitError::Config(format!("read {CONFIG_PATH}: {e}")))?;

    serde_json::from_str(&content)
        .map_err(|e| InitError::Config(format!("parse {CONFIG_PATH}: {e}")))
}

/// Benchmark execution result.
struct BenchmarkResult {
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    exit_code: i32,
    duration: Duration,
}

/// Run the benchmark command, beside `watch`.
fn run_benchmark<W>(config: &Config, watch: &mut W) -> Result<BenchmarkResult, InitError>
where
    W: Watch,
{
    // Create pipes for stdout/stderr
    let (stdout_read, stdout_write) = pipe()?;
    let (stderr_read, stderr_write) = pipe()?;

    let spawned = Instant::now();
    // SAFETY: Called in single-threaded init process before spawning threads.
    let pid = unsafe { libc::fork() };

    match pid {
        -1 => Err(InitError::Fork(io::Error::last_os_error().to_string())),
        0 => {
            // Child process
            #[expect(
                clippy::multiple_unsafe_ops_per_block,
                reason = "closing both read ends of the pipe pair is a single cleanup step"
            )]
            // SAFETY: Closing read ends of pipes in child process.
            unsafe {
                libc::close(stdout_read);
                libc::close(stderr_read);
            }

            #[expect(
                clippy::multiple_unsafe_ops_per_block,
                reason = "dup2+close pairs for stdout/stderr redirection must happen atomically before exec"
            )]
            // SAFETY: Redirecting child stdout/stderr to pipe write ends.
            unsafe {
                libc::dup2(stdout_write, libc::STDOUT_FILENO);
                libc::dup2(stderr_write, libc::STDERR_FILENO);
                libc::close(stdout_write);
                libc::close(stderr_write);
            }

            // Drop I/O port privilege so the benchmark cannot access hardware ports.
            // iopl(3) is inherited across fork() and preserved across execvp(),
            // so we must explicitly revoke it before running untrusted code.
            // SAFETY: Revoking iopl privilege in forked child before exec.
            #[cfg(target_arch = "x86_64")]
            unsafe {
                libc::iopl(0);
            }

            // Exec the command
            let Some(cmd_str) = config.command.first() else {
                eprintln!("empty command");
                // SAFETY: Immediate termination of forked child process.
                unsafe {
                    libc::_exit(127);
                }
            };
            let Ok(program) = CString::new(cmd_str.as_str()) else {
                eprintln!("invalid command: contains NUL byte");
                // SAFETY: Immediate termination of forked child process.
                unsafe {
                    libc::_exit(127);
                }
            };
            let Ok(args): Result<Vec<CString>, _> = config
                .command
                .iter()
                .map(|s| CString::new(s.as_str()))
                .collect()
            else {
                eprintln!("invalid argument: contains NUL byte");
                // SAFETY: Immediate termination of forked child process.
                unsafe {
                    libc::_exit(127);
                }
            };
            let arg_ptrs: Vec<*const libc::c_char> = args
                .iter()
                .map(|s| s.as_ptr())
                .chain(std::iter::once(std::ptr::null()))
                .collect();

            // SAFETY: program is a valid CString, arg_ptrs is a null-terminated
            // array of valid C string pointers.
            unsafe {
                libc::execvp(program.as_ptr(), arg_ptrs.as_ptr());
            }

            // If we get here, exec failed
            let err = io::Error::last_os_error();
            eprintln!("exec failed: {err}");
            // POSIX shell convention:
            //   126 = command found but not executable (EACCES, ENOEXEC)
            //   127 = command not found (ENOENT) — also the default for any
            //         other exec failure, preserving disambiguation from
            //         normal program exit codes.
            let code = match err.raw_os_error() {
                Some(libc::EACCES | libc::ENOEXEC) => 126,
                _ => 127,
            };
            // SAFETY: Immediate termination of forked child after exec failure.
            unsafe {
                libc::_exit(code);
            }
        },
        child_pid => {
            // Parent process
            #[expect(
                clippy::multiple_unsafe_ops_per_block,
                reason = "closing both write ends of the pipe pair is a single cleanup step"
            )]
            // SAFETY: Closing write ends of pipes in parent process after fork.
            unsafe {
                libc::close(stdout_write);
                libc::close(stderr_write);
            }

            // Wait for child while collecting output and reaping zombies
            Ok(wait_for_child(
                child_pid,
                spawned,
                stdout_read,
                stderr_read,
                config.max_output_size,
                watch,
            ))
        },
    }
}

/// Create a pipe.
fn pipe() -> Result<(RawFd, RawFd), InitError> {
    let mut fds = [0i32; 2];
    // SAFETY: fds is a valid array of two i32s as required by pipe(2).
    if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
        return Err(InitError::Io(format!(
            "pipe: {}",
            io::Error::last_os_error()
        )));
    }
    Ok((fds[0], fds[1]))
}

/// Set `O_NONBLOCK` on a file descriptor.
///
/// # Safety
/// `fd` must be a valid, open file descriptor.
pub(crate) unsafe fn set_nonblocking(fd: RawFd, label: &str) {
    // SAFETY: Caller guarantees `fd` is a valid, open file descriptor.
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags == -1 {
        console_log(&format!(
            "fcntl({label}, F_GETFL) failed: {}",
            io::Error::last_os_error()
        ));
    // SAFETY: Same valid `fd`; setting O_NONBLOCK is always safe on a valid descriptor.
    } else if unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } == -1 {
        console_log(&format!(
            "fcntl({label}, F_SETFL) failed: {}",
            io::Error::last_os_error()
        ));
    }
}

/// Drain all remaining bytes from a non-blocking file into `buf`, up to `max_output_size`.
fn drain_pipe(file: &mut File, buf: &mut Vec<u8>, max_output_size: usize) {
    let mut tmp = [0u8; 4096];
    loop {
        match file.read(&mut tmp) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                let remaining = max_output_size.saturating_sub(buf.len());
                buf.extend_from_slice(tmp.get(..n.min(remaining)).unwrap_or_default());
            },
        }
    }
}

/// Wait for child process, collecting output and reaping zombies, beside `watch`.
fn wait_for_child<W>(
    child_pid: libc::pid_t,
    spawned: Instant,
    stdout_fd: RawFd,
    stderr_fd: RawFd,
    max_output_size: usize,
    watch: &mut W,
) -> BenchmarkResult
where
    W: Watch,
{
    use std::os::unix::io::FromRawFd as _;

    #[expect(
        clippy::multiple_unsafe_ops_per_block,
        reason = "setting nonblocking on both pipe fds is a single setup step"
    )]
    // SAFETY: Setting O_NONBLOCK on valid pipe file descriptors.
    unsafe {
        set_nonblocking(stdout_fd, "stdout");
        set_nonblocking(stderr_fd, "stderr");
    }

    // SAFETY: stdout_fd is a valid file descriptor from pipe(); we take ownership.
    let mut stdout_file = unsafe { File::from_raw_fd(stdout_fd) };
    // SAFETY: stderr_fd is a valid file descriptor from pipe(); we take ownership.
    let mut stderr_file = unsafe { File::from_raw_fd(stderr_fd) };

    let mut stdout_buf = Vec::new();
    let mut stderr_buf = Vec::new();
    let mut exit_code: Option<i32> = None;
    let mut sent_sigterm = false;

    loop {
        watch.poll();

        // Check for shutdown signal — send SIGTERM only once
        if !sent_sigterm && SHUTDOWN_REQUESTED.load(Ordering::SeqCst) {
            // SAFETY: child_pid is a valid process ID from fork().
            unsafe {
                libc::kill(child_pid, libc::SIGTERM);
            }
            sent_sigterm = true;
        }

        // Try to read from pipes
        let mut buf = [0u8; 4096];
        match stdout_file.read(&mut buf) {
            Ok(0) => {},
            Ok(n) => {
                let remaining = max_output_size.saturating_sub(stdout_buf.len());
                stdout_buf.extend_from_slice(buf.get(..n.min(remaining)).unwrap_or_default());
            },
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {},
            Err(e) => eprintln!("stdout read error: {e}"),
        }
        match stderr_file.read(&mut buf) {
            Ok(0) => {},
            Ok(n) => {
                let remaining = max_output_size.saturating_sub(stderr_buf.len());
                stderr_buf.extend_from_slice(buf.get(..n.min(remaining)).unwrap_or_default());
            },
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {},
            Err(e) => eprintln!("stderr read error: {e}"),
        }

        // Reap zombies and check for our child
        let mut status: libc::c_int = 0;
        // SAFETY: Standard zombie reaping; status is a valid mutable i32.
        let waited = unsafe { libc::waitpid(-1, &raw mut status, libc::WNOHANG) };

        if waited == child_pid {
            // Our child exited
            exit_code = Some(if libc::WIFEXITED(status) {
                libc::WEXITSTATUS(status)
            } else if libc::WIFSIGNALED(status) {
                128 + libc::WTERMSIG(status)
            } else {
                1
            });
        } else if waited > 0 {
            // Reaped some other zombie, continue
        } else if waited == 0 {
            // No children ready, sleep briefly
            std::thread::sleep(Duration::from_millis(10));
        } else {
            // waited == -1: error or no children
            // ECHILD means our child was already reaped (e.g., SIGCHLD was SIG_IGN)
            let err = io::Error::last_os_error();
            if err.raw_os_error() == Some(libc::ECHILD) {
                // Child already reaped, we can't get exit code
                exit_code = Some(1);
            }
        }

        // If we have exit code, do one more read to drain pipes
        if let Some(exit_code) = exit_code {
            let duration = spawned.elapsed();
            watch.ended(duration, exit_code);
            drain_pipe(&mut stdout_file, &mut stdout_buf, max_output_size);
            drain_pipe(&mut stderr_file, &mut stderr_buf, max_output_size);
            return BenchmarkResult {
                stdout: stdout_buf,
                stderr: stderr_buf,
                exit_code,
                duration,
            };
        }
    }
}

/// Encode output files using the length-prefixed binary protocol.
///
/// Files that don't exist or fail to read are silently skipped.
/// Returns an empty `Vec` if no files were successfully read.
fn encode_output_files(paths: &[Utf8PathBuf]) -> Vec<u8> {
    // First pass: collect successfully read files
    let mut files: Vec<(&Utf8Path, Vec<u8>)> = Vec::new();
    for path in paths {
        match fs::read(path.as_str()) {
            Ok(content) => files.push((path, content)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {},
            Err(e) => eprintln!("failed to read output file {path}: {e}"),
        }
    }

    if files.is_empty() {
        return Vec::new();
    }

    // Second pass: encode using shared protocol
    let encode_input: Vec<(&Utf8Path, &[u8])> =
        files.iter().map(|(p, c)| (*p, c.as_slice())).collect();
    match bencher_output_protocol::encode(&encode_input) {
        Ok(encoded) => encoded,
        Err(e) => {
            eprintln!("failed to encode output files: {e}");
            Vec::new()
        },
    }
}

/// Init errors.
#[derive(Debug, thiserror::Error)]
pub(crate) enum InitError {
    #[error("mount: {0}")]
    Mount(String),
    #[error("signal: {0}")]
    Signal(String),
    #[error("config: {0}")]
    Config(String),
    #[error("fork: {0}")]
    Fork(String),
    #[error("io: {0}")]
    Io(String),
    #[error("profile: {0}")]
    Profile(#[from] profile::ProfileError),
}
