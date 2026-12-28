//! Reads 1 file that the job controls, in a process of its own with limits.

use std::fs::File;
use std::io::{self, Write as _};
use std::os::unix::fs::{FileTypeExt as _, MetadataExt as _, OpenOptionsExt as _};
use std::time::{Duration, SystemTime};

use bencher_output_protocol::kallsyms;
use bencher_output_protocol::stacks::HeldFile;
use nix::sys::resource::{Resource, setrlimit};
use serde::{Deserialize, Serialize};

use crate::clock::Clock;
use crate::demangle;
use crate::lines;
use crate::program::{Program, ProgramError};
use crate::task::{Call, Source, Step, Task};
use crate::text;

/// The helper's first argument in the process that reads 1 file.
pub(crate) const COMMAND: &str = "read";

/// The bytes of memory kept to read in, beside unpacked debug info: several times what the largest
/// programs need.
const READING_MEMORY: u64 = 32 * 1024 * 1024;

/// How far behind a file's time can be, which is that of the kernel's last tick.
const TICK: Duration = Duration::from_millis(10);

/// What a reader may use.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub(crate) struct Limits {
    /// In bytes, without the pages of the file itself.
    pub memory: u64,
    /// In milliseconds.
    pub time: u64,
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum ReadError {
    #[error("failed to set the reader's limits: {0}")]
    Limit(#[from] nix::Error),
    #[error("{0}")]
    Io(#[from] io::Error),
    #[error("{0}")]
    Json(#[from] serde_json::Error),
    #[error("not a regular file")]
    NotAFile,
    #[error("the file has no build id, so nothing tells whether it is the one that ran")]
    Unknown,
    #[error("the file has no build id, and was written after it was first mapped")]
    Written,
    #[error("the map file has not changed since the program started, so it is of another")]
    Left,
    #[error("{0}")]
    Program(#[from] ProgramError),
    #[error("the debug info: {0}")]
    Lines(#[from] gimli::Error),
}

/// Answers the task on stdin with a line for each address that it finds something for: the address's
/// index, and what it found.
pub(crate) fn run(limits: &str) -> Result<(), ReadError> {
    let limits: Limits = serde_json::from_str(limits)?;
    confine(limits)?;
    let task = serde_json::from_reader(io::stdin().lock())?;
    // Each line leaves at once, so a reader that dies has given all it found.
    let mut stdout = io::stdout().lock();
    let mut failed = Ok(());
    answer(&task, limits, |answer| {
        if failed.is_ok() {
            failed = serde_json::to_writer(&mut stdout, answer)
                .map_err(ReadError::from)
                .and_then(|()| Ok(stdout.write_all(b"\n")?));
        }
    })?;
    failed
}

/// Limits this process, and marks it as the first that the kernel kills when memory runs out.
fn confine(limits: Limits) -> Result<(), ReadError> {
    let Limits { memory, time } = limits;
    let seconds = Duration::from_millis(time).as_secs() + 1;
    for (resource, limit) in [
        (Resource::RLIMIT_DATA, memory),
        (Resource::RLIMIT_CPU, seconds),
        (Resource::RLIMIT_CORE, 0),
        (Resource::RLIMIT_FSIZE, 0),
    ] {
        setrlimit(resource, limit, limit)?;
    }
    // Only a test runs where it may not.
    drop(std::fs::write("/proc/self/oom_score_adj", "1000"));
    Ok(())
}

/// What a reader finds for 1 address.
#[derive(Debug, Serialize)]
#[serde(untagged)]
pub(crate) enum Answer {
    Caller(usize, bencher_output_protocol::stacks::Place),
    Calls(usize, Vec<Call>),
}

fn answer<F>(task: &Task, limits: Limits, mut found: F) -> Result<(), ReadError>
where
    F: FnMut(&Answer),
{
    let Task {
        source,
        step,
        addresses,
    } = task;
    let mut clock = Clock::new(Duration::from_millis(limits.time));
    let mut named = |index, name| found(&Answer::Calls(index, vec![(name, String::new(), 0)]));
    match source {
        Source::Kernel => {
            let list = open(kallsyms::PATH)?;
            for (index, name) in text::kernel_names(list, addresses, &mut clock)? {
                named(index, name);
            }
        },
        Source::Runtime { pid, started } => {
            let map = open_map(&format!("/tmp/perf-{pid}.map"), *started)?;
            for (index, name) in text::runtime_names(map, addresses, &mut clock)? {
                named(index, name);
            }
        },
        Source::Program {
            path,
            build_id,
            held,
        } => {
            let file = open_program(path, build_id, *held)?;
            read_program(&file, build_id, *step, addresses, limits, &mut clock, found)?;
        },
    }
    Ok(())
}

/// Opens the file that ran, as far as can be told before it is read: one with a build id is checked
/// against that later.
fn open_program(path: &str, build_id: &str, held: Option<HeldFile>) -> Result<File, ReadError> {
    let Some(HeldFile { fd, mapped }) = held else {
        if build_id.is_empty() {
            return Err(ReadError::Unknown);
        }
        return open(path);
    };
    let file = open(&format!("/proc/self/fd/{fd}"))?;
    if build_id.is_empty() && file.metadata()?.modified()? > mapped {
        return Err(ReadError::Written);
    }
    Ok(file)
}

/// Opens the map file of a program that `started` then, unless the file has not changed since. The image
/// may hold 1 from a process that had the same pid, with any time of writing, but not of change.
fn open_map(path: &str, started: SystemTime) -> Result<File, ReadError> {
    let file = open(path)?;
    let metadata = file.metadata()?;
    let changed = Duration::new(
        u64::try_from(metadata.ctime()).unwrap_or_default(),
        u32::try_from(metadata.ctime_nsec()).unwrap_or_default(),
    );
    let started = started
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default();
    if changed < started.saturating_sub(TICK) {
        return Err(ReadError::Left);
    }
    Ok(file)
}

/// Opens a regular file, and waits for nothing that is not one.
fn open(path: &str) -> Result<File, ReadError> {
    let file = File::options()
        .read(true)
        .custom_flags(nix::libc::O_NONBLOCK)
        .open(path)?;
    let kind = file.metadata()?.file_type();
    let is_special = kind.is_dir()
        || kind.is_fifo()
        || kind.is_socket()
        || kind.is_char_device()
        || kind.is_block_device();
    if is_special {
        return Err(ReadError::NotAFile);
    }
    Ok(file)
}

fn read_program<F>(
    file: &File,
    build_id: &str,
    step: Step,
    offsets: &[u64],
    limits: Limits,
    clock: &mut Clock,
    mut found: F,
) -> Result<(), ReadError>
where
    F: FnMut(&Answer),
{
    #[expect(
        unsafe_code,
        reason = "a program can be larger than memory, so it is mapped and not read"
    )]
    // SAFETY: Every other process of the guest is dead, so nothing changes the file. If it did, this
    // process would read other bytes or die, and either way lose only this file's names.
    let data = unsafe { memmap2::Mmap::map(file) }?;
    let program = Program::new(&data, build_id)?;
    // Each offset's own address in the program, in the order of the addresses.
    let mut addresses: Vec<(u64, usize)> = offsets
        .iter()
        .enumerate()
        .filter_map(|(index, offset)| Some((program.address(*offset)?, index)))
        .collect();
    addresses.sort_unstable();
    let (addresses, indexes): (Vec<u64>, Vec<usize>) = addresses.into_iter().unzip();
    let index = |at: usize| indexes.get(at).copied().unwrap_or_default();
    let limit = limits.memory.saturating_sub(READING_MEMORY);
    match step {
        Step::Callers => {
            for (at, place) in program.callers(&addresses, limit, clock) {
                found(&Answer::Caller(index(at), place));
            }
        },
        Step::Names => {
            let demangle = if program.is_go() {
                demangle::demangle_whole
            } else {
                demangle::demangle
            };
            for (at, name) in program.names(&addresses, clock) {
                let name = demangle(name);
                found(&Answer::Calls(index(at), vec![(name, String::new(), 0)]));
            }
        },
        Step::Lines => {
            let Some(sections) = program.debug_sections(limit)? else {
                return Ok(());
            };
            lines::resolve(&sections, &addresses, clock, |at, calls| {
                found(&Answer::Calls(index(at), calls));
            })?;
        },
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::os::fd::AsRawFd as _;

    use super::*;
    use crate::fixture::{NESTED, build};

    /// The name of each place of the program at `path` that gets one.
    fn names(path: &str, build_id: &str, held: Option<HeldFile>) -> Vec<String> {
        let length = std::fs::metadata(path).unwrap().len();
        let task = Task {
            source: Source::Program {
                path: path.to_owned(),
                build_id: build_id.to_owned(),
                held,
            },
            step: Step::Names,
            addresses: (0..length).step_by(16).collect(),
        };
        let limits = Limits {
            memory: 1 << 30,
            time: 60_000,
        };
        let mut names = Vec::new();
        // A file that is refused is an error, which costs only its own names.
        drop(answer(&task, limits, |answer| {
            if let Answer::Calls(_index, calls) = answer {
                names.extend(calls.iter().map(|(name, ..)| name.clone()));
            }
        }));
        names
    }

    // Kills a function `cold` of Go's package `main` that is shown as `main`, and the cold part of C's
    // `main` that is not.
    #[test]
    fn a_name_of_go_is_whole() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bench");
        let path = path.to_str().unwrap();
        for (section, name) in [("", "main"), (".section .go.buildinfo,\"aw\"", "main.cold")] {
            let source = format!(
                "
.globl _start
.type main.cold, @function
_start:
main.cold:
.rept 64
nop
.endr
.size main.cold, 64
{section}
.quad 1
"
            );
            std::fs::write(path, build(&source, "s", &["-Wl,--build-id=0xc0ffee"])).unwrap();

            let mut names = names(path, "c0ffee", None);

            names.dedup();
            assert_eq!(names, [name]);
        }
    }

    // Kills code that is named from a map file that a process with the same pid left in the image, or a
    // program before in the process, whatever time the file claims, and a program that writes its own
    // so soon that the file's time is that of the kernel's tick before the start.
    #[test]
    fn a_map_file_names_only_the_code_of_a_program_that_started_before_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("perf-7.map");
        std::fs::write(&path, "100 10 code\n").unwrap();
        let file = File::options().write(true).open(&path).unwrap();
        file.set_modified(SystemTime::now() + Duration::from_secs(3600))
            .unwrap();
        let written = SystemTime::now();
        let opens = |started| open_map(path.to_str().unwrap(), started).is_ok();

        assert!(opens(written - Duration::from_secs(1)));
        assert!(opens(written));
        assert!(!opens(written + Duration::from_secs(1)));
    }

    // Kills names of what is now at the path of a program that ran, or of what was written over it,
    // where no build id tells the 2 apart, and names that a file with a build id loses to either.
    #[test]
    fn a_file_without_a_build_id_is_named_only_as_init_held_it() {
        const ID: &str = "c0ffee";
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bench");
        let written = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000);
        let earlier = written - Duration::from_nanos(1);
        for (build_id, flag, unheld, overwritten) in [
            ("", "-Wl,--build-id=none", false, false),
            (ID, "-Wl,--build-id=0xc0ffee", true, true),
        ] {
            std::fs::write(&path, build(NESTED, "c", &[flag])).unwrap();
            let file = File::options().write(true).open(&path).unwrap();
            file.set_modified(written).unwrap();
            let held = |mapped| {
                Some(HeldFile {
                    fd: file.as_raw_fd(),
                    mapped,
                })
            };
            let is_named = |held| !names(path.to_str().unwrap(), build_id, held).is_empty();

            assert_eq!(is_named(None), unheld, "not held, with {flag}");
            assert!(is_named(held(written)), "as it ran, with {flag}");
            assert_eq!(is_named(held(earlier)), overwritten, "later, with {flag}");
        }
    }
}
