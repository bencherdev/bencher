//! Linux init implementation.

#![expect(unsafe_code, reason = "Linux init requires direct syscalls")]

use std::ffi::CString;
use std::fs::{self, File};
use std::io::{self, Read as _};
use std::os::fd::{AsRawFd as _, FromRawFd as _, RawFd};
use std::path::Path;
use std::process::ExitCode;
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

/// What a pipe holds, unless the command makes it larger, so that 1 read empties it.
const PIPE_LEN: usize = 64 * 1024;

/// How long init still reads what a process that the command left prints, such as the last lines of a
/// filter that the command's own output goes through.
const LEFT_PRINTS: Duration = Duration::from_millis(100);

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

    // Step 2: Hold the signals that init waits for
    let signals = Signals::hold()?;
    console_log("signals held");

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
        None => (run_benchmark(&config, signals, &mut ())?, None),
        Some(settings) => {
            let mut profiler = Profiler::start(settings)?;
            (
                run_benchmark(&config, signals, &mut profiler)?,
                Some(profiler),
            )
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

/// The signals that init waits for, which the kernel holds until init reads them, so that none is lost
/// between a check and a sleep.
///
/// Read from a descriptor and not with a handler, since `ppoll` runs no handler while a pipe is ready:
/// a command that prints without end would keep every signal from init.
struct Signals {
    held: File,
    /// The mask from before, which is the command's.
    inherited: libc::sigset_t,
}

impl Signals {
    fn hold() -> Result<Self, InitError> {
        // SAFETY: A `sigset_t` is plain integers, and all zeros is a set without a signal.
        let mut signals: libc::sigset_t = unsafe { std::mem::zeroed() };
        for signal in [libc::SIGCHLD, libc::SIGTERM, libc::SIGINT] {
            // SAFETY: `signals` is a valid set.
            unsafe {
                libc::sigaddset(&raw mut signals, signal);
            }
        }
        // SAFETY: `signals` is a valid set, which the call only reads.
        let held = unsafe { libc::signalfd(-1, &raw const signals, libc::SFD_CLOEXEC) };
        if held < 0 {
            return Err(InitError::Signal(io::Error::last_os_error()));
        }
        // SAFETY: A new descriptor, which nothing else owns.
        let held = unsafe { File::from_raw_fd(held) };

        // An ignored SIGCHLD would never come, and the kernel would reap the command itself.
        // SAFETY: Takes a plain signal and its default action.
        unsafe {
            libc::signal(libc::SIGCHLD, libc::SIG_DFL);
        }
        let mut inherited = signals;
        // SAFETY: Both are valid sets, and only `inherited` is written.
        if unsafe { libc::sigprocmask(libc::SIG_BLOCK, &raw const signals, &raw mut inherited) }
            != 0
        {
            return Err(InitError::Signal(io::Error::last_os_error()));
        }
        Ok(Self { held, inherited })
    }

    /// Takes a signal that is held, or waits for one.
    fn take(&mut self) -> io::Result<libc::c_int> {
        let mut signal = [0; size_of::<libc::signalfd_siginfo>()];
        self.held.read_exact(&mut signal)?;
        // SAFETY: The kernel has filled all of it, and it is plain integers.
        let signal: libc::signalfd_siginfo = unsafe { std::mem::transmute(signal) };
        libc::c_int::try_from(signal.ssi_signo).map_err(io::Error::other)
    }

    fn release(&self) {
        // SAFETY: `inherited` is a valid set, which the call only reads.
        unsafe {
            libc::sigprocmask(
                libc::SIG_SETMASK,
                &raw const self.inherited,
                std::ptr::null_mut(),
            );
        }
    }
}

impl Drop for Signals {
    fn drop(&mut self) {
        self.release();
    }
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
fn run_benchmark<W>(
    config: &Config,
    signals: Signals,
    watch: &mut W,
) -> Result<BenchmarkResult, InitError>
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
            signals.release();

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
            wait_for_child(
                child_pid,
                spawned,
                signals,
                Output::new(stdout_read, "stdout", config.max_output_size),
                Output::new(stderr_read, "stderr", config.max_output_size),
                watch,
            )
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

/// Wait for child process, collecting output and reaping zombies, beside `watch`.
fn wait_for_child<W>(
    child_pid: libc::pid_t,
    spawned: Instant,
    mut signals: Signals,
    mut stdout: Output,
    mut stderr: Output,
    watch: &mut W,
) -> Result<BenchmarkResult, InitError>
where
    W: Watch,
{
    let mut buffer = vec![0; PIPE_LEN];
    let mut sent_sigterm = false;
    give_way();

    loop {
        let wait = watch.poll();
        let [signaled, printed, printed_error] =
            ready([signals.held.as_raw_fd(), stdout.fd(), stderr.fd()], wait)
                .map_err(InitError::Wait)?;

        // First, so that no read adds to the time of a command that has ended.
        if signaled {
            if signals.take().map_err(InitError::Wait)? == libc::SIGCHLD {
                if let Some(exit_code) = reap(child_pid) {
                    let duration = spawned.elapsed();
                    watch.ended(duration, exit_code);
                    read_left([&mut stdout, &mut stderr], &mut buffer)?;
                    return Ok(BenchmarkResult {
                        stdout: stdout.finish(),
                        stderr: stderr.finish(),
                        exit_code,
                        duration,
                    });
                }
            } else if !sent_sigterm {
                // SAFETY: `child_pid` is a child of init that is not yet reaped.
                unsafe {
                    libc::kill(child_pid, libc::SIGTERM);
                }
                sent_sigterm = true;
            }
        }
        // 1 read each, so that a command that prints without end keeps init from nothing else.
        if printed {
            stdout.read(&mut buffer);
        }
        if printed_error {
            stderr.read(&mut buffer);
        }
    }
}

/// Lets the command run on when its output wakes init. Otherwise, each line that it prints on a single
/// vCPU stops it, inside the time that it measures, for init to read that line alone.
fn give_way() {
    // All that the kernel's own `sched_param` holds.
    let priority: libc::c_int = 0;
    // Raw, since musl's own function only fails.
    // SAFETY: `priority` is a valid integer, which the call only reads, and the first 0 is this process.
    let set = unsafe {
        libc::syscall(
            libc::SYS_sched_setscheduler,
            0,
            libc::SCHED_BATCH,
            &raw const priority,
        )
    };
    if set != 0 {
        eprintln!("SCHED_BATCH not set: {}", io::Error::last_os_error());
    }
}

/// Reads on after the command's end until every other process has closed its pipes too, for at most
/// [`LEFT_PRINTS`]. A command that leaves no process has closed them all by its end.
fn read_left(mut outputs: [&mut Output; 2], buffer: &mut [u8]) -> Result<(), InitError> {
    let ended = Instant::now();
    while outputs.iter().any(|output| output.pipe.is_some()) {
        let left = LEFT_PRINTS.saturating_sub(ended.elapsed());
        if left.is_zero() {
            break;
        }
        let printed = ready(outputs.each_ref().map(|output| output.fd()), Some(left))
            .map_err(InitError::Wait)?;
        for (output, printed) in outputs.iter_mut().zip(printed) {
            if printed {
                output.read(buffer);
            }
        }
    }
    Ok(())
}

/// Sleeps until 1 of `fds` is ready or `wait` has passed, and gives which are ready. A negative one never
/// is.
fn ready<const N: usize>(fds: [RawFd; N], wait: Option<Duration>) -> io::Result<[bool; N]> {
    let mut fds = fds.map(|fd| libc::pollfd {
        fd,
        events: libc::POLLIN,
        revents: 0,
    });
    // Rounded up, since a wait that is cut to 0 would spin.
    let wait = wait.map_or(-1, |wait| {
        libc::c_int::try_from(wait.as_millis())
            .unwrap_or(libc::c_int::MAX)
            .saturating_add(1)
    });
    // SAFETY: `fds` is an array of N valid `pollfd`, which the call writes the results to.
    let polled = unsafe { libc::poll(fds.as_mut_ptr(), N as libc::nfds_t, wait) };
    if polled < 0 {
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
    Ok(fds.map(|fd| fd.revents != 0))
}

/// Reaps every process that has ended, up to the child `child_pid`, and gives that one's exit code.
fn reap(child_pid: libc::pid_t) -> Option<i32> {
    loop {
        let mut status = 0;
        // SAFETY: `status` is a valid integer for the call to fill.
        match unsafe { libc::waitpid(-1, &raw mut status, libc::WNOHANG) } {
            0 => return None,
            // No child is left, so this one's exit code is lost.
            -1 => return Some(1),
            pid if pid == child_pid => {
                return Some(if libc::WIFEXITED(status) {
                    libc::WEXITSTATUS(status)
                } else {
                    128 + libc::WTERMSIG(status)
                });
            },
            _orphan => {},
        }
    }
}

/// What the command prints to 1 of its pipes.
struct Output {
    /// `None` once every writer has closed it or a read has failed, since `poll` never waits on it then.
    pipe: Option<File>,
    name: &'static str,
    kept: Vec<u8>,
    max_len: usize,
}

impl Output {
    /// Takes over `fd`, the read end of an open pipe.
    fn new(fd: RawFd, name: &'static str, max_len: usize) -> Self {
        // SAFETY: `fd` is a valid file descriptor.
        unsafe {
            set_nonblocking(fd, name);
        }
        // SAFETY: `fd` is a valid file descriptor, which nothing else owns.
        let pipe = unsafe { File::from_raw_fd(fd) };
        Self {
            pipe: Some(pipe),
            name,
            kept: Vec::new(),
            max_len,
        }
    }

    fn fd(&self) -> RawFd {
        self.pipe.as_ref().map_or(-1, File::as_raw_fd)
    }

    /// Reads once, and keeps what fits in `max_len`.
    fn read(&mut self, buffer: &mut [u8]) {
        let Some(pipe) = &mut self.pipe else {
            return;
        };
        match pipe.read(buffer) {
            Ok(0) => self.pipe = None,
            Ok(read) => {
                let left = self.max_len.saturating_sub(self.kept.len());
                self.kept
                    .extend_from_slice(buffer.get(..read.min(left)).unwrap_or_default());
            },
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {},
            Err(e) => {
                eprintln!("{} read error: {e}", self.name);
                self.pipe = None;
            },
        }
    }

    /// Reads what the pipe holds now, and no more: a process that the command left may print without end.
    fn finish(mut self) -> Vec<u8> {
        let mut held: libc::c_int = 0;
        // SAFETY: `held` is a valid integer for the call to fill, and a closed descriptor only fails it.
        unsafe {
            libc::ioctl(self.fd(), libc::FIONREAD, &raw mut held);
        }
        let left = self.max_len.saturating_sub(self.kept.len());
        let held = usize::try_from(held).unwrap_or_default().min(left);
        if let Some(pipe) = self.pipe
            && let Err(e) = pipe.take(held as u64).read_to_end(&mut self.kept)
        {
            eprintln!("{} read error: {e}", self.name);
        }
        self.kept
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
    Signal(#[source] io::Error),
    #[error("config: {0}")]
    Config(String),
    #[error("fork: {0}")]
    Fork(String),
    #[error("wait: {0}")]
    Wait(#[source] io::Error),
    #[error("io: {0}")]
    Io(String),
    #[error("profile: {0}")]
    Profile(#[from] profile::ProfileError),
}

#[cfg(test)]
mod tests {
    use std::io::Write as _;
    use std::os::fd::IntoRawFd as _;
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::process::Command;

    use hegel::{TestCase, generators as gs};

    use super::*;

    /// No test runs for near as long, so one that hangs fails.
    const HUNG_SECS: libc::c_uint = 60;

    /// More than init needs for a command that prints nothing: a pass at the start, 1 for each pipe that
    /// closes, and 1 for the end.
    const QUIET_PASSES: u32 = 5;

    /// Counts how often init looks, asks for `wait` between 2 looks, and has init asked to stop by `stop`,
    /// a signal, at a look.
    #[derive(Default)]
    struct Looks {
        passes: u32,
        wait: Option<Duration>,
        stop: Option<(u32, libc::c_int)>,
        ended: Option<(Instant, Duration)>,
    }

    impl Watch for Looks {
        fn poll(&mut self) -> Option<Duration> {
            self.passes += 1;
            if let Some((at, signal)) = self.stop
                && at == self.passes
            {
                // SAFETY: Signals this process, which holds the signal.
                unsafe {
                    libc::kill(std::process::id().cast_signed(), signal);
                }
            }
            self.wait
        }
        fn ended(&mut self, duration: Duration, _exit_code: i32) {
            self.ended = Some((Instant::now(), duration));
        }
    }

    /// Runs `test` in a process like init: with 1 thread, signals of its own, and the orphans of its
    /// children.
    fn as_init<F>(test: F)
    where
        F: FnOnce(),
    {
        // SAFETY: No other thread of a test's process holds a lock that `test` takes.
        let pid = unsafe { libc::fork() };
        assert!(pid >= 0, "{}", io::Error::last_os_error());
        if pid == 0 {
            // SAFETY: Both take plain integers.
            #[expect(clippy::multiple_unsafe_ops_per_block, reason = "1 setup step")]
            unsafe {
                libc::prctl(libc::PR_SET_CHILD_SUBREAPER, 1);
                libc::alarm(HUNG_SECS);
            }
            let passed = catch_unwind(AssertUnwindSafe(test)).is_ok();
            // SAFETY: Ends the process at once, without the test harness's own cleanup.
            unsafe {
                libc::_exit(i32::from(!passed));
            }
        }
        let mut status = 0;
        // SAFETY: `status` is a valid integer for the call to fill.
        let waited = unsafe { libc::waitpid(pid, &raw mut status, 0) };
        assert_eq!((waited, status), (pid, 0), "the test's process failed");
    }

    fn run(script: &str, max_output_size: usize, looks: &mut Looks) -> BenchmarkResult {
        run_command(&["sh", "-c", script], max_output_size, looks)
    }

    fn run_command(command: &[&str], max_output_size: usize, looks: &mut Looks) -> BenchmarkResult {
        let config = Config {
            command: command.iter().map(|&arg| arg.to_owned()).collect(),
            workdir: default_workdir(),
            env: Vec::new(),
            file_paths: None,
            artifact_paths: Vec::new(),
            max_output_size,
            profile: None,
        };
        run_benchmark(&config, Signals::hold().unwrap(), looks).unwrap()
    }

    /// The masks and handlers of the process whose `/proc` status this is.
    fn signals_of(status: &str) -> Vec<&str> {
        status
            .lines()
            .filter(|line| line.starts_with("Sig") && !line.starts_with("SigQ"))
            .collect()
    }

    // Kills a wait that looks at a fixed interval, whose wakes add to every measured duration, and one
    // that spins on a pipe that every writer has closed.
    #[test]
    fn init_sleeps_while_the_command_is_quiet() {
        for script in ["sleep 0.5", "exec >&- 2>&-; sleep 0.5"] {
            as_init(|| {
                let mut looks = Looks::default();
                assert_eq!(run(script, 0, &mut looks).exit_code, 0);
                assert!(looks.passes <= QUIET_PASSES, "{} passes", looks.passes);
            });
        }
    }

    // Kills a wait that wakes for only 1 of the pipes, which leaves the other one full, and bytes that
    // are lost at the end.
    #[test]
    fn all_of_both_outputs_is_kept() {
        as_init(|| {
            let result = run(
                "head -c 4000000 /dev/zero & head -c 3000000 /dev/zero >&2; wait",
                default_max_output_size(),
                &mut Looks::default(),
            );
            assert_eq!(result.exit_code, 0);
            assert_eq!(
                (result.stdout.len(), result.stderr.len()),
                (4_000_000, 3_000_000)
            );
        });
    }

    // Kills a limit that also ends the reads, which leaves the command stuck on a full pipe.
    #[test]
    fn output_past_the_limit_is_read_and_dropped() {
        as_init(|| {
            let script = "head -c 1000000 /dev/zero; head -c 1000000 /dev/zero >&2; exit 7";
            let result = run(script, 100_000, &mut Looks::default());
            assert_eq!(result.exit_code, 7);
            assert_eq!(
                (result.stdout.len(), result.stderr.len()),
                (100_000, 100_000)
            );
        });
    }

    // Kills a wait in which a command that prints without end keeps init from a signal or from its watch,
    // and one that sleeps past the time its watch asks for.
    #[test]
    fn a_stop_reaches_a_command_that_prints_and_one_that_is_quiet() {
        for (script, signal) in [
            ("exec yes", libc::SIGTERM),
            ("exec sleep 100", libc::SIGINT),
        ] {
            as_init(|| {
                let mut looks = Looks {
                    wait: Some(Duration::from_millis(1)),
                    stop: Some((20, signal)),
                    ..Looks::default()
                };
                let result = run(script, 1_000, &mut looks);
                assert_eq!(result.exit_code, 128 + libc::SIGTERM, "{script}");
            });
        }
    }

    // Kills a mask or a handler of init's that the command and what it starts would inherit.
    #[test]
    fn the_command_has_the_signals_from_before_init_held_its_own() {
        as_init(|| {
            let before = fs::read_to_string("/proc/self/status").unwrap();
            // Without a shell, which may set a mask of its own.
            let result = run_command(
                &["cat", "/proc/self/status"],
                default_max_output_size(),
                &mut Looks::default(),
            );
            let status = String::from_utf8(result.stdout).unwrap();
            let [_pending, blocked, ignored, _caught] = signals_of(&before)[..] else {
                panic!("{before}");
            };
            assert_eq!(
                signals_of(&status),
                [
                    "SigPnd:\t0000000000000000",
                    blocked,
                    ignored,
                    "SigCgt:\t0000000000000000"
                ]
            );
            let after = fs::read_to_string("/proc/self/status").unwrap();
            assert!(after.contains(blocked), "init still holds its signals");
        });
    }

    // Kills a descriptor of init's that the command would inherit.
    #[test]
    fn the_command_has_no_descriptor_of_init() {
        as_init(|| {
            let list = ["ls", "/proc/self/fd"];
            let without_init = Command::new(list[0]).arg(list[1]).output().unwrap();
            let result = run_command(&list, 1_000, &mut Looks::default());
            assert_eq!(result.exit_code, 0);
            assert_eq!(result.stdout, without_init.stdout);
        });
    }

    // Kills a command that init stops for each line, and a policy of init's that the command would inherit.
    #[test]
    fn init_gives_way_to_the_command() {
        as_init(|| {
            let script = "policy() { cut -d ' ' -f 41 /proc/$1/stat; }
                while now=$(policy $PPID) && [ $now != 3 ]; do :; done; policy self";
            let result = run(script, 100, &mut Looks::default());
            assert_eq!(result.stdout, b"0\n");
        });
    }

    // Kills a wait for the command alone, which leaves every orphan a zombie until init ends, and 1
    // orphan reaped for each signal, which 2 that end together have only 1 of.
    #[test]
    fn orphans_are_reaped_as_they_end() {
        as_init(|| {
            // Init is stopped until both are zombies, and the script ends once neither is. Each outlives the
            // shell that started it, which could reap it otherwise.
            let script = "kill -STOP $PPID; until grep -q ') T' /proc/$PPID/stat; do :; done
                orphan='while kill -0 $$; do :; done >&- 2>&- & echo $!'
                first=$(sh -c \"$orphan\"); second=$(sh -c \"$orphan\")
                for orphan in $first $second; do
                    until grep -q ') Z' /proc/$orphan/stat; do :; done
                done
                kill -CONT $PPID
                while [ -d /proc/$first ] || [ -d /proc/$second ]; do sleep 0.01; done";
            assert_eq!(run(script, 0, &mut Looks::default()).exit_code, 0);
        });
    }

    // Kills a wait for the end of the pipes, which a process that the command left still holds, and a
    // duration that has the time for that process in it.
    #[test]
    fn a_process_that_the_command_left_is_waited_for_a_moment_outside_the_duration() {
        as_init(|| {
            let mut looks = Looks::default();
            let result = run("sleep 100 & echo $!", 100, &mut looks);
            let (ended, duration) = looks.ended.unwrap();
            assert_eq!(duration, result.duration);
            assert!(ended.elapsed() >= LEFT_PRINTS, "ended after the wait");
            let left = String::from_utf8(result.stdout).unwrap();
            // SAFETY: Signals the process that the script left, which only init could have reaped.
            let killed = unsafe { libc::kill(left.trim().parse().unwrap(), libc::SIGKILL) };
            assert_eq!((result.exit_code, killed), (0, 0));
        });
    }

    // Kills a wait after the end that looks at only 1 of the pipes, which loses what a filter still prints
    // to the other.
    #[test]
    fn either_pipe_that_is_still_held_is_waited_for_after_the_end() {
        for held_is_stdout in [true, false] {
            as_init(|| {
                let ended = File::open("/dev/null").unwrap().into_raw_fd();
                let (held, _writer) = pipe().unwrap();
                let (stdout, stderr) = if held_is_stdout {
                    (held, ended)
                } else {
                    (ended, held)
                };
                let mut stdout = Output::new(stdout, "stdout", 0);
                let mut stderr = Output::new(stderr, "stderr", 0);
                let started = Instant::now();
                read_left([&mut stdout, &mut stderr], &mut [0]).unwrap();
                assert!(
                    started.elapsed() >= LEFT_PRINTS,
                    "held is stdout: {held_is_stdout}"
                );
            });
        }
    }

    // Kills an end of the reads at the end of the command, whose output a filter may still hold.
    #[test]
    fn what_a_filter_prints_after_the_command_has_ended_is_kept() {
        as_init(|| {
            // The filter prints once init has reaped the script.
            let script = "{ while kill -0 $$; do :; done 2>&-; echo out; echo error >&2; } &";
            let result = run(script, 100, &mut Looks::default());
            assert_eq!(
                (result.stdout, result.stderr),
                (b"out\n".to_vec(), b"error\n".to_vec())
            );
        });
    }

    // Kills a wait after a command that has left no process, and a duration that is taken late.
    #[test]
    fn a_command_that_leaves_nothing_is_not_waited_for_after_its_end() {
        as_init(|| {
            // More than once, since a busy machine may stop init for as long.
            loop {
                let mut looks = Looks::default();
                run("exit 0", 0, &mut looks);
                let (ended, duration) = looks.ended.unwrap();
                if ended.elapsed() < LEFT_PRINTS && duration < LEFT_PRINTS {
                    break;
                }
            }
        });
    }

    // Kills a last read that takes less than a pipe holds that the command made larger, and one that waits
    // for the end of a pipe that is still held or keeps more than the limit.
    #[test]
    fn a_large_pipe_is_read_whole_at_the_end() {
        const HELD: usize = 300_000;
        for max_len in [HELD + 1, HELD - 1] {
            let (read, write) = pipe().unwrap();
            // SAFETY: Takes an open pipe and a plain integer.
            let len = unsafe { libc::fcntl(write, libc::F_SETPIPE_SZ, 1 << 20) };
            assert!(len >= 1 << 20, "{}", io::Error::last_os_error());
            // SAFETY: A new descriptor, which nothing else owns.
            let mut write = unsafe { File::from_raw_fd(write) };
            write.write_all(&vec![1; HELD]).unwrap();
            let kept = Output::new(read, "stdout", max_len).finish();
            assert_eq!(kept.len(), HELD.min(max_len));
        }
    }

    // Kills the loss of what the pipes hold when init sees that the command has ended.
    #[test]
    fn what_the_command_printed_last_is_kept() {
        as_init(|| {
            // Init is stopped until the script is a zombie, so it sees the output and the end at once.
            let script = "init=$PPID; kill -STOP $init
                until grep -q ') T' /proc/$init/stat; do :; done
                echo last; echo error >&2
                { until grep -q ') Z' /proc/$$/stat; do :; done; kill -CONT $init; } &";
            let result = run(script, 100, &mut Looks::default());
            assert_eq!(result.exit_code, 0);
            assert_eq!(
                (result.stdout, result.stderr),
                (b"last\n".to_vec(), b"error\n".to_vec())
            );
        });
    }

    // Kills a pass that reads for as long as there is more, which there always is of `/dev/zero`.
    #[test]
    fn output_without_end_does_not_keep_init_from_the_end_of_the_command() {
        as_init(|| {
            let endless = || File::open("/dev/zero").unwrap().into_raw_fd();
            let signals = Signals::hold().unwrap();
            #[expect(clippy::zombie_processes, reason = "init reaps it")]
            let child = Command::new("true").spawn().unwrap();
            let result = wait_for_child(
                child.id().try_into().unwrap(),
                Instant::now(),
                signals,
                Output::new(endless(), "stdout", 1),
                Output::new(endless(), "stderr", 1),
                &mut Looks::default(),
            )
            .unwrap();
            assert_eq!(result.exit_code, 0);
        });
    }

    // Kills a read error that is tried again at every pass, and with it a wait that never sleeps, and an
    // error that takes the exit code with it.
    #[test]
    fn a_pipe_that_cannot_be_read_leaves_the_wait() {
        as_init(|| {
            let unreadable = || File::open("/").unwrap().into_raw_fd();
            let signals = Signals::hold().unwrap();
            #[expect(clippy::zombie_processes, reason = "init reaps it")]
            let child = Command::new("sh")
                .args(["-c", "sleep 0.5; exit 3"])
                .spawn()
                .unwrap();
            let mut looks = Looks::default();
            let result = wait_for_child(
                child.id().try_into().unwrap(),
                Instant::now(),
                signals,
                Output::new(unreadable(), "stdout", 1),
                Output::new(unreadable(), "stderr", 1),
                &mut looks,
            )
            .unwrap();
            assert_eq!(result.exit_code, 3);
            assert!(looks.passes <= QUIET_PASSES, "{} passes", looks.passes);
        });
    }

    // Kills a wait without end for a child that is no longer there to be reaped.
    #[test]
    fn a_command_that_something_else_reaped_has_failed() {
        as_init(|| {
            let signals = Signals::hold().unwrap();
            let mut child = Command::new("true").spawn().unwrap();
            child.wait().unwrap();
            let (stdout, _stdout) = pipe().unwrap();
            let (stderr, _stderr) = pipe().unwrap();
            let result = wait_for_child(
                child.id().try_into().unwrap(),
                Instant::now(),
                signals,
                Output::new(stdout, "stdout", 1),
                Output::new(stderr, "stderr", 1),
                &mut Looks::default(),
            )
            .unwrap();
            assert_eq!(result.exit_code, 1);
        });
    }

    // Kills a program that did not start taken for one that ran, and 1 that is there but cannot run taken
    // for 1 that is missing.
    #[test]
    fn a_command_that_does_not_start_says_why_by_its_exit_code() {
        for (program, exit_code) in [("/", 126), ("/gone", 127), ("go\0ne", 127)] {
            as_init(|| {
                let result = run_command(&[program], 1_000, &mut Looks::default());
                assert_eq!(result.exit_code, exit_code, "{program:?}");
                assert!(!result.stderr.is_empty(), "{program:?}");
            });
        }
    }

    // Kills an output file that is lost or gets another one's name since one before it is missing or
    // cannot be read, and files that none of the paths has.
    #[hegel::test]
    fn property_only_output_files_that_are_there_are_sent(tc: TestCase) {
        let files = tc.draw(gs::vecs(gs::optional(gs::binary().max_size(64))).max_size(4));
        let dir = tempfile::tempdir().unwrap();
        let dir = Utf8Path::from_path(dir.path()).unwrap();
        let mut sent = Vec::new();
        // A directory is there, and cannot be read as a file.
        let mut paths = vec![dir.to_owned()];
        for (index, content) in files.into_iter().enumerate() {
            let path = dir.join(index.to_string());
            if let Some(content) = content {
                fs::write(&path, &content).unwrap();
                sent.push((path.clone(), content));
            }
            paths.push(path);
        }

        let encoded = encode_output_files(&paths);

        assert_eq!(encoded.is_empty(), sent.is_empty());
        if !encoded.is_empty() {
            let decoded = bencher_output_protocol::decode(&encoded, u32::MAX, u64::MAX);
            assert_eq!(decoded.unwrap(), sent);
        }
    }
}
