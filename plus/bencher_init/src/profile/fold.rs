//! Folds samples into counts of equal stacks, so a long command fits in little memory.

use std::collections::{HashMap, VecDeque};
use std::hash::Hash;
use std::ops::Range;
use std::time::SystemTime;

use bencher_output_protocol::stacks::{
    Caller, Counts, Frame, HeldFile, Map, Place, Program, ProgramFile, Runtime, Stack, Stacks,
};

use super::records::{Event, FileId, MAX_STACK, MapEvent, Record, Registers, Sample, Words};

/// About how many bytes of init's memory the tables may take.
const TABLE_BYTES: usize = 8 * 1024 * 1024;

/// The most mapped ranges of code kept, over every process.
const MAX_REGIONS: usize = 1 << 18;

/// How long a process is kept after its last thread has ended, in nanoseconds. The kernel records the
/// end first and may still sample what it does after.
const ENDING: u64 = 10_000_000;

/// The least the kernel uses as a marker in a call chain, `PERF_CONTEXT_MAX`.
const CONTEXT_MAX: u64 = u64::MAX - 4094;
/// `PERF_CONTEXT_KERNEL`.
const CONTEXT_KERNEL: u64 = u64::MAX - 127;
/// `PERF_CONTEXT_USER`.
const CONTEXT_USER: u64 = u64::MAX - 511;

/// How the kernel names a file that is only in memory, before the name it was made with.
const MEMORY_FILE: &[u8] = b"/memfd:";

/// Takes the records of every process in the order of their times.
pub(super) struct Folder<O> {
    /// The time of a record on the clock that stamps files.
    system_time: fn(u64) -> Option<SystemTime>,
    /// Opens a file that a process has mapped at the time given, and holds it open.
    open: O,
    /// Init's own pid, whose samples are left out.
    init: u32,
    /// The kernel's functions that start a program, or none if they are not known.
    execve: Vec<Range<u64>>,
    /// How many bytes the tables may still take.
    room: usize,
    processes: HashMap<u32, Process>,
    /// When each process ended, in order, until it is forgotten.
    ended: VecDeque<(u64, u32)>,
    regions: usize,
    files: Table<(String, String), ProgramFile>,
    maps: Table<Map, Map>,
    frames: Table<Frame, Frame>,
    /// By their pids, each with only its last one.
    runtimes: Table<u32, Runtime>,
    programs: Table<Program, Program>,
    stacks: HashMap<Key, Sampled>,
    counts: Counts,
}

/// What makes 2 samples equal. The process is not here, since processes that run 1 program at the
/// same addresses have the same stacks, and a frame that only 1 of them can name says which.
#[derive(PartialEq, Eq, Hash)]
struct Key {
    program: Option<u32>,
    frames: Vec<u32>,
    callers: Vec<Caller>,
}

/// How often a stack was sampled.
struct Sampled {
    samples: u64,
    /// The time that these samples stand for, in nanoseconds.
    time: u64,
}

struct Process {
    /// When it started its program.
    started: u64,
    program: Option<u32>,
    /// Whether it is init's copy of itself, which has not yet become the command.
    is_init: bool,
    /// Whether it has not been seen to run its program since that started. While the kernel is still
    /// in the `execve` that starts it, a sample's registers, and so the user's part of its stack, are
    /// those of the program before, whose addresses may be code of the new one too.
    is_starting: bool,
    threads: u32,
    /// In order, and none over another.
    regions: Vec<Region>,
}

impl Default for Process {
    fn default() -> Self {
        Self {
            started: 0,
            program: None,
            is_init: false,
            is_starting: false,
            threads: 1,
            regions: Vec::new(),
        }
    }
}

/// A range of code in a process.
#[derive(Debug, Clone, Copy)]
struct Region {
    start: u64,
    end: u64,
    code: Code,
}

#[derive(Debug, Clone, Copy)]
enum Code {
    /// The index of its map.
    File(u32),
    Anonymous,
}

impl<O> Folder<O>
where
    O: FnMut(&MapEvent<'_>, SystemTime) -> Option<HeldFile>,
{
    pub(super) fn new(
        init: u32,
        execve: Vec<Range<u64>>,
        system_time: fn(u64) -> Option<SystemTime>,
        open: O,
    ) -> Self {
        Self {
            system_time,
            open,
            init,
            execve,
            room: TABLE_BYTES,
            processes: HashMap::new(),
            ended: VecDeque::new(),
            regions: 0,
            files: Table::default(),
            maps: Table::default(),
            frames: Table::default(),
            runtimes: Table::default(),
            programs: Table::default(),
            stacks: HashMap::new(),
            counts: Counts::default(),
        }
    }

    /// Takes 1 record, which if it is a sample stands for `each` nanoseconds.
    pub(super) fn add(&mut self, record: &Record<'_>, each: u64) {
        self.forget_ended(record.time);
        match &record.event {
            Event::Fork { pid, parent } if pid == parent => {
                if let Some(process) = self.processes.get_mut(pid) {
                    process.threads = process.threads.saturating_add(1);
                }
            },
            Event::Fork { pid, parent } => self.fork(*pid, *parent, record.time),
            Event::Exec { pid, name } => self.exec(*pid, name, record.time),
            Event::Exit { pid } => self.exit(*pid, record.time),
            Event::Map(map) => self.map(map, record.time),
            Event::Sample(sample) => self.sample(sample, each),
        }
    }

    pub(super) fn finish(self, period: u64, duration: u64, exit_code: i32, lost: u64) -> Stacks {
        let Self {
            files,
            maps,
            frames,
            runtimes,
            programs,
            stacks,
            counts,
            ..
        } = self;
        let mut stacks: Vec<_> = stacks
            .into_iter()
            .map(|(key, Sampled { samples, time })| Stack {
                program: key.program,
                samples,
                time,
                frames: key.frames,
                callers: key.callers,
            })
            .collect();
        stacks.sort_unstable_by(|a, b| {
            (a.program, &a.frames, &a.callers).cmp(&(b.program, &b.frames, &b.callers))
        });
        Stacks {
            period,
            duration,
            files: files.values,
            maps: maps.values,
            frames: frames.values,
            runtimes: runtimes.values,
            programs: programs.values,
            stacks,
            counts: Counts { lost, ..counts },
            exit_code,
        }
    }

    fn fork(&mut self, pid: u32, parent: u32, time: u64) {
        let mut process = Process {
            started: time,
            is_init: parent == self.init,
            ..Process::default()
        };
        if let Some(parent) = self.processes.get(&parent) {
            process.program = parent.program;
            process.is_init = parent.is_init;
            process.regions.clone_from(&parent.regions);
        }
        self.start(pid, process);
    }

    /// The exec has ended every other thread, and unmapped what the old program had.
    fn exec(&mut self, pid: u32, name: &[u8], time: u64) {
        let name = String::from_utf8_lossy(name).into_owned();
        let program = self.program(Program { name, file: None });
        self.start(
            pid,
            Process {
                started: time,
                program,
                is_starting: true,
                ..Process::default()
            },
        );
    }

    /// Puts `process` in the place of what had the pid, whose map file is then no longer its own.
    fn start(&mut self, pid: u32, process: Process) {
        if let Some(runtime) = self.runtimes.indexes.remove(&pid)
            && let Some(runtime) = self.runtimes.values.get_mut(runtime as usize)
        {
            runtime.started = None;
        }
        self.replace(pid, process);
    }

    fn program(&mut self, program: Program) -> Option<u32> {
        let cost = 2 * program.name.len();
        let key = program.clone();
        self.programs.index(&mut self.room, cost, key, || program)
    }

    fn exit(&mut self, pid: u32, time: u64) {
        if let Some(process) = self.processes.get_mut(&pid) {
            process.threads = process.threads.saturating_sub(1);
            if process.threads == 0 {
                self.ended.push_back((time, pid));
            }
        }
    }

    fn forget_ended(&mut self, now: u64) {
        while let Some((_time, pid)) = self
            .ended
            .pop_front_if(|(time, _pid)| time.saturating_add(ENDING) <= now)
        {
            // A new process may have the pid by now.
            if self
                .processes
                .get(&pid)
                .is_some_and(|process| process.threads == 0)
            {
                self.remove(pid);
            }
        }
    }

    fn replace(&mut self, pid: u32, mut process: Process) {
        self.remove(pid);
        self.regions += process.regions.len();
        // All of its code is then unknown, which is better than some of it wrong.
        if self.regions > MAX_REGIONS {
            self.regions -= process.regions.len();
            process.regions.clear();
        }
        self.processes.insert(pid, process);
    }

    fn remove(&mut self, pid: u32) -> Option<Process> {
        let process = self.processes.remove(&pid)?;
        self.regions -= process.regions.len();
        Some(process)
    }

    fn map(&mut self, event: &MapEvent<'_>, time: u64) {
        let MapEvent {
            pid,
            start,
            end,
            path,
            ..
        } = *event;
        let program = self
            .processes
            .get(&pid)
            .and_then(|process| self.programs.values.get(process.program? as usize));
        // A program is run from the first file that it maps. The kernel records a mapping of it again
        // when the program changes the protection of its code.
        let is_program = path.starts_with(MEMORY_FILE)
            && program.is_some_and(|program| {
                program
                    .file
                    .is_none_or(|file| self.files.indexes.get(&file_key(event)) == Some(&file))
            });
        let unfiled = program.filter(|program| program.file.is_none()).cloned();
        let code = if is_anonymous(path) && !is_program {
            Code::Anonymous
        } else if let Some(map) = self.file_map(event, time) {
            Code::File(map)
        } else {
            return;
        };
        let mut process = self.remove(pid).unwrap_or_default();
        if let Code::File(map) = code
            && let Some(map) = self.maps.values.get(map as usize)
            && let Some(program) = unfiled
        {
            let program = Program {
                file: Some(map.file),
                ..program
            };
            process.program = self.program(program).or(process.program);
        }
        cover(&mut process.regions, Region { start, end, code });
        self.replace(pid, process);
    }

    fn file_map(&mut self, event: &MapEvent<'_>, time: u64) -> Option<u32> {
        let key = file_key(event);
        let (path, id) = key.clone();
        let build_id = match event.file {
            FileId::BuildId(_) => id,
            FileId::Inode { .. } => String::new(),
        };
        let system_time = self.system_time;
        let open = &mut self.open;
        let cost = 2 * path.len();
        let file = self
            .files
            .index(&mut self.room, cost, key, || ProgramFile {
                held: path
                    .starts_with('/')
                    .then(|| open(event, system_time(time)?))
                    .flatten(),
                path,
                build_id,
            })?;
        let map = Map {
            start: event.start,
            end: event.end,
            offset: event.offset,
            file,
        };
        self.maps.index(&mut self.room, 0, map, || map)
    }

    fn sample(&mut self, sample: &Sample<'_>, each: u64) {
        let pid = sample.pid;
        if let Some(process) = self.processes.get_mut(&pid)
            && process.is_starting
        {
            process.is_starting = may_be_in(sample.chain, &self.execve);
        }
        let process = self.processes.get(&pid);
        if pid == self.init || process.is_some_and(|process| process.is_init) {
            return;
        }
        let program = process.and_then(|process| process.program);
        let started = process.map_or(0, |process| process.started);
        let runtime = self.runtimes.next(&pid);
        let regions = process.map_or(&[][..], |process| process.regions.as_slice());
        let has_user = process.is_none_or(|process| !process.is_starting);
        let Unwound { frames, leaf, cut } = unwind(sample.chain, has_user, |address| {
            find(regions, runtime, address)
        });
        self.counts.cut += u64::from(cut);
        let callers: Vec<(Place, Frame)> = leaf
            .zip(sample.registers)
            .filter(|(leaf, registers)| registers.instruction == *leaf)
            .map_or_default(|(_leaf, registers)| {
                candidates(registers, sample.stack)
                    .filter_map(|(place, address)| {
                        Some((place, find(regions, runtime, address.checked_sub(1)?)?))
                    })
                    .collect()
            });

        let room = &mut self.room;
        let table = &mut self.frames;
        let runtimes = &mut self.runtimes;
        let system_time = self.system_time;
        let mut index = |frame: Frame| {
            if matches!(frame, Frame::Anonymous { .. }) {
                runtimes.index(room, 0, pid, || Runtime {
                    pid,
                    started: system_time(started),
                })?;
            }
            table.index(room, 0, frame, || frame)
        };
        let key = frames
            .into_iter()
            .map(&mut index)
            .collect::<Option<Vec<_>>>()
            .and_then(|frames| {
                let callers = callers
                    .into_iter()
                    .map(|(place, frame)| {
                        Some(Caller {
                            place,
                            frame: index(frame)?,
                        })
                    })
                    .collect::<Option<_>>()?;
                Some(Key {
                    program,
                    frames,
                    callers,
                })
            });
        if !key.is_some_and(|key| self.count(key, each)) {
            self.counts.overflowed += 1;
        }
    }

    /// Whether the table had the stack, or room for it.
    fn count(&mut self, key: Key, each: u64) -> bool {
        if let Some(sampled) = self.stacks.get_mut(&key) {
            sampled.samples += 1;
            sampled.time = sampled.time.saturating_add(each);
            return true;
        }
        let cost = size_of::<(Key, Sampled)>()
            + key.frames.len() * size_of::<u32>()
            + key.callers.len() * size_of::<Caller>();
        let has_room = spend(&mut self.room, cost);
        if has_room {
            let sampled = Sampled {
                samples: 1,
                time: each,
            };
            self.stacks.insert(key, sampled);
        }
        has_room
    }
}

/// The path of a mapped file, and what tells it from another at that path: its build id, or else its
/// inode.
fn file_key(event: &MapEvent<'_>) -> (String, String) {
    let id = match event.file {
        FileId::BuildId(id) => hex::encode(id),
        FileId::Inode {
            major,
            minor,
            inode,
        } => format!("{major}:{minor}:{inode}"),
    };
    (String::from_utf8_lossy(event.path).into_owned(), id)
}

/// Whether a call chain may be in 1 of the kernel's `functions`. Without any, it may be unless its
/// leaf is the user's.
fn may_be_in(chain: Words<'_>, functions: &[Range<u64>]) -> bool {
    if functions.is_empty() {
        return chain.iter().next() != Some(CONTEXT_USER);
    }
    chain
        .iter()
        .filter(|word| *word < CONTEXT_MAX)
        .any(|word| functions.iter().any(|function| function.contains(&word)))
}

struct Unwound {
    frames: Vec<Frame>,
    /// The address of the user's leaf, if it is code of a file.
    leaf: Option<u64>,
    /// Whether the stack ends at an unknown frame.
    cut: bool,
}

/// The frames of a call chain, where `find` finds the frame of a user's address, without the user's
/// part unless it `has_user`.
fn unwind<F>(chain: Words<'_>, has_user: bool, find: F) -> Unwound
where
    F: Fn(u64) -> Option<Frame>,
{
    let mut unwound = Unwound {
        frames: Vec::new(),
        leaf: None,
        cut: false,
    };
    let mut context = 0;
    let mut is_leaf = true;
    let mut depth = 0;
    for word in chain.iter() {
        if word >= CONTEXT_MAX {
            context = word;
            is_leaf = true;
            continue;
        }
        // The outermost frame of a thread returns to 0.
        if word == 0 || (context == CONTEXT_USER && !has_user) {
            return unwound;
        }
        depth += 1;
        let address = if is_leaf { word } else { word - 1 };
        if context == CONTEXT_KERNEL {
            unwound.frames.push(Frame::Kernel { address });
        } else if context == CONTEXT_USER {
            let Some(frame) = find(address) else {
                unwound.frames.push(Frame::Unknown { address });
                unwound.cut = true;
                return unwound;
            };
            unwound.frames.push(frame);
            if is_leaf && matches!(frame, Frame::File { .. }) {
                unwound.leaf = Some(address);
            }
        }
        is_leaf = false;
    }
    if depth >= MAX_STACK {
        unwound.frames.push(Frame::Unknown { address: 0 });
        unwound.cut = true;
    }
    unwound
}

/// Puts `new` in the place of what it covers of `regions`, and keeps the rest of those around it.
fn cover(regions: &mut Vec<Region>, new: Region) {
    let Region { start, end, .. } = new;
    if start >= end {
        return;
    }
    let first = regions.partition_point(|region| region.end <= start);
    let last = regions.partition_point(|region| region.start < end);
    let covered = regions.get(first..last).unwrap_or_default();
    let before = covered.first().filter(|region| region.start < start);
    let before = before.map(|region| Region {
        end: start,
        ..*region
    });
    let after = covered.last().filter(|region| region.end > end);
    let after = after.map(|region| Region {
        start: end,
        ..*region
    });
    regions.splice(
        first..last,
        [before, Some(new), after].into_iter().flatten(),
    );
}

fn find(regions: &[Region], runtime: u32, address: u64) -> Option<Frame> {
    Some(match region(regions, address)?.code {
        Code::File(map) => Frame::File { map, address },
        Code::Anonymous => Frame::Anonymous { runtime, address },
    })
}

fn region(regions: &[Region], address: u64) -> Option<&Region> {
    regions
        .get(regions.partition_point(|region| region.end <= address))
        .filter(|region| region.start <= address)
}

/// Where a function that has not set up a frame may keep its return address, with what is there now.
/// The place that the frame pointer already led the kernel to is left out.
#[cfg(target_arch = "x86_64")]
fn candidates(registers: Registers, stack: Words<'_>) -> impl Iterator<Item = (Place, u64)> {
    let linked = registers
        .frame
        .wrapping_add(8)
        .wrapping_sub(registers.stack);
    (0..=u8::MAX)
        .zip(stack.iter())
        .filter(move |(slot, _address)| u64::from(*slot) * 8 != linked)
        .map(|(slot, address)| (Place::Stack(slot), address))
}

/// Where a function that has not set up a frame keeps its return address: the link register, whose
/// high bits may hold a signature. A return address on the stack is in a frame record, which the
/// frame pointer already led the kernel to.
#[cfg(target_arch = "aarch64")]
fn candidates(registers: Registers, _stack: Words<'_>) -> impl Iterator<Item = (Place, u64)> {
    const ADDRESS: u64 = (1 << 48) - 1;
    std::iter::once((Place::LinkRegister, registers.link & ADDRESS))
}

/// Code that no file holds, as the kernel names it.
fn is_anonymous(path: &[u8]) -> bool {
    // Memory that is shared, or in huge pages, is in a file that only the kernel sees.
    const SHARED: [&[u8]; 4] = [b"//", MEMORY_FILE, b"/dev/zero", b"/anon_hugepage"];
    path.is_empty()
        || path == b"[heap]"
        || path == b"[stack]"
        || SHARED.iter().any(|prefix| path.starts_with(prefix))
}

/// Values in the order first seen, each with its index.
struct Table<K, V> {
    indexes: HashMap<K, u32>,
    values: Vec<V>,
}

impl<K, V> Default for Table<K, V> {
    fn default() -> Self {
        Self {
            indexes: HashMap::new(),
            values: Vec::new(),
        }
    }
}

impl<K, V> Table<K, V>
where
    K: Eq + Hash,
{
    /// The index that `key` has, or gets if it is added now.
    fn next(&self, key: &K) -> u32 {
        let index = self.indexes.get(key).copied();
        index.unwrap_or_else(|| u32::try_from(self.values.len()).unwrap_or(u32::MAX))
    }

    /// The index of `key`, for which `value` is made if it is new, or none once there is no `room`
    /// for it and the `cost` of what it points to.
    fn index<F>(&mut self, room: &mut usize, cost: usize, key: K, value: F) -> Option<u32>
    where
        F: FnOnce() -> V,
    {
        if let Some(index) = self.indexes.get(&key) {
            return Some(*index);
        }
        let index = u32::try_from(self.values.len()).ok()?;
        if !spend(room, size_of::<(K, u32)>() + size_of::<V>() + cost) {
            return None;
        }
        self.indexes.insert(key, index);
        self.values.push(value());
        Some(index)
    }
}

/// Whether `room` had `cost` bytes left, which it then no longer has.
fn spend(room: &mut usize, cost: usize) -> bool {
    room.checked_sub(cost).is_some_and(|left| {
        *room = left;
        true
    })
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, SystemTime};

    use hegel::{TestCase, generators as gs};

    use super::super::records::{self, tests::Ring};
    use super::*;

    const INIT: u32 = 1;
    const COMMAND: u32 = 7;
    /// Where the kernel's `execve` is.
    const EXECVE: Range<u64> = 200..300;

    /// Each sample stands for its own time and 1000 ns more.
    fn folded(ring: &Ring) -> Stacks {
        folded_with(ring, vec![EXECVE], |_event, _time| None)
    }

    fn folded_with<O>(ring: &Ring, execve: Vec<Range<u64>>, open: O) -> Stacks
    where
        O: FnMut(&MapEvent<'_>, SystemTime) -> Option<HeldFile>,
    {
        fold(ring, Folder::new(INIT, execve, |time| Some(at(time)), open))
    }

    /// Folded in `room` bytes, in place of the 8 MiB that a folder has at most.
    fn folded_in(ring: &Ring, room: usize) -> Stacks {
        let mut folder = Folder::new(
            INIT,
            vec![EXECVE],
            |time| Some(at(time)),
            |_event, _time| None,
        );
        assert!(folder.room <= 8 * 1024 * 1024, "{}", folder.room);
        folder.room = room;
        fold(ring, folder)
    }

    fn fold<O>(ring: &Ring, mut folder: Folder<O>) -> Stacks
    where
        O: FnMut(&MapEvent<'_>, SystemTime) -> Option<HeldFile>,
    {
        let mut bytes = ring.0.as_slice();
        while let Some(length) = records::length(bytes) {
            let (record, rest) = bytes.split_at(length);
            if let Some(record) = records::read(record) {
                folder.add(&record, 1_000 + record.time);
            }
            bytes = rest;
        }
        folder.finish(1, 1, 0, 0)
    }

    fn at(time: u64) -> SystemTime {
        SystemTime::UNIX_EPOCH + Duration::from_nanos(time)
    }

    /// The code of `path` at `start`, 4 KiB long.
    fn code(pid: u32, start: u64, path: &str) -> MapEvent<'_> {
        MapEvent {
            pid,
            start,
            end: start + 4096,
            offset: 0,
            file: FileId::BuildId(&[1]),
            path: path.as_bytes(),
        }
    }

    fn inode(inode: u64) -> FileId<'static> {
        FileId::Inode {
            major: 8,
            minor: 1,
            inode,
        }
    }

    /// A ring in which init has started the command `bench`, whose code is at 4096.
    fn started() -> Ring {
        let mut ring = Ring::default();
        ring.fork(0, COMMAND, INIT);
        ring.exec(0, COMMAND, "bench");
        ring.map(0, &code(COMMAND, 4096, "/bin/bench"));
        ring
    }

    fn user(addresses: &[u64]) -> Vec<u64> {
        [&[CONTEXT_USER], addresses].concat()
    }

    /// Each stack as `program: frame frame`, with its samples, in order.
    fn readable(stacks: &Stacks) -> Vec<(String, u64)> {
        let mut readable: Vec<_> = stacks
            .stacks
            .iter()
            .map(|stack| {
                let program = stack
                    .program
                    .map_or("-", |program| &stacks.programs[program as usize].name);
                let frames: Vec<_> = stack
                    .frames
                    .iter()
                    .map(|frame| frame_name(stacks, *frame))
                    .collect();
                (format!("{program}: {}", frames.join(" ")), stack.samples)
            })
            .collect();
        readable.sort_unstable();
        readable
    }

    fn frame_name(stacks: &Stacks, frame: u32) -> String {
        match stacks.frames[frame as usize] {
            Frame::Kernel { address } => format!("k{address}"),
            Frame::File { map, address } => {
                let file = stacks.maps[map as usize].file as usize;
                format!("{}+{address}", stacks.files[file].path)
            },
            Frame::Anonymous { runtime, address } => {
                let Runtime { pid, started } = stacks.runtimes[runtime as usize];
                let mark = if started.is_some() { "" } else { " before" };
                format!("{pid}{mark}+{address}")
            },
            Frame::Unknown { address } => format!("?{address}"),
        }
    }

    // Kills a leaf looked up 1 byte early, a caller looked up at its return address, kernel frames
    // under the user's, stacks that are equal but stay apart, a sample that counts for another's time,
    // and a thread start's return to 0 that reads as a frame outside every mapping.
    #[test]
    fn equal_stacks_are_1_with_a_count() {
        let mut ring = started();
        ring.sample(1, COMMAND, &user(&[4100, 4201, 0]), None, &[]);
        ring.sample(2, COMMAND, &user(&[4100, 4201]), None, &[]);
        let through_kernel = [&[CONTEXT_KERNEL, 90, 81], user(&[4100]).as_slice()].concat();
        ring.sample(3, COMMAND, &through_kernel, None, &[]);

        let stacks = folded(&ring);

        assert_eq!(
            readable(&stacks),
            [
                ("bench: /bin/bench+4100 /bin/bench+4200".to_owned(), 2),
                ("bench: k90 k80 /bin/bench+4100".to_owned(), 1),
            ]
        );
        let mut times: Vec<_> = stacks.stacks.iter().map(|stack| stack.time).collect();
        times.sort_unstable();
        assert_eq!(times, [1_003, 1_001 + 1_002]);
        assert_eq!(stacks.counts, Counts::default());
    }

    // Kills a fork that loses its parent's code, an exec that keeps the old program's, a new mapping
    // that leaves the one it replaced, and a pid that is used again but keeps what the last process
    // had.
    #[test]
    fn each_process_has_the_code_it_has_mapped_at_that_time() {
        const CHILD: u32 = 8;
        let mut ring = started();
        ring.fork(1, CHILD, COMMAND);
        ring.sample(2, CHILD, &user(&[4100]), None, &[]);
        ring.exec(3, CHILD, "tool");
        ring.sample(4, CHILD, &user(&[4100]), None, &[]);
        ring.map(5, &code(CHILD, 4096, "/bin/tool"));
        ring.sample(6, CHILD, &user(&[4100]), None, &[]);
        ring.map(7, &code(CHILD, 4000, "/lib/new.so"));
        ring.sample(8, CHILD, &user(&[4100]), None, &[]);
        ring.exit(9, CHILD);
        let later = 1_000_000_000;
        ring.map(later, &code(CHILD, 8192, "/bin/other"));
        ring.sample(later + 1, CHILD, &user(&[4100]), None, &[]);
        ring.sample(later + 2, COMMAND, &user(&[4100]), None, &[]);

        assert_eq!(
            readable(&folded(&ring)),
            [
                ("-: ?4100".to_owned(), 1),
                ("bench: /bin/bench+4100".to_owned(), 2),
                ("tool: /bin/tool+4100".to_owned(), 1),
                ("tool: /lib/new.so+4100".to_owned(), 1),
                ("tool: ?4100".to_owned(), 1),
            ]
        );
    }

    // Kills a mapping that takes the rest of the code around it with it, as when a program changes the
    // protection of 1 page of its own, and a rest whose place in its file is lost.
    #[test]
    fn a_mapping_replaces_only_the_code_it_covers() {
        let long = |start: u64, end: u64, offset, path| MapEvent {
            end,
            offset,
            ..code(COMMAND, start, path)
        };
        let mut ring = started();
        ring.map(1, &long(10_000, 20_000, 512, "/bin/bench"));
        ring.map(2, &long(20_000, 30_000, 0, "/lib/libc.so"));
        ring.map(3, &long(12_000, 13_000, 2512, "/lib/patch.so"));
        ring.map(4, &long(19_000, 21_000, 0, "//anon"));
        let addresses = [
            4100, 11_999, 12_000, 12_999, 13_000, 18_999, 19_000, 20_999, 21_000, 30_000,
        ];
        for address in addresses {
            ring.sample(5, COMMAND, &user(&[address]), None, &[]);
        }

        let stacks = folded(&ring);

        let mut found: Vec<_> = stacks
            .stacks
            .iter()
            .map(|stack| stacks.frames[stack.frames[0] as usize])
            .map(|frame| match frame {
                Frame::File { map, address } => {
                    let Map {
                        start,
                        offset,
                        file,
                        ..
                    } = stacks.maps[map as usize];
                    let path = stacks.files[file as usize].path.as_str();
                    (address, path, address - start + offset)
                },
                Frame::Anonymous { address, .. } => (address, "anonymous", 0),
                Frame::Unknown { address } => (address, "unknown", 0),
                Frame::Kernel { .. } => panic!("no sample was in the kernel"),
            })
            .collect();
        found.sort_unstable();
        assert_eq!(
            found,
            [
                (4100, "/bin/bench", 4),
                (11_999, "/bin/bench", 2511),
                (12_000, "/lib/patch.so", 2512),
                (12_999, "/lib/patch.so", 3511),
                (13_000, "/bin/bench", 3512),
                (18_999, "/bin/bench", 9511),
                (19_000, "anonymous", 0),
                (20_999, "anonymous", 0),
                (21_000, "/lib/libc.so", 1000),
                (30_000, "unknown", 0),
            ]
        );
    }

    // Kills code that is looked up in another place than where it was mapped last, in any order, and a
    // list that breaks on a mapping of nothing.
    #[hegel::test]
    fn property_code_is_where_it_was_mapped_last(tc: TestCase) {
        let mut regions = Vec::new();
        let mut expected = [None; 16];
        for map in 0..tc.draw(gs::integers::<u32>().max_value(12)) {
            let start = tc.draw(gs::integers::<usize>().max_value(8));
            let end = start + tc.draw(gs::integers::<usize>().max_value(6));
            expected[start..end].fill(Some(map));
            let new = Region {
                start: start as u64,
                end: end as u64,
                code: Code::File(map),
            };
            cover(&mut regions, new);
        }

        for (address, expected) in (0..).zip(expected) {
            let found = find(&regions, 1, address);
            let expected = expected.map(|map| Frame::File { map, address });
            assert_eq!(found, expected);
        }
    }

    // Kills a process forgotten once its first thread ends, and a new thread taken for a process.
    #[test]
    fn a_process_keeps_its_code_until_its_last_thread_ends() {
        let mut ring = started();
        ring.fork(1, COMMAND, COMMAND);
        ring.exit(2, COMMAND);
        ring.sample(1_000_000_000, COMMAND, &user(&[4100]), None, &[]);

        assert_eq!(
            readable(&folded(&ring)),
            [("bench: /bin/bench+4100".to_owned(), 1)]
        );
    }

    // Kills a sample of a process that is still ending, right after the record of its end, that has
    // no program and is cut, and a new process that takes over what an old one with its pid had.
    #[test]
    fn a_process_keeps_its_name_and_its_code_while_it_ends() {
        let mut ring = started();
        ring.exit(1_000, COMMAND);
        ring.sample(9_000, COMMAND, &user(&[4100]), None, &[]);
        ring.fork(10_000, 8, INIT);
        ring.exec(11_000, 8, "next");
        ring.fork(12_000, COMMAND, 8);
        ring.sample(13_000, COMMAND, &user(&[4100]), None, &[]);
        ring.sample(1_000_000_000, COMMAND, &user(&[4100]), None, &[]);

        let stacks = folded(&ring);

        assert_eq!(
            readable(&stacks),
            [
                ("bench: /bin/bench+4100".to_owned(), 1),
                ("next: ?4100".to_owned(), 2),
            ]
        );
    }

    // Kills a profile that shows init at work, or the copy of init that is about to run the command,
    // and one that leaves out a process the command's own child starts.
    #[test]
    fn init_is_left_out_and_every_process_of_the_command_is_not() {
        let mut ring = Ring::default();
        ring.sample(0, INIT, &user(&[4100]), None, &[]);
        ring.fork(1, COMMAND, INIT);
        ring.sample(2, COMMAND, &user(&[4100]), None, &[]);
        ring.exec(3, COMMAND, "bench");
        ring.fork(4, 8, COMMAND);
        ring.fork(5, 9, 8);
        ring.sample(6, 9, &[CONTEXT_KERNEL, 90], None, &[]);

        assert_eq!(readable(&folded(&ring)), [("bench: k90".to_owned(), 1)]);
    }

    // Kills a stack that goes on past a frame outside every mapping, which is noise, and a cut that is
    // not counted.
    #[test]
    fn a_stack_ends_at_its_first_frame_outside_every_mapping() {
        let mut ring = started();
        ring.sample(1, COMMAND, &user(&[4100, 99_001, 4201]), None, &[]);

        let stacks = folded(&ring);

        assert_eq!(
            readable(&stacks),
            [("bench: /bin/bench+4100 ?99000".to_owned(), 1)]
        );
        assert_eq!(stacks.counts.cut, 1);
    }

    // Kills a stack that the kernel cut at its own limit but that reads as whole, whose outermost frame
    // looks like where the program starts, and a whole one of just that depth that counts as cut.
    #[test]
    fn a_stack_as_deep_as_the_kernel_follows_is_cut() {
        const DEEPEST: usize = 127;
        let kernel = [CONTEXT_KERNEL, 90, 81];
        let sampled = |users: usize, ends: &[u64]| {
            let mut ring = started();
            let chain = [&kernel, user(&vec![4201; users]).as_slice(), ends].concat();
            ring.sample(1, COMMAND, &chain, None, &[]);
            let stacks = folded(&ring);
            let last = *stacks.stacks[0].frames.last().unwrap();
            (stacks.counts.cut, frame_name(&stacks, last))
        };

        let bench = "/bin/bench+4200".to_owned();
        assert_eq!(sampled(DEEPEST - 3, &[]), (0, bench.clone()));
        assert_eq!(sampled(DEEPEST - 2, &[]), (1, "?0".to_owned()));
        assert_eq!(sampled(DEEPEST - 3, &[0]), (0, bench));
    }

    // Kills a stack of a process that is starting a program, whose registers are still those of the
    // program before, although the new program has code at the same address, and a stack that loses its
    // user's part once the program runs, or while it starts another itself.
    #[test]
    fn a_program_that_is_starting_has_only_the_kernels_frames() {
        let in_kernel = |kernel: &[u64]| [&[CONTEXT_KERNEL], kernel, &user(&[4100])].concat();
        let in_execve = in_kernel(&[90, 251]);
        let mut ring = started();
        ring.sample(1, COMMAND, &user(&[4100]), None, &[]);
        ring.sample(1, COMMAND, &in_execve, None, &[]);
        ring.exec(2, COMMAND, "next");
        ring.sample(3, COMMAND, &in_execve, None, &[]);
        ring.map(4, &code(COMMAND, 4096, "/bin/next"));
        ring.sample(5, COMMAND, &in_execve, None, &[]);
        ring.sample(6, COMMAND, &in_kernel(&[90]), None, &[]);
        ring.sample(7, COMMAND, &in_execve, None, &[]);
        ring.exec(8, COMMAND, "last");
        ring.sample(9, COMMAND, &user(&[99_001]), None, &[]);

        let stacks = folded(&ring);

        assert_eq!(
            readable(&stacks),
            [
                ("bench: /bin/bench+4100".to_owned(), 1),
                ("bench: k90 k250 /bin/bench+4100".to_owned(), 1),
                ("last: ?99001".to_owned(), 1),
                ("next: k90 /bin/next+4100".to_owned(), 1),
                // Before it has mapped its file, and then after.
                ("next: k90 k250".to_owned(), 1),
                ("next: k90 k250".to_owned(), 1),
                ("next: k90 k250 /bin/next+4100".to_owned(), 1),
            ]
        );
        assert_eq!(stacks.counts.cut, 1);
    }

    // Kills a stack of the program before under the name of the new one where the kernel's functions
    // are not known, and 1 that has no user's part once the new program was seen to run.
    #[test]
    fn a_program_has_only_the_kernels_frames_until_it_runs_where_execve_is_not_known() {
        let in_kernel = [&[CONTEXT_KERNEL, 90], user(&[4100]).as_slice()].concat();
        let mut ring = started();
        ring.sample(1, COMMAND, &user(&[4100]), None, &[]);
        ring.exec(2, COMMAND, "next");
        ring.map(3, &code(COMMAND, 4096, "/bin/next"));
        ring.sample(4, COMMAND, &in_kernel, None, &[]);
        ring.sample(5, COMMAND, &[], None, &[]);
        ring.sample(6, COMMAND, &in_kernel, None, &[]);
        ring.sample(7, COMMAND, &user(&[4100]), None, &[]);
        ring.sample(8, COMMAND, &in_kernel, None, &[]);

        let stacks = folded_with(&ring, Vec::new(), |_event, _time| None);

        assert_eq!(
            readable(&stacks),
            [
                ("bench: /bin/bench+4100".to_owned(), 1),
                ("next: ".to_owned(), 1),
                ("next: /bin/next+4100".to_owned(), 1),
                ("next: k90".to_owned(), 2),
                ("next: k90 /bin/next+4100".to_owned(), 1),
            ]
        );
        assert_eq!(stacks.counts.cut, 0);
    }

    // Kills a kernel whose last function is for `execve`, so its range has no end, and that has every
    // program start for good since the marks between the parts of a stack are in the range.
    #[test]
    fn the_marks_of_a_stack_are_in_no_function() {
        const LAST: Range<u64> = 100_000..u64::MAX;
        let mut ring = started();
        let chain = [&[CONTEXT_KERNEL, 90], user(&[4100]).as_slice()].concat();
        ring.sample(1, COMMAND, &chain, None, &[]);

        let stacks = folded_with(&ring, vec![LAST], |_event, _time| None);

        assert_eq!(
            readable(&stacks),
            [("bench: k90 /bin/bench+4100".to_owned(), 1)]
        );
    }

    // Kills a process whose own call of `execve` has no caller, since the program that started it had
    // not been seen to run.
    #[test]
    fn a_program_that_starts_a_process_has_started_itself() {
        let mut ring = started();
        ring.fork(1, 8, COMMAND);
        let chain = [&[CONTEXT_KERNEL, 251], user(&[4100]).as_slice()].concat();
        ring.sample(2, 8, &chain, None, &[]);

        assert_eq!(
            readable(&folded(&ring)),
            [("bench: k251 /bin/bench+4100".to_owned(), 1)]
        );
    }

    // Kills code that a process made while it ran named after no process, whose map file is then
    // never found, and 2 processes that share 1 stack of it.
    #[test]
    fn code_that_a_process_made_belongs_to_that_process() {
        // The kernel names memory that is shared, or in huge pages, after a file of its own.
        for path in [
            "//anon",
            "/memfd:doublemapper (deleted)",
            "/dev/zero (deleted)",
            "/anon_hugepage (deleted)",
        ] {
            let mut ring = started();
            ring.map(1, &code(COMMAND, 20_480, path));
            ring.fork(2, 8, COMMAND);
            for pid in [COMMAND, 8] {
                ring.sample(3, pid, &user(&[20_500]), None, &[]);
            }

            assert_eq!(
                readable(&folded(&ring)),
                [
                    ("bench: 7+20500".to_owned(), 1),
                    ("bench: 8+20500".to_owned(), 1)
                ],
                "{path}"
            );
        }
    }

    // Kills code that is named from the map file of a later program with the same pid, be it 1 that the
    // process became, with such code or without, or a new process, and a last program whose map file is
    // told by another time than that of its own start.
    #[test]
    fn only_the_last_program_of_a_pid_has_its_map_file() {
        const ENDS: u32 = 8;
        const BECOMES_TOOL: u32 = 9;
        const LATER: u64 = 1_000_000_000;
        let made = user(&[20_500]);
        let mut ring = started();
        ring.map(1, &code(COMMAND, 20_480, "//anon"));
        ring.sample(2, COMMAND, &made, None, &[]);
        ring.exec(3, COMMAND, "next");
        ring.map(4, &code(COMMAND, 20_480, "//anon"));
        ring.sample(5, COMMAND, &made, None, &[]);
        // A thread is no new program.
        ring.fork(6, COMMAND, COMMAND);
        ring.sample(7, COMMAND, &made, None, &[]);
        for pid in [ENDS, BECOMES_TOOL] {
            ring.fork(8, pid, COMMAND);
            ring.sample(9, pid, &made, None, &[]);
        }
        ring.exit(10, ENDS);
        ring.exec(11, BECOMES_TOOL, "tool");
        ring.fork(LATER, ENDS, COMMAND);
        ring.sample(LATER + 1, ENDS, &made, None, &[]);

        let stacks = folded(&ring);

        assert_eq!(
            readable(&stacks),
            [
                ("bench: 7 before+20500".to_owned(), 1),
                ("next: 7+20500".to_owned(), 2),
                ("next: 8 before+20500".to_owned(), 1),
                ("next: 8+20500".to_owned(), 1),
                ("next: 9 before+20500".to_owned(), 1),
            ]
        );
        let started: Vec<_> = stacks
            .runtimes
            .iter()
            .filter_map(|runtime| Some((runtime.pid, runtime.started?)))
            .collect();
        assert_eq!(started, [(COMMAND, at(3)), (ENDS, at(LATER))]);
    }

    // Kills a profile that comes out in another order each time it is taken.
    #[test]
    fn the_same_samples_give_the_same_profile() {
        let mut ring = started();
        for address in 4100..4200 {
            ring.sample(1, COMMAND, &user(&[address]), None, &[]);
        }

        assert_eq!(folded(&ring), folded(&ring));
    }

    // Kills a library taken for the program that ran, a program that loses its file because it maps
    // more, 1 program run twice that counts as 2, and a script named like the program it starts whose
    // shell is taken for that program.
    #[test]
    fn a_program_is_its_name_and_the_first_file_it_maps() {
        const SCRIPT: u32 = 8;
        let mut ring = started();
        ring.map(1, &code(COMMAND, 8192, "/lib/ld.so"));
        ring.fork(2, SCRIPT, COMMAND);
        ring.map(3, &code(SCRIPT, 12_288, "/lib/plugin.so"));
        ring.sample(4, SCRIPT, &user(&[4100]), None, &[]);
        ring.exec(5, SCRIPT, "bench");
        ring.map(6, &code(SCRIPT, 4096, "/bin/sh"));
        ring.sample(7, SCRIPT, &user(&[4100]), None, &[]);
        ring.exec(8, SCRIPT, "bench");
        ring.map(9, &code(SCRIPT, 4096, "/bin/bench"));
        ring.sample(10, SCRIPT, &user(&[4100]), None, &[]);

        let stacks = folded(&ring);

        let mut programs: Vec<_> = stacks
            .stacks
            .iter()
            .map(|stack| {
                let program = &stacks.programs[stack.program.unwrap() as usize];
                let file = program.file.map(|file| &stacks.files[file as usize]);
                let file = file.map(|file| file.path.as_str());
                (program.name.as_str(), file, stack.samples)
            })
            .collect();
        programs.sort_unstable();
        assert_eq!(
            programs,
            [
                ("bench", Some("/bin/bench"), 2),
                ("bench", Some("/bin/sh"), 1)
            ]
        );
    }

    // Kills a program run from memory whose file is the first library it maps, or the kernel's own code
    // for a static one, and whose code has no file to name it.
    #[test]
    fn a_program_run_from_memory_has_its_file() {
        const MEMORY: &str = "/memfd:bench (deleted)";
        let mut ring = Ring::default();
        ring.fork(0, COMMAND, INIT);
        ring.exec(1, COMMAND, "bench");
        // A stack that the program may run code on is there before its file is.
        ring.map(2, &code(COMMAND, 40_960, "//anon"));
        ring.map(3, &code(COMMAND, 4096, MEMORY));
        ring.map(4, &code(COMMAND, 8192, "/lib/ld.so"));
        ring.map(5, &code(COMMAND, 12_288, "[vdso]"));
        ring.sample(6, COMMAND, &user(&[4100]), None, &[]);

        let stacks = folded(&ring);

        let [stack] = stacks.stacks.as_slice() else {
            panic!("1 stack");
        };
        let program = &stacks.programs[stack.program.unwrap() as usize];
        let file = &stacks.files[program.file.unwrap() as usize];
        assert_eq!(file.path, MEMORY);
        assert_eq!(readable(&stacks), [(format!("bench: {MEMORY}+4100"), 1)]);
    }

    // Kills a program run from memory that loses its names once it changes the protection of its code,
    // and code that it makes in another file of that name taken for its own.
    #[test]
    fn a_program_run_from_memory_may_map_its_file_again() {
        for [own, other] in [
            [FileId::BuildId(&[1]), FileId::BuildId(&[2])],
            [inode(1), inode(2)],
        ] {
            let memory = |start, file| MapEvent {
                file,
                ..code(COMMAND, start, "/memfd:bench (deleted)")
            };
            let mut ring = Ring::default();
            ring.fork(0, COMMAND, INIT);
            ring.exec(1, COMMAND, "bench");
            ring.map(2, &memory(4096, own));
            ring.map(3, &memory(4096, own));
            ring.map(4, &memory(20_480, other));
            for address in [4100, 20_500] {
                ring.sample(5, COMMAND, &user(&[address]), None, &[]);
            }

            assert_eq!(
                readable(&folded(&ring)),
                [
                    ("bench: /memfd:bench (deleted)+4100".to_owned(), 1),
                    ("bench: 7+20500".to_owned(), 1),
                ],
                "{own:?}"
            );
        }
    }

    // Kills a file opened again for each process, 1 that is opened for code no file holds, the
    // descriptor given to another file, and a file that counts as mapped when it was mapped last.
    #[test]
    fn each_file_is_opened_once_when_it_is_first_mapped() {
        let mut ring = started();
        ring.map(1, &code(COMMAND, 8192, "/lib/libc.so"));
        ring.map(2, &code(COMMAND, 20_480, "//anon"));
        ring.map(3, &code(COMMAND, 40_960, "[vdso]"));
        ring.fork(4, 8, COMMAND);
        ring.exec(5, 8, "bench");
        ring.map(6, &code(8, 4096, "/bin/bench"));
        let mut opened = Vec::new();
        let held = |fd, mapped| Some(HeldFile { fd, mapped });

        let stacks = folded_with(&ring, vec![EXECVE], |event, mapped| {
            opened.push(event.path.to_vec());
            held(100 + i32::try_from(opened.len()).unwrap(), mapped)
        });

        assert_eq!(opened, [b"/bin/bench".to_vec(), b"/lib/libc.so".to_vec()]);
        let files: Vec<_> = stacks
            .files
            .iter()
            .map(|file| (file.path.as_str(), file.build_id.as_str(), file.held))
            .collect();
        assert_eq!(
            files,
            [
                ("/bin/bench", "01", held(101, at(0))),
                ("/lib/libc.so", "01", held(102, at(1))),
                ("[vdso]", "01", None),
            ]
        );
    }

    // Kills a file that takes the name of another that was at its path before it.
    #[test]
    fn files_at_1_path_are_told_apart() {
        let mut ring = Ring::default();
        for file in [
            FileId::BuildId(&[1]),
            FileId::BuildId(&[2]),
            inode(1),
            inode(2),
            inode(1),
        ] {
            let map = MapEvent {
                file,
                ..code(COMMAND, 4096, "/bin/bench")
            };
            ring.map(0, &map);
        }

        assert_eq!(folded(&ring).files.len(), 4);
    }

    // Kills a list of code that takes all of init's memory under a command that maps much of it and
    // starts many processes, and a process that keeps only a part of its code, which names the rest
    // wrong.
    #[test]
    fn a_process_past_the_limit_of_code_has_none() {
        const EACH: usize = 1024;
        let mut ring = started();
        for at in 1..EACH as u64 {
            ring.map(1, &code(COMMAND, 4096 + 8192 * at, "//anon"));
        }
        // With the command itself, 1 more than there is room for.
        let last = COMMAND + u32::try_from(MAX_REGIONS.div_euclid(EACH)).unwrap();
        for child in COMMAND + 1..=last {
            ring.fork(2, child, COMMAND);
        }
        for pid in [COMMAND, last - 1, last] {
            ring.sample(3, pid, &user(&[4100]), None, &[]);
        }

        assert_eq!(
            readable(&folded(&ring)),
            [
                ("bench: /bin/bench+4100".to_owned(), 2),
                ("bench: ?4100".to_owned(), 1),
            ]
        );
    }

    // Kills a sample that keeps the bytes of its stack, one that takes data for a return address, and
    // one that offers the place the frame pointer already led to, which would name a caller twice.
    #[cfg(target_arch = "x86_64")]
    #[test]
    fn only_return_addresses_of_the_stack_are_kept_with_their_places() {
        const STACK: u64 = 70_000;
        let words = [5, 4301, 4401, 1 << 40, 4501];
        let mut ring = started();
        let frame_pointer = STACK + 8;
        let registers = |leaf| Some([frame_pointer, STACK, leaf]);
        ring.sample(1, COMMAND, &user(&[4100, 4401]), registers(4100), &words);

        let stacks = folded(&ring);

        let callers: Vec<_> = stacks.stacks[0]
            .callers
            .iter()
            .map(|caller| (caller.place, frame_name(&stacks, caller.frame)))
            .collect();
        assert_eq!(
            callers,
            [
                (Place::Stack(1), "/bin/bench+4300".to_owned()),
                (Place::Stack(4), "/bin/bench+4500".to_owned()),
            ]
        );

        // The registers of another place say nothing of the leaf.
        let mut ring = started();
        ring.sample(1, COMMAND, &user(&[4100]), registers(4999), &words);
        assert_eq!(folded(&ring).stacks[0].callers, []);
    }

    #[cfg(target_arch = "aarch64")]
    #[test]
    fn the_link_register_is_kept_without_its_signature() {
        let mut ring = started();
        let registers = Some([(0x2a << 48) | 0x10cd, 70_000, 4100]);
        ring.sample(1, COMMAND, &user(&[4100]), registers, &[4401]);

        let stacks = folded(&ring);

        let [caller] = stacks.stacks[0].callers.as_slice() else {
            panic!("1 caller");
        };
        assert_eq!(caller.place, Place::LinkRegister);
        assert_eq!(frame_name(&stacks, caller.frame), "/bin/bench+4300");
    }

    // Kills a table that grows without a limit under a command whose stacks are all different, and a
    // sample that it drops in silence.
    #[test]
    fn a_full_table_counts_what_it_has_no_room_for() {
        const ROOM: usize = 64 * 1024;
        // Few enough that they fit if the frames of a stack cost nothing.
        const SAMPLES: u64 = 780;
        let mut ring = started();
        for sample in 0..SAMPLES {
            let deep: Vec<u64> = (0..20)
                .map(|depth| 4097 + ((sample >> depth) & 1))
                .collect();
            ring.sample(1, COMMAND, &user(&deep), None, &[]);
        }
        ring.sample(2, COMMAND, &user(&[4097]), None, &[]);

        let stacks = folded_in(&ring, ROOM);

        let kept: u64 = stacks.stacks.iter().map(|stack| stack.samples).sum();
        assert!(stacks.counts.overflowed > 0, "the table never filled");
        assert_eq!(kept + stacks.counts.overflowed, SAMPLES + 1);
        assert!(
            serde_json::to_vec(&stacks).unwrap().len() < 4 * ROOM,
            "the table passed its limit"
        );
    }

    // Kills a fold that panics or loses a sample on records in an order the kernel never writes, or once
    // a table has no room for a frame, a mapped file, a program, or a runtime, and a map of a file that
    // is not there.
    #[hegel::test]
    fn property_every_sample_is_kept_cut_or_counted(tc: TestCase) {
        let mut ring = Ring::default();
        let pids = || gs::integers::<u32>().min_value(2).max_value(5);
        let addresses = || gs::sampled_from(vec![1, 4100, 8300, 99_001, u64::MAX - 5000]);
        let mut samples = 0;
        for time in 0..tc.draw(gs::integers::<u64>().max_value(40)) {
            let pid = tc.draw(pids());
            match tc.draw(gs::integers::<u8>().max_value(5)) {
                0 => ring.fork(time, pid, tc.draw(pids())),
                1 => ring.exec(time, pid, "bench"),
                2 => ring.exit(time, pid),
                3 => ring.map(time, &code(pid, 4096, "/bin/bench")),
                4 => ring.map(time, &code(pid, 8192, "//anon")),
                _ => {
                    samples += 1;
                    let chain = tc.draw(gs::vecs(addresses()).max_size(5));
                    let stack = tc.draw(gs::vecs(addresses()).max_size(16));
                    let leaf = chain.first().copied().unwrap_or_default();
                    ring.sample(time, pid, &user(&chain), Some([0, 0, leaf]), &stack);
                },
            }
        }

        // So little that about half of the cases fill it.
        let room = tc.draw(gs::integers::<usize>().max_value(4096));
        let stacks = folded_in(&ring, room);

        let kept: u64 = stacks.stacks.iter().map(|stack| stack.samples).sum();
        assert_eq!(kept + stacks.counts.overflowed, samples);
        for stack in &stacks.stacks {
            for frame in &stack.frames {
                frame_name(&stacks, *frame);
            }
        }
        for map in &stacks.maps {
            assert!(stacks.files.get(map.file as usize).is_some(), "{map:?}");
        }
    }
}
