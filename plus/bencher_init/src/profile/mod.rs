//! Samples the guest of a profile VM while the command runs, and leaves the profile on the artifacts
//! drive. No other VM's config asks for it.
//!
//! The job is root in the guest, so it can change its own profile. Nothing here trusts a file or a
//! process of the job with more than that: init itself opens the job's files but never reads them,
//! and the helper that does is on a drive the job cannot write.
//!
//! What a profile cannot name keeps its address. These are left without names or callers that they
//! have:
//!
//! - A program that starts and is deleted between 2 drains of the rings, or that by then runs another
//!   with just as much code in its place, since init opens a file only when it drains the record of its
//!   mapping.
//! - The direct caller of a hot function without a frame, in a program without an unwind table. A Go
//!   program that is built with `-w` or `-s` has none.
//! - The call of `execve` by a program that was not itself seen to run before it.
//! - A file without a build id that init does not hold open, or whose time is later than its first
//!   mapping, whatever set that time, since nothing else tells whether it is what ran.
//! - Code that a program made while it ran, if its pid has run another program since, whose map file has
//!   the same path, or if the map file has not changed since the program started. A process that got the
//!   code from the one that forked it has a pid, and so a map file, of its own.
//! - What is deeper in a stack than the kernel follows, which then ends at an unknown frame.
//!
//! A name can be wrong where the job does 1 of these:
//!
//! - It writes over a file without a build id and then sets its time back, as a copy that keeps the
//!   times of what it copies does.
//! - It writes over 1 within a few milliseconds of its first mapping, since a file's time is that of the
//!   kernel's last tick.
//! - It sets the guest's clock back, and then writes over 1, or starts a program that makes code but
//!   leaves the map file of the one before it.
//! - It puts another file, with the same inode on another file system, in the place of 1 before init has
//!   opened that: at its path, or as the next program of its process.
//! - It runs a program whose runtime puts new code where it had other code before. The earlier samples
//!   there can get the later name, since a map file does not say when each was there.
//! - It runs a program that makes code without a line for it in its map file, which has lines from
//!   before. Such a file counts once anything changes it, if only its mode, after the program started or
//!   a few milliseconds before: the program that adds to it, or a `chmod` of the whole directory.

mod execve;
mod files;
mod fold;
mod records;
mod sampler;

use std::ffi::CStr;
use std::fs::File;
use std::io::{self, Read as _, Seek as _, Write as _};
use std::os::fd::{AsRawFd as _, FromRawFd as _, OwnedFd};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant, SystemTime};

use bencher_output_protocol::stacks::Stacks;
use bencher_output_protocol::{pprof, profile};
use serde::Deserialize;

use crate::init::{ARTIFACTS_DRIVE, console_log, mount, set_nonblocking};
use files::HeldFiles;
use sampler::Sampler;

/// The drive after the artifacts drive, which the host adds only to a profile VM.
const HELPER_DRIVE: &str = "/dev/vdd";

/// The most time that naming the addresses may take once the command has ended, which is half of what is
/// left of the job's if that is less.
const NAMING: Duration = Duration::from_secs(30);

/// How long the processes that the command left may take to die.
const KILLING: Duration = Duration::from_secs(2);

const WAIT: Duration = Duration::from_millis(2);

/// What the host asks of a profile VM.
#[derive(Debug, Deserialize)]
pub(crate) struct Settings {
    /// When the job's time ends, in milliseconds since the Unix epoch.
    deadline: u64,
}

/// What init does beside waiting for the command.
pub(crate) trait Watch {
    /// Does what is due while the command runs, and gives how long init may then sleep: `None` is until
    /// the command prints or ends.
    fn poll(&mut self) -> Option<Duration>;
    /// Called once, right after the command has ended.
    fn ended(&mut self, duration: Duration, exit_code: i32);
}

/// A measured VM, whose init only waits.
impl Watch for () {
    fn poll(&mut self) -> Option<Duration> {
        None
    }
    fn ended(&mut self, _duration: Duration, _exit_code: i32) {}
}

/// A profile VM's sampler and drives, all opened before the command starts, so the job cannot put
/// others in their place.
pub(crate) struct Profiler {
    state: State,
    helper: File,
    drive: profile::Writer,
    /// When the job's time ends.
    deadline: Instant,
}

enum State {
    Sampling(Box<Sampler>),
    Ended { stacks: Stacks, at: Instant },
    Failed(io::Error),
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum ProfileError {
    #[error("failed to open the drive {drive}: {source}")]
    Drive {
        drive: &'static str,
        source: io::Error,
    },
    #[error("failed to sample the guest: {0}")]
    Sample(#[source] io::Error),
    #[error("{0}")]
    Write(#[from] profile::WriteError),
    #[error("failed to run the helper that names the profile's addresses: {0}")]
    Helper(#[source] io::Error),
    #[error("failed to hand the profile's addresses to the helper: {0}")]
    Encode(#[from] serde_json::Error),
}

impl Profiler {
    pub(crate) fn start(settings: &Settings) -> Result<Self, ProfileError> {
        let drive = File::options()
            .read(true)
            .write(true)
            .open(ARTIFACTS_DRIVE)
            .map_err(|source| ProfileError::Drive {
                drive: ARTIFACTS_DRIVE,
                source,
            })?;
        let mut drive = profile::Writer::new(drive);
        let started = File::open(HELPER_DRIVE)
            .map_err(|source| ProfileError::Drive {
                drive: HELPER_DRIVE,
                source,
            })
            .and_then(|helper| {
                let sampler = Sampler::start(HeldFiles::default()).map_err(ProfileError::Sample)?;
                Ok((helper, sampler))
            });
        let (helper, sampler) = match started {
            Ok(started) => started,
            Err(e) => {
                drive.add(Err(&e.to_string()))?;
                return Err(e);
            },
        };
        let left = (SystemTime::UNIX_EPOCH + Duration::from_millis(settings.deadline))
            .duration_since(SystemTime::now())
            .unwrap_or_default();
        Ok(Self {
            state: State::Sampling(Box::new(sampler)),
            helper,
            drive,
            deadline: Instant::now() + left,
        })
    }

    /// Leaves the profile on the drive: first with addresses alone, then each better one that the
    /// helper gives in time.
    pub(crate) fn finish(self) -> Result<(), ProfileError> {
        let Self {
            state,
            mut helper,
            mut drive,
            deadline,
        } = self;
        let (stacks, ended) = match state {
            State::Ended { stacks, at } => (stacks, at),
            State::Sampling(_) => return Err(ProfileError::Sample(io::ErrorKind::Other.into())),
            State::Failed(e) => {
                let e = ProfileError::Sample(e);
                drive.add(Err(&e.to_string()))?;
                return Err(e);
            },
        };
        console_log(&format!(
            "sampled {} stacks of {} files",
            stacks.stacks.len(),
            stacks.files.len(),
        ));
        if let Err(e) = drive.add(Ok(&pprof::gzip_stored(&pprof::encode(&stacks, &[])))) {
            console_log(&format!("profile without names not written: {e}"));
        }

        kill_others();
        // Over whatever the job may have left there, since the helper reads its files through it.
        if let Err(e) = mount("proc", "/proc", "proc", 0, None) {
            console_log(&format!("no new /proc for the helper: {e}"));
        }
        forget_handlers();
        let deadline = naming_ends(ended, deadline);
        let mut helper = run_helper(&mut helper, &stacks, deadline)?;
        let named = take_profiles(&mut helper, &mut drive, deadline);
        drop(helper.kill());
        drop(helper.wait());
        kill_others();
        named
    }
}

/// When naming the addresses must end: soon enough for the host to upload the profile in the job's time.
/// The names give way first, since the profile is worth little less without some of them.
fn naming_ends(ended: Instant, deadline: Instant) -> Instant {
    ended + NAMING.min(deadline.saturating_duration_since(ended) / 2)
}

impl Watch for Profiler {
    fn poll(&mut self) -> Option<Duration> {
        let State::Sampling(sampler) = &mut self.state else {
            return None;
        };
        match sampler.poll() {
            Ok(wait) => Some(wait),
            Err(e) => {
                self.state = State::Failed(e);
                None
            },
        }
    }

    fn ended(&mut self, duration: Duration, exit_code: i32) {
        let sampling = State::Failed(io::ErrorKind::Other.into());
        self.state = match std::mem::replace(&mut self.state, sampling) {
            State::Sampling(sampler) => match sampler.stop(duration, exit_code) {
                Ok(stacks) => State::Ended {
                    stacks,
                    at: Instant::now(),
                },
                Err(e) => State::Failed(e),
            },
            other @ (State::Ended { .. } | State::Failed(_)) => other,
        };
    }
}

/// Kills every other process of the guest, which frees their memory for the helper. The kernel itself
/// may still start a program that the job has named to it, as the release agent of a control group,
/// and that one can do to the helper what it likes. It reaches no more than the job's own profile.
fn kill_others() {
    // SAFETY: Signals every process but init itself, and touches no memory.
    unsafe {
        libc::kill(-1, libc::SIGKILL);
    }
    let killed = Instant::now();
    while killed.elapsed() < KILLING {
        // SAFETY: Reaps any child, with no status asked for.
        match unsafe { libc::waitpid(-1, std::ptr::null_mut(), libc::WNOHANG) } {
            // None is left.
            -1 => return,
            0 => std::thread::sleep(WAIT),
            _reaped => {},
        }
    }
}

/// Takes back what the job may have told the kernel to run in the place of each new program and for
/// each one that crashes.
fn forget_handlers() {
    const PROGRAMS: &str = "/proc/sys/fs/binfmt_misc";
    if let Err(e) = mount("binfmt_misc", PROGRAMS, "binfmt_misc", 0, None) {
        console_log(&format!("no list of the job's own kinds of programs: {e}"));
    }
    for (file, setting) in [
        ("/proc/sys/fs/binfmt_misc/status", "-1"),
        ("/proc/sys/kernel/core_pattern", "core"),
    ] {
        if let Err(e) = std::fs::write(file, setting) {
            console_log(&format!("{file} left as it was: {e}"));
        }
    }
}

/// Runs a sealed copy of the helper, with the stacks on its stdin.
fn run_helper(drive: &mut File, stacks: &Stacks, deadline: Instant) -> Result<Child, ProfileError> {
    let program = profile::read_program(drive).map_err(ProfileError::Helper)?;
    let program = sealed(c"bencher-profiler", &program).map_err(ProfileError::Helper)?;
    let mut stacks =
        sealed(c"stacks", &serde_json::to_vec(stacks)?).map_err(ProfileError::Helper)?;
    stacks.rewind().map_err(ProfileError::Helper)?;
    let left = deadline.saturating_duration_since(Instant::now());
    Command::new(format!("/proc/self/fd/{}", program.as_raw_fd()))
        .arg(left.as_millis().to_string())
        .env_clear()
        .current_dir("/")
        .stdin(Stdio::from(stacks))
        .stdout(Stdio::piped())
        .spawn()
        .map_err(ProfileError::Helper)
}

/// A file in memory that nothing can change any more.
fn sealed(name: &CStr, bytes: &[u8]) -> io::Result<File> {
    let flags = libc::MFD_CLOEXEC | libc::MFD_ALLOW_SEALING;
    // SAFETY: `name` is a C string that outlives the call.
    let file = unsafe { libc::memfd_create(name.as_ptr(), flags) };
    if file < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: A new descriptor, which nothing else owns.
    let mut file = File::from(unsafe { OwnedFd::from_raw_fd(file) });
    file.write_all(bytes)?;
    let seals = libc::F_SEAL_SEAL | libc::F_SEAL_SHRINK | libc::F_SEAL_GROW | libc::F_SEAL_WRITE;
    // SAFETY: `file` is open, and the call takes plain flags.
    if unsafe { libc::fcntl(file.as_raw_fd(), libc::F_ADD_SEALS, seals) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(file)
}

/// Adds each whole profile the helper writes to the drive, until the helper ends or its time does.
fn take_profiles(
    helper: &mut Child,
    drive: &mut profile::Writer,
    deadline: Instant,
) -> Result<(), ProfileError> {
    let Some(mut output) = helper.stdout.take() else {
        return Ok(());
    };
    // SAFETY: `output` is an open pipe.
    unsafe {
        set_nonblocking(output.as_raw_fd(), "helper");
    }
    let mut received = Vec::new();
    let mut buffer = [0; 4096];
    while Instant::now() < deadline {
        match output.read(&mut buffer) {
            Ok(0) => return Ok(()),
            Ok(read) => {
                received.extend_from_slice(buffer.get(..read).unwrap_or_default());
                while let Some(profile) = profile::take_frame(&mut received)? {
                    drive.add(Ok(&profile))?;
                    console_log(&format!("profile of {} bytes written", profile.len()));
                }
            },
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => std::thread::sleep(WAIT),
            Err(e) => return Err(ProfileError::Helper(e)),
        }
    }
    console_log("the helper ran out of time");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    // Kills names that leave no time to hand the profile over, which then has none at all, and ones
    // that take longer than a slow helper may.
    #[test]
    fn the_names_take_at_most_half_of_the_time_left() {
        let ended = Instant::now();
        for (left, naming) in [
            (0, 0),
            (1_000, 500),
            (20_000, 10_000),
            (60_000, 30_000),
            (3_600_000, 30_000),
        ] {
            assert_eq!(
                naming_ends(ended, ended + Duration::from_millis(left)) - ended,
                Duration::from_millis(naming),
                "{left} ms left"
            );
        }
        // The command ran to its deadline and past it.
        assert_eq!(
            naming_ends(ended + Duration::from_secs(1), ended),
            ended + Duration::from_secs(1)
        );
    }
}
