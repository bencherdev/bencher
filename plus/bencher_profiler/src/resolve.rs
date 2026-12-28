//! Names the addresses of sampled stacks, step by step, and writes a whole profile after each.

use std::collections::{BTreeMap, HashMap};
use std::io::{self, BufRead as _, BufReader, Read, Write};
use std::process::{Command, Stdio};
use std::sync::mpsc::{RecvTimeoutError, SyncSender, sync_channel};
use std::time::{Duration, Instant};

use bencher_output_protocol::pprof::{self, Line};
use bencher_output_protocol::profile;
use bencher_output_protocol::stacks::{Frame, Map, Place, Runtime, Stacks};
use flate2::Compression;
use flate2::write::GzEncoder;
use serde::de::DeserializeOwned;

use crate::demangle;
use crate::reader::{self, Limits};
use crate::task::{Call, Source, Step, Task};

/// The most time that 1 file's callers or names may take, which is far more than the largest need.
const NAMES_TIME: Duration = Duration::from_secs(5);

/// How much of its time a reader reads for. In the rest it hands over what it found.
const READING_SHARE: f64 = 0.9;

/// What the helper keeps of its own time to write the last profile.
const WRITING_TIME: Duration = Duration::from_millis(500);

/// The most bytes of names and paths in a profile, over every file.
const MAX_NAMES: usize = 32 * 1024 * 1024;

/// The most bytes that are taken from a reader.
const MAX_OUTPUT: u64 = 64 * 1024 * 1024;

/// The largest profile written, before it is compressed.
const MAX_UNPACKED: usize = 48 * 1024 * 1024;

#[derive(Debug, thiserror::Error)]
pub(crate) enum ResolveError {
    #[error("the time is not a number of milliseconds: {0}")]
    Time(#[from] std::num::ParseIntError),
    #[error("failed to read the stacks: {0}")]
    Stacks(#[from] serde_json::Error),
    #[error("failed to write a profile: {0}")]
    Write(#[from] io::Error),
}

/// Reads the stacks from stdin, and writes each profile to stdout within `millis` milliseconds.
pub(crate) fn run(millis: &str) -> Result<(), ResolveError> {
    let time = Duration::from_millis(millis.parse()?).saturating_sub(WRITING_TIME);
    let deadline = Instant::now() + time;
    let stacks = serde_json::from_reader(io::stdin().lock())?;
    resolve(stacks, deadline, &mut io::stdout().lock())
}

fn resolve<W>(mut stacks: Stacks, deadline: Instant, output: &mut W) -> Result<(), ResolveError>
where
    W: Write,
{
    let mut places = HashMap::new();
    for group in Group::leaves(&stacks) {
        group.read(Step::Callers, deadline, |frame, place: Place| {
            places.insert(frame, place);
            true
        });
    }
    stacks.repair(&places);
    let mut names = Names::new(stacks.frames.len());
    write_profile(&stacks, &names.lines, output)?;

    let groups = Group::all(&stacks);
    for group in &groups {
        group.read(Step::Names, deadline, |frame, calls| {
            names.add(frame, calls)
        });
    }
    write_profile(&stacks, &names.lines, output)?;

    for group in &groups {
        if matches!(group.source, Source::Program { .. }) {
            group.read(Step::Lines, deadline, |frame, calls| {
                names.add(frame, calls)
            });
        }
    }
    write_profile(&stacks, &names.lines, output)
}

/// Writes nothing for a profile that is over its limits, which leaves the one before as the newest.
fn write_profile<W>(
    stacks: &Stacks,
    lines: &[Vec<Line>],
    output: &mut W,
) -> Result<(), ResolveError>
where
    W: Write,
{
    let profile = pprof::encode(stacks, lines);
    if profile.len() > MAX_UNPACKED {
        return Ok(());
    }
    let mut gzip = GzEncoder::new(Vec::new(), Compression::default());
    gzip.write_all(&profile)?;
    let profile = gzip.finish()?;
    if profile.len() as u64 <= profile::MAX_LENGTH {
        output.write_all(&profile::frame(&profile))?;
        output.flush()?;
    }
    Ok(())
}

/// The lines of each frame, by its index.
struct Names {
    lines: Vec<Vec<Line>>,
    /// How many more bytes of names and paths there is room for.
    room: usize,
}

impl Names {
    fn new(frames: usize) -> Self {
        Self {
            lines: vec![Vec::new(); frames],
            room: MAX_NAMES,
        }
    }

    /// Whether there was room for the calls at the frame at `index`.
    ///
    /// The outermost call is the function that a symbol names, so it keeps the symbol's name. Debug
    /// info often has only a short one. But only debug info tells the function `bench.cold` from the cold
    /// part of `bench`.
    fn add(&mut self, index: u32, calls: Vec<Call>) -> bool {
        let size = calls
            .iter()
            .map(|(function, file, _line)| function.len() + file.len())
            .sum();
        let Some(room) = self.room.checked_sub(size) else {
            return false;
        };
        let Some(lines) = self.lines.get_mut(index as usize) else {
            return true;
        };
        self.room = room;
        let symbol = lines.pop().map(|line| line.function);
        *lines = calls
            .into_iter()
            .map(|(function, file, line)| Line {
                function,
                file,
                line,
            })
            .collect();
        if let (Some(symbol), Some(outermost)) = (symbol, lines.last_mut())
            && !demangle::is_cut(&outermost.function, &symbol)
        {
            outermost.function = symbol;
        }
        lines.retain(|line| !line.function.is_empty());
        true
    }
}

/// The addresses that 1 file names.
struct Group {
    source: Source,
    /// Each address as the file knows it, with the indexes of the frames that are at it.
    addresses: BTreeMap<u64, Vec<u32>>,
    samples: u64,
}

impl Group {
    /// The user's leaves that may lack their direct caller.
    fn leaves(stacks: &Stacks) -> Vec<Self> {
        let leaves = stacks.stacks.iter().filter_map(|stack| {
            let leaf = stacks.user_leaf(stack)?;
            let frame = *stack.frames.get(leaf)?;
            (!stack.callers.is_empty()).then_some((frame, stack.samples))
        });
        Self::of(stacks, leaves)
    }

    fn all(stacks: &Stacks) -> Vec<Self> {
        let frames = stacks.stacks.iter().flat_map(|stack| {
            let samples = stack.samples;
            stack.frames.iter().map(move |frame| (*frame, samples))
        });
        Self::of(stacks, frames)
    }

    /// The groups of `frames`, each with its samples, the most sampled first.
    fn of<I>(stacks: &Stacks, frames: I) -> Vec<Self>
    where
        I: Iterator<Item = (u32, u64)>,
    {
        let mut groups: HashMap<Source, Self> = HashMap::new();
        let mut samples_of: BTreeMap<u32, u64> = BTreeMap::new();
        for (frame, samples) in frames {
            *samples_of.entry(frame).or_default() += samples;
        }
        for (index, samples) in samples_of {
            let Some((source, address)) = stacks
                .frames
                .get(index as usize)
                .and_then(|frame| source(stacks, *frame))
            else {
                continue;
            };
            let group = groups.entry(source.clone()).or_insert_with(|| Self {
                source,
                addresses: BTreeMap::new(),
                samples: 0,
            });
            group.addresses.entry(address).or_default().push(index);
            group.samples += samples;
        }
        let mut groups: Vec<Self> = groups.into_values().collect();
        groups.sort_by_key(|group| std::cmp::Reverse(group.samples));
        groups
    }

    /// Reads the file for `step` in a process of its own, and gives each frame's answer to `take`
    /// until that says no. A reader that fails or dies leaves what it had found.
    fn read<T, F>(&self, step: Step, deadline: Instant, mut take: F)
    where
        T: DeserializeOwned + Clone,
        F: FnMut(u32, T) -> bool,
    {
        let Self {
            source, addresses, ..
        } = self;
        let left = deadline.saturating_duration_since(Instant::now());
        let time = share(step, left);
        if time.is_zero() {
            return;
        }
        let task = Task {
            source: source.clone(),
            step,
            addresses: addresses.keys().copied().collect(),
        };
        let frames: Vec<&Vec<u32>> = addresses.values().collect();
        let ran = run_reader(&task, time, |answer| {
            let Ok((index, found)) = serde_json::from_slice::<(usize, T)>(answer) else {
                return false;
            };
            frames
                .get(index)
                .into_iter()
                .flat_map(|frames| frames.iter())
                .all(|frame| take(*frame, found.clone()))
        });
        // Only the files' own names are lost.
        drop(ran);
    }
}

/// How much of the time that is `left` 1 file may take for `step`.
fn share(step: Step, left: Duration) -> Duration {
    match step {
        Step::Callers | Step::Names => left.min(NAMES_TIME),
        Step::Lines => left,
    }
}

/// What names `frame`, with the address as that knows it.
fn source(stacks: &Stacks, frame: Frame) -> Option<(Source, u64)> {
    match frame {
        Frame::Kernel { address } => Some((Source::Kernel, address)),
        Frame::Anonymous { runtime, address } => {
            let Runtime { pid, started } = *stacks.runtimes.get(runtime as usize)?;
            let started = started?;
            Some((Source::Runtime { pid, started }, address))
        },
        Frame::File { map, address } => {
            let Map {
                start,
                offset,
                file,
                ..
            } = stacks.maps.get(map as usize)?;
            let file = stacks.files.get(*file as usize)?;
            let source = Source::Program {
                path: file.path.clone(),
                build_id: file.build_id.clone(),
                held: file.held,
            };
            let offset = address.checked_sub(*start)?.checked_add(*offset)?;
            // The kernel's own code in a process is no file.
            file.path.starts_with('/').then_some((source, offset))
        },
        Frame::Unknown { .. } => None,
    }
}

/// Runs a reader for `task`, and gives each line it writes to `take` until that says no, the reader
/// ends, or its `time` does.
fn run_reader<F>(task: &Task, time: Duration, mut take: F) -> io::Result<()>
where
    F: FnMut(&[u8]) -> bool,
{
    let deadline = Instant::now() + time;
    let limits = limits(available_memory()?, time);
    let mut reader = Command::new("/proc/self/exe")
        .arg(reader::COMMAND)
        .arg(serde_json::to_string(&limits)?)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    // The reader takes its whole task before it writes, so neither waits for the other. Its stdin
    // closes at the end of this statement.
    let handed = reader
        .stdin
        .take()
        .map(|stdin| serde_json::to_writer(io::BufWriter::new(stdin), task));
    let lines = reader.stdout.take().map(|stdout| {
        let (sender, lines) = sync_channel(64);
        (
            std::thread::spawn(move || send_lines(stdout, &sender)),
            lines,
        )
    });
    if let (Some(Ok(())), Some((_thread, lines))) = (&handed, &lines) {
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match lines.recv_timeout(left) {
                Ok(line) => {
                    if !take(&line) {
                        break;
                    }
                },
                Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => break,
            }
        }
    }
    // A reader that is already gone cannot be killed.
    drop(reader.kill());
    reader.wait()?;
    if let Some((thread, lines)) = lines {
        drop(lines);
        drop(thread.join());
    }
    Ok(())
}

/// What a reader may use of the memory that is `available` and of its `time`.
fn limits(available: u64, time: Duration) -> Limits {
    Limits {
        memory: available.div_euclid(2),
        time: u64::try_from(time.mul_f64(READING_SHARE).as_millis()).unwrap_or(u64::MAX),
    }
}

/// Sends each whole line of a reader, until the reader, the receiver, or the most that is taken ends.
fn send_lines<R>(stdout: R, sender: &SyncSender<Vec<u8>>)
where
    R: Read,
{
    let mut stdout = BufReader::new(stdout.take(MAX_OUTPUT));
    loop {
        let mut line = Vec::new();
        let read = stdout.read_until(b'\n', &mut line);
        // A line with no end is from a reader that died in the middle of it, or is cut.
        if read.is_err() || line.last() != Some(&b'\n') || sender.send(line).is_err() {
            return;
        }
    }
}

/// How many bytes the kernel can give to a new program.
fn available_memory() -> io::Result<u64> {
    let memory = std::fs::read_to_string("/proc/meminfo")?;
    memory
        .lines()
        .find_map(|line| line.strip_prefix("MemAvailable:"))
        .and_then(|rest| rest.split_whitespace().next()?.parse::<u64>().ok())
        .map(|kib| kib.saturating_mul(1024))
        .ok_or_else(|| io::Error::other("no MemAvailable in /proc/meminfo"))
}

#[cfg(test)]
mod tests {
    use std::time::SystemTime;

    use bencher_output_protocol::stacks::{ProgramFile, Stack};

    use super::*;

    fn call(function: &str, line: u32) -> Call {
        (function.to_owned(), "/bench.c".to_owned(), line)
    }

    // Kills a function that has 1 name with debug info and another without, so 2 builds of it do not
    // match, a call without a name that is drawn as one, and names that take memory without a limit.
    #[test]
    fn a_function_keeps_its_symbols_name_when_its_lines_are_found() {
        let mut names = Names::new(1);
        assert!(names.add(0, vec![("space::leaf(int)".to_owned(), String::new(), 0)]));

        assert!(names.add(0, vec![call("inlined", 3), call("", 5), call("leaf", 7)]));

        let lines: Vec<_> = names.lines[0]
            .iter()
            .map(|line| (line.function.as_str(), line.line))
            .collect();
        assert_eq!(lines, [("inlined", 3), ("space::leaf(int)", 7)]);

        // Room for 1 more of these, but not for 2.
        names.room = 30;
        assert!(names.add(0, vec![call("leaf", 3), call("leaf", 7)]));
        assert!(!names.add(0, vec![call("inlined", 3)]));
        assert_eq!(names.lines[0].len(), 2, "what was there stays");
    }

    // Kills Zig's function `cold` in `bench` that is shown as `bench`, as its symbol alone reads, a
    // part that LLVM split off, which debug info can name only as if the source did, and a symbol that
    // loses to the name of other code.
    #[test]
    fn only_a_last_word_that_no_compiler_adds_to_debug_info_is_kept() {
        for (debug, symbol, name) in [
            ("bench.cold", "bench", "bench.cold"),
            ("leaf.cold.1", "leaf", "leaf"),
            ("bench.cold.cfi", "bench", "bench.cold.cfi"),
            ("bench.cold", "same_code", "same_code"),
            ("bench.Cache.cold", "bench", "bench"),
        ] {
            let mut names = Names::new(1);
            assert!(names.add(0, vec![(symbol.to_owned(), String::new(), 0)]));

            assert!(names.add(0, vec![call("inlined", 3), call(debug, 7)]));

            let functions: Vec<_> = names.lines[0]
                .iter()
                .map(|line| line.function.as_str())
                .collect();
            assert_eq!(functions, ["inlined", name]);
        }
    }

    // Kills code that is named from the map file of a program that its process ran later, at the same
    // address.
    #[test]
    fn a_map_file_is_read_only_for_the_program_that_wrote_it() {
        const ADDRESS: u64 = 70_000;
        let started = Some(SystemTime::UNIX_EPOCH);
        let stacks = Stacks {
            runtimes: [None, started]
                .map(|started| Runtime { pid: 7, started })
                .into(),
            frames: (0..2)
                .map(|runtime| Frame::Anonymous {
                    runtime,
                    address: ADDRESS,
                })
                .collect(),
            stacks: vec![Stack {
                program: None,
                samples: 1,
                time: 1,
                frames: vec![0, 1],
                callers: Vec::new(),
            }],
            ..Stacks::default()
        };

        let groups = Group::all(&stacks);

        let addresses: Vec<_> = groups.into_iter().map(|group| group.addresses).collect();
        assert_eq!(addresses, [BTreeMap::from([(ADDRESS, vec![1])])]);
    }

    // Kills a profile that takes a reader of it far more memory than its own size says, as one of names
    // that all repeat.
    #[test]
    fn a_profile_too_large_to_unpack_is_not_written() {
        let stacks = Stacks {
            frames: vec![Frame::Kernel { address: 1 }],
            stacks: vec![Stack {
                program: None,
                samples: 1,
                time: 1,
                frames: vec![0],
                callers: Vec::new(),
            }],
            ..Stacks::default()
        };
        let written = |length| {
            let line = Line {
                function: "a".repeat(length),
                ..Line::default()
            };
            let mut output = Vec::new();
            write_profile(&stacks, &[vec![line]], &mut output).unwrap();
            output.len()
        };

        assert!(written(100) > 0);
        assert_eq!(written(MAX_UNPACKED), 0);
    }

    // Kills a reader that may take all the memory there is, so the kernel kills something for it, or
    // that has no time left to hand over what it found.
    #[test]
    fn a_reader_leaves_memory_and_time_for_the_helper() {
        let Limits { memory, time } = limits(1000, Duration::from_secs(10));

        assert!((1..=500).contains(&memory), "{memory}");
        assert!((1..10_000).contains(&time), "{time}");
    }

    // Kills a file that takes the time of every other one, and lines that are cut off with the names.
    #[test]
    fn slow_names_leave_time_for_the_other_files() {
        let left = Duration::from_secs(30);

        for step in [Step::Callers, Step::Names] {
            assert!(5 * share(step, left) < left, "{step:?}");
            assert_eq!(share(step, Duration::from_secs(1)), Duration::from_secs(1));
        }
        assert_eq!(share(Step::Lines, left), left);
    }

    // Kills a helper that keeps whatever a reader writes until its own memory is full, and half a line
    // that is taken for a whole one.
    #[test]
    fn a_reader_that_never_stops_writing_is_cut() {
        let endless = io::repeat(b'1').take(MAX_OUTPUT);
        let output = b"[1]\n".chain(endless).chain(&b"\n[2]\n"[..]);
        let (sender, lines) = sync_channel(4);

        send_lines(output, &sender);

        drop(sender);
        let lines: Vec<_> = lines.iter().map(|line| line.len()).collect();
        assert_eq!(lines, [4]);
    }

    // Kills a file of a few samples that uses up the time before the one that matters is read.
    #[test]
    fn the_most_sampled_file_is_read_first() {
        let samples = [1, 5, 3];
        let stacks = Stacks {
            files: ["/a", "/b", "/c"]
                .map(|path| ProgramFile {
                    path: path.to_owned(),
                    build_id: String::new(),
                    held: None,
                })
                .into(),
            maps: (0..3)
                .map(|file| Map {
                    start: 0,
                    end: 4096,
                    offset: 0,
                    file,
                })
                .collect(),
            frames: (0..3).map(|map| Frame::File { map, address: 1 }).collect(),
            stacks: (0..3)
                .zip(samples)
                .map(|(frame, samples)| Stack {
                    program: None,
                    samples,
                    time: samples,
                    frames: vec![frame],
                    callers: Vec::new(),
                })
                .collect(),
            ..Stacks::default()
        };

        let order: Vec<_> = Group::all(&stacks)
            .into_iter()
            .map(|group| group.samples)
            .collect();

        assert_eq!(order, [5, 3, 1]);
    }
}
