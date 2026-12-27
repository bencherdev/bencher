//! Samples every vCPU of the guest on the software CPU clock, through the kernel's perf interface.
//!
//! Each vCPU has an event and a ring of its own, which hold every process of the guest. Init drains
//! the rings in its own wait loop, since it forks and so must have no other thread.

use std::fs::File;
use std::hash::{BuildHasher as _, RandomState};
use std::io::{self, BufReader, Read as _};
use std::os::fd::{AsRawFd as _, FromRawFd as _, OwnedFd};
use std::ptr::NonNull;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime};

use bencher_output_protocol::kallsyms;
use bencher_output_protocol::stacks::{HeldFile, STACK_BYTES, Stacks};

use crate::init::console_log;

use super::execve::{self, ExecveError};
use super::files::HeldFiles;
use super::fold::Folder;
use super::records::{self, MAX_STACK, MapEvent, REGISTERS, Record};

/// How often each busy vCPU is sampled in a second, on average.
const FREQUENCY: u64 = 997;

/// The CPU time that 1 sample stands for on average, in nanoseconds.
const PERIOD: u64 = 1_000_000_000u64.div_euclid(FREQUENCY);

/// How long a vCPU is sampled with 1 period on average, in nanoseconds. A program that repeats its
/// work keeps step with any fixed one that is a multiple of its own, and is then seen over and over at
/// the same place of that work.
const INTERVAL: u64 = 25_000_000;

/// The size of a ring's data: a power of 2, and a few times what the busiest guest writes between 2
/// drains.
const RING_LEN: usize = 512 * 1024;

/// How long the rings wait at most until they are drained.
const DRAIN_INTERVAL: Duration = Duration::from_millis(100);

/// How far the kernel may be behind with a record whose time it has already taken.
const SETTLED: u64 = 1_000_000;

type Open = Box<dyn FnMut(&MapEvent<'_>, SystemTime) -> Option<HeldFile>>;

pub(super) struct Sampler {
    rings: Vec<Ring>,
    backlog: Backlog,
    folder: Folder<Open>,
    varied: Instant,
    /// How long after that each vCPU gets its next period.
    interval: Duration,
    drained: Instant,
    /// Whether the kernel has refused a new period.
    is_fixed: bool,
}

impl Sampler {
    /// Starts to sample, which must be before the command's first process: the job can hide the
    /// kernel's symbols.
    pub(super) fn start(mut files: HeldFiles) -> io::Result<Self> {
        let rings = (0..online_cpus()?)
            .map(Ring::open)
            .collect::<io::Result<_>>()?;
        let execve = File::open(kallsyms::PATH)
            .map_err(ExecveError::Read)
            .and_then(|list| execve::functions(BufReader::new(list)))
            .unwrap_or_else(|e| {
                console_log(&format!(
                    "a program has only the kernel's frames until it is seen to run: {e}"
                ));
                Vec::new()
            });
        Ok(Self {
            rings,
            backlog: Backlog::default(),
            folder: Folder::new(
                std::process::id(),
                execve,
                |time| system_time(time).ok(),
                Box::new(move |event, mapped| files.hold(event, mapped)),
            ),
            varied: Instant::now(),
            interval: interval(random()),
            drained: Instant::now(),
            is_fixed: false,
        })
    }

    /// Gives each vCPU a new period and drains the rings, each if it is due, and gives how long until
    /// the next period is.
    pub(super) fn poll(&mut self) -> io::Result<Duration> {
        if self.varied.elapsed() >= self.interval {
            self.varied = Instant::now();
            self.interval = interval(random());
            // What another vCPU writes from now on may be from before a record already drained, so it
            // waits for the next drain.
            let settled = monotonic()?.saturating_sub(SETTLED);
            self.vary();
            // The next time to do so is that of the next period.
            if self.drained.elapsed() + self.interval > DRAIN_INTERVAL {
                self.drained = Instant::now();
                self.drain(settled);
            }
        }
        Ok(self.interval.saturating_sub(self.varied.elapsed()))
    }

    fn vary(&mut self) {
        for ring in &mut self.rings {
            if let Err(e) = ring.vary()
                && !self.is_fixed
            {
                self.is_fixed = true;
                console_log(&format!("a vCPU is sampled with 1 period: {e}"));
            }
        }
    }

    /// Stops the clock, and folds what is left for a command that ran for `duration` and ended with
    /// `exit_code`.
    pub(super) fn stop(mut self, duration: Duration, exit_code: i32) -> io::Result<Stacks> {
        for ring in &mut self.rings {
            ring.stop()?;
        }
        self.drain(u64::MAX);
        let lost = self
            .rings
            .iter_mut()
            .map(Ring::lost)
            .sum::<io::Result<_>>()?;
        let duration = u64::try_from(duration.as_nanos()).unwrap_or(u64::MAX);
        Ok(self.folder.finish(PERIOD, duration, exit_code, lost))
    }

    fn drain(&mut self, settled: u64) {
        for ring in &mut self.rings {
            ring.drain_into(&mut self.backlog.0);
        }
        self.backlog
            .take_until(settled, |record, each| self.folder.add(record, each));
    }
}

/// Records of every ring that are not yet folded, in the order drained.
#[derive(Default)]
struct Backlog(Vec<Part>);

/// Records of 1 ring from the time of 1 period.
struct Part {
    bytes: Vec<u8>,
    /// The CPU time that each sample stands for, in nanoseconds.
    each: u64,
}

impl Backlog {
    /// Gives each record up to the time `settled`, with what a sample there stands for, to `add` in the
    /// order of their times, and keeps the rest.
    fn take_until<F>(&mut self, settled: u64, mut add: F)
    where
        F: FnMut(&Record<'_>, u64),
    {
        let mut ready = Vec::new();
        let mut later = Vec::new();
        for Part { bytes, each } in &self.0 {
            let each = *each;
            let mut kept = Vec::new();
            let mut rest = bytes.as_slice();
            while let Some((bytes, after)) =
                records::length(rest).and_then(|length| rest.split_at_checked(length))
            {
                match records::read(bytes) {
                    Some(record) if record.time <= settled => ready.push((record, each)),
                    Some(_record) => kept.extend_from_slice(bytes),
                    None => {},
                }
                rest = after;
            }
            if !kept.is_empty() {
                later.push(Part { bytes: kept, each });
            }
        }
        ready.sort_by_key(|(record, _each)| record.time);
        for (record, each) in &ready {
            add(record, *each);
        }
        self.0 = later;
    }
}

/// 1 vCPU's event, with the pages it shares with the kernel.
struct Ring {
    event: File,
    /// A header page, then [`RING_LEN`] bytes of data.
    pages: NonNull<u8>,
    page_len: usize,
    spans: Spans,
}

/// The parts of a ring that are not yet drained, each from the time of 1 period.
struct Spans {
    /// What the kernel samples with now, in nanoseconds.
    period: u64,
    /// When it began to.
    since: Instant,
    ended: Vec<Span>,
}

/// It starts where the one before it ends.
struct Span {
    /// Counts every byte since the start, as the kernel does.
    end: u64,
    /// The CPU time that each of its samples stands for, in nanoseconds.
    each: u64,
}

impl Spans {
    fn new(period: u64, since: Instant) -> Self {
        Self {
            period,
            since,
            ended: Vec::new(),
        }
    }

    /// Ends the span of what was sampled until `now`, which is before `end`. Unless there is a `next`
    /// period, the kernel's clock runs on with the one it has.
    fn end(&mut self, end: u64, now: Instant, next: Option<u64>) {
        let each = stands_for(now.duration_since(self.since), self.period);
        self.ended.push(Span { end, each });
        if let Some(period) = next {
            self.period = period;
            self.since = now;
        }
    }
}

/// Where the kernel's `perf_event_mmap_page` holds how much it has written.
const DATA_HEAD: usize = 1024;
/// Where it reads how much init has read.
const DATA_TAIL: usize = 1032;

/// `PERF_EVENT_IOC_DISABLE`
const IOC_DISABLE: libc::Ioctl = 0x2401;
/// `PERF_EVENT_IOC_PERIOD`
const IOC_PERIOD: libc::Ioctl = 0x4008_2404;

impl Ring {
    fn open(cpu: libc::c_int) -> io::Result<Self> {
        let period = period(random());
        let event = open_event(cpu, period)?;
        let spans = Spans::new(period, Instant::now());
        let page_len = page_len()?;
        // SAFETY: A new shared mapping of the event's own pages, at an address the kernel picks.
        let pages = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                page_len + RING_LEN,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                event.as_raw_fd(),
                0,
            )
        };
        let pages = (pages != libc::MAP_FAILED)
            .then(|| NonNull::new(pages.cast()))
            .flatten()
            .ok_or_else(io::Error::last_os_error)?;
        Ok(Self {
            event,
            pages,
            page_len,
            spans,
        })
    }

    fn position(&self, offset: usize) -> &AtomicU64 {
        let position = self.pages.as_ptr().wrapping_add(offset);
        // SAFETY: `offset` is 1 of the 2 positions in the header page, which are aligned, stay
        // mapped as long as `self`, and are only read and written whole by both sides.
        unsafe { AtomicU64::from_ptr(position.cast()) }
    }

    /// Samples with another period from now on. A vCPU that has written nothing gets 1 too: if a
    /// period that misses what runs there lasted longer than 1 that hits it, the profile would hold
    /// too little of that.
    fn vary(&mut self) -> io::Result<()> {
        let period = period(random());
        // SAFETY: The event is open, and `period` outlives the call, which only reads it.
        let varied = unsafe { libc::ioctl(self.event.as_raw_fd(), IOC_PERIOD, &raw const period) };
        let varied = answered(varied);
        self.close(varied.is_ok().then_some(period));
        varied
    }

    fn close(&mut self, next: Option<u64>) {
        let now = Instant::now();
        let end = self.position(DATA_HEAD).load(Ordering::Acquire);
        self.spans.end(end, now, next);
    }

    /// Moves every span to the end of `backlog`.
    fn drain_into(&mut self, backlog: &mut Vec<Part>) {
        let spans = std::mem::take(&mut self.spans.ended);
        let tail = self.position(DATA_TAIL);
        let mut start = tail.load(Ordering::Relaxed);
        for Span { end, each } in spans {
            let mut bytes = Vec::new();
            for (offset, length) in unread(end, start) {
                let data = self.pages.as_ptr().wrapping_add(self.page_len + offset);
                // SAFETY: `unread` keeps `offset + length` to at most `RING_LEN`, the length of the data
                // that is mapped after the header page, and the kernel does not write between the tail
                // and the end of a span.
                let data = unsafe { std::slice::from_raw_parts(data, length) };
                bytes.extend_from_slice(data);
            }
            backlog.push(Part { bytes, each });
            start = end;
        }
        tail.store(start, Ordering::Release);
    }

    fn stop(&mut self) -> io::Result<()> {
        // SAFETY: The event is open, and this request takes no argument.
        let stopped = unsafe { libc::ioctl(self.event.as_raw_fd(), IOC_DISABLE, 0) };
        let stopped = answered(stopped);
        self.close(None);
        stopped
    }

    /// How many records found the ring full.
    #[expect(
        clippy::host_endian_bytes,
        reason = "the kernel writes a perf read in the machine's own byte order"
    )]
    fn lost(&mut self) -> io::Result<u64> {
        // The event's count, then how many records it lost.
        let mut read = [0; 16];
        self.event.read_exact(&mut read)?;
        let [_count, lost] = read.as_chunks().0 else {
            return Ok(0);
        };
        Ok(u64::from_ne_bytes(*lost))
    }
}

/// The error of a request to the kernel, if any, which the next system call may write over.
fn answered(answer: libc::c_int) -> io::Result<()> {
    if answer == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Each call gives another number, for any vCPU.
fn random() -> u64 {
    RandomState::new().hash_one(())
}

/// The period that `random` picks: from 2/3 of [`PERIOD`] to twice it, with every rate as likely as the
/// next, so the average rate is still [`FREQUENCY`].
fn period(random: u64) -> u64 {
    (PERIOD << 32).div_euclid(around_1(random))
}

/// How long the next period lasts, as `random` picks it: from half of [`INTERVAL`] to 1.5 times it. No
/// sample falls right after a new period, so a program that keeps step with a fixed interval would hide
/// the same part of its work each time.
fn interval(random: u64) -> Duration {
    Duration::from_nanos((INTERVAL * around_1(random)) >> 32)
}

/// A number from 0.5 to 1.5, in units of 2^-32, each as likely as the next.
fn around_1(random: u64) -> u64 {
    (1 << 31) + (random >> 32)
}

/// The CPU time that each sample stands for in the time `elapsed`, in nanoseconds. A new period starts
/// the kernel's clock anew, so the samples also stand for what is left of the last one.
fn stands_for(elapsed: Duration, period: u64) -> u64 {
    let elapsed = u64::try_from(elapsed.as_nanos()).unwrap_or(u64::MAX);
    elapsed
        .checked_div(elapsed.div_euclid(period))
        .unwrap_or(period)
}

/// The offset and the length of each part of a ring's data between the positions `tail` and `head`,
/// which count every byte since the start.
fn unread(head: u64, tail: u64) -> [(usize, usize); 2] {
    let written = usize::try_from(head.wrapping_sub(tail)).unwrap_or(RING_LEN);
    let written = written.min(RING_LEN);
    let at = usize::try_from(tail % RING_LEN as u64).unwrap_or_default();
    let first = written.min(RING_LEN - at);
    [(at, first), (0, written - first)]
}

impl Drop for Ring {
    fn drop(&mut self) {
        // SAFETY: The mapping `open` made, at its full length, which nothing borrows any more.
        unsafe {
            libc::munmap(self.pages.as_ptr().cast(), self.page_len + RING_LEN);
        }
    }
}

/// `perf_event_attr` up to `PERF_ATTR_SIZE_VER5`.
#[repr(C)]
#[derive(Default)]
struct PerfEventAttr {
    kind: u32,
    size: u32,
    config: u64,
    sample_period: u64,
    sample_type: u64,
    read_format: u64,
    flags: u64,
    wakeup_events: u32,
    bp_type: u32,
    config1: u64,
    config2: u64,
    branch_sample_type: u64,
    sample_regs_user: u64,
    sample_stack_user: u32,
    clockid: i32,
    sample_regs_intr: u64,
    aux_watermark: u32,
    sample_max_stack: u16,
    reserved: u16,
}

const PERF_TYPE_SOFTWARE: u32 = 1;
const PERF_COUNT_SW_CPU_CLOCK: u64 = 0;

/// `PERF_SAMPLE_TID`, `PERF_SAMPLE_TIME`, `PERF_SAMPLE_CALLCHAIN`, `PERF_SAMPLE_REGS_USER`, and
/// `PERF_SAMPLE_STACK_USER`.
const SAMPLE_TYPE: u64 = (1 << 1) | (1 << 2) | (1 << 5) | (1 << 12) | (1 << 13);
/// `PERF_FORMAT_LOST`
const READ_FORMAT: u64 = 1 << 4;

/// The bits of the flags, by their names in `perf_event_attr`.
const EXCLUDE_IDLE: u64 = 1 << 7;
const MMAP: u64 = 1 << 8;
const COMM: u64 = 1 << 9;
const TASK: u64 = 1 << 13;
const SAMPLE_ID_ALL: u64 = 1 << 18;
const MMAP2: u64 = 1 << 23;
const COMM_EXEC: u64 = 1 << 24;
const USE_CLOCKID: u64 = 1 << 25;
const BUILD_ID: u64 = 1 << 34;

const PERF_FLAG_FD_CLOEXEC: libc::c_ulong = 1 << 3;

/// Opens an event that samples whatever runs on `cpu`, and records each process that starts, runs a
/// program, maps code, or ends there.
fn open_event(cpu: libc::c_int, period: u64) -> io::Result<File> {
    let attr = PerfEventAttr {
        kind: PERF_TYPE_SOFTWARE,
        size: u32::try_from(size_of::<PerfEventAttr>()).unwrap_or(u32::MAX),
        config: PERF_COUNT_SW_CPU_CLOCK,
        sample_period: period,
        sample_type: SAMPLE_TYPE,
        read_format: READ_FORMAT,
        // The kernel stops the clock of an idle vCPU that it samples too often, until its next tick.
        flags: EXCLUDE_IDLE
            | MMAP
            | MMAP2
            | BUILD_ID
            | COMM
            | COMM_EXEC
            | TASK
            | SAMPLE_ID_ALL
            | USE_CLOCKID,
        sample_regs_user: REGISTERS,
        sample_stack_user: STACK_BYTES,
        sample_max_stack: MAX_STACK,
        clockid: libc::CLOCK_MONOTONIC,
        ..PerfEventAttr::default()
    };
    // SAFETY: `attr` is a `perf_event_attr` whose `size` is its own, and outlives the call, which
    // only reads it. Every other argument is a plain integer, widened because `syscall` is variadic.
    let event = unsafe {
        libc::syscall(
            libc::SYS_perf_event_open,
            &raw const attr,
            libc::c_long::from(-1i32),
            libc::c_long::from(cpu),
            libc::c_long::from(-1i32),
            PERF_FLAG_FD_CLOEXEC,
        )
    };
    let event = libc::c_int::try_from(event).map_err(io::Error::other)?;
    if event < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: A new descriptor, which nothing else owns.
    let event = unsafe { OwnedFd::from_raw_fd(event) };
    Ok(event.into())
}

fn online_cpus() -> io::Result<libc::c_int> {
    // SAFETY: `sysconf` takes a plain name and touches no memory.
    let cpus = unsafe { libc::sysconf(libc::_SC_NPROCESSORS_ONLN) };
    if cpus < 1 {
        return Err(io::Error::last_os_error());
    }
    libc::c_int::try_from(cpus).map_err(io::Error::other)
}

fn page_len() -> io::Result<usize> {
    // SAFETY: `sysconf` takes a plain name and touches no memory.
    let length = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    usize::try_from(length).map_err(io::Error::other)
}

/// The clock that stamps every record, in nanoseconds.
fn monotonic() -> io::Result<u64> {
    let mut now = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `now` is a valid `timespec` that the call fills.
    if unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &raw mut now) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let seconds = u64::try_from(now.tv_sec).map_err(io::Error::other)?;
    let nanos = u64::try_from(now.tv_nsec).map_err(io::Error::other)?;
    Ok(seconds.saturating_mul(1_000_000_000).saturating_add(nanos))
}

/// The `time` of a record on the clock that stamps files.
fn system_time(time: u64) -> io::Result<SystemTime> {
    // Read first, so a pause between the 2 clocks makes a file look mapped later, and never written
    // after it was mapped when it was not.
    let ago = monotonic()?.saturating_sub(time);
    SystemTime::now()
        .checked_sub(Duration::from_nanos(ago))
        .ok_or_else(|| io::ErrorKind::InvalidData.into())
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::hash::{DefaultHasher, Hash as _, Hasher as _};
    use std::ops::Range;

    use hegel::{TestCase, generators as gs};

    use super::super::records::{Event, tests::Ring as Records};
    use super::*;

    /// The time, the pid, and what a sample stands for, of each record taken.
    fn taken(backlog: &mut Backlog, settled: u64) -> Vec<(u64, u32, u64)> {
        let mut taken = Vec::new();
        backlog.take_until(settled, |record, each| {
            if let Event::Exit { pid } = record.event {
                taken.push((record.time, pid, each));
            }
        });
        taken
    }

    /// Of the profiled program, in nanoseconds, as every time here.
    const RUN: u64 = 2_000_000_000;

    /// Of the guest's kernel. A single vCPU that is busy gives a new period only then.
    const TICK: u64 = 4_000_000;

    /// How many thousandths of its own time a profile gives to a program that works in `part` of each
    /// `turn` and sleeps for the rest of it, where the first turn began `phase` before the profile.
    fn seen(turn: u64, part: &Range<u64>, phase: u64, seed: u64) -> u64 {
        let mut draws = 0u64;
        let mut random = || {
            let mut hasher = DefaultHasher::new();
            (turn, part, seed, draws).hash(&mut hasher);
            draws += 1;
            hasher.finish()
        };
        let mut ring = refusing(&[]);
        let mut written = 0;
        let mut time = 0;
        let mut now = 0;
        let mut since = 0;
        let mut gap = period(random());
        let mut samples = 0;
        while now < RUN {
            let interval = u64::try_from(interval(random()).as_nanos()).unwrap();
            let end = (now + interval).next_multiple_of(TICK).min(RUN);
            let next = since + ((now - since).div_euclid(gap) + 1) * gap;
            samples += (next..end)
                .step_by(usize::try_from(gap).unwrap())
                .filter(|at| part.contains(&((at + phase) % turn)))
                .count() as u64;
            now = end;
            ring.position(DATA_HEAD)
                .store(written + samples, Ordering::Release);
            // Its event refuses what it is asked, so only a vCPU that is not asked has no error.
            if ring.vary().is_err() || now == RUN {
                time += samples * stands_for(Duration::from_nanos(now - since), gap);
                written += samples;
                samples = 0;
                since = now;
                gap = period(random());
            }
        }
        (1_000 * time).div_euclid(((part.end - part.start) * RUN).div_euclid(turn))
    }

    /// The mean of what [`seen`] gives for many runs of the program.
    fn seen_on_average(turn: u64, part: &Range<u64>, phase: impl Fn(u64) -> u64) -> u64 {
        const RUNS: u64 = 100;
        let seen = (0..RUNS).map(|seed| seen(turn, part, phase(seed), seed));
        seen.sum::<u64>().div_euclid(RUNS)
    }

    // Kills a period that is always the same, or that varies too little for a turn of about its own
    // length, each of which sees a program that keeps step with it at a few places of its turn alone.
    #[test]
    fn a_program_that_keeps_step_with_the_clock_is_seen_all_over_its_turn() {
        for (turns, periods) in [(16, 1), (3, 1), (2, 1), (3, 2), (1, 1), (1, 2)] {
            let turn = (PERIOD * periods).div_euclid(turns);
            let last = (3 * turn).div_euclid(10)..turn;
            for seed in 0..20 {
                let seen = seen(turn, &last, seed * turn.div_euclid(20), seed);
                // Chance alone moves it by about 15.
                assert!(seen.abs_diff(1_000) < 70, "{seen} for a turn of {turn} ns");
            }
        }
    }

    // Kills samples that all count the same, though those of a short period stand for less time, so a
    // program that does 1 thing after another has too much of what ran under the short ones.
    #[test]
    fn what_runs_once_has_its_own_share_of_the_time() {
        for seed in 0..20 {
            let seen = seen(RUN, &(600_000_000..RUN), 0, seed);
            assert!(seen.abs_diff(1_000) < 10, "{seen}");
        }
    }

    // Kills new periods that come at a fixed time from each other, which hide the same part of a turn
    // that lasts as long.
    #[test]
    fn a_program_that_keeps_step_with_the_new_periods_is_seen_all_over_its_turn() {
        const PART: u64 = 1_000_000;
        for start in (0..28).map(|part| part * PART) {
            let seen = seen_on_average(7 * TICK, &(start..start + PART), |_seed| 0);
            // Chance alone moves it by about 12. The part right after a tick has about 900, since a new
            // period comes on a tick, and each tick is at 1 of 7 places of this turn.
            assert!(seen > 850, "{seen} at {start} ns");
        }
    }

    // Kills a vCPU that keeps its period for as long as it has no sample, so a period that misses the
    // program lasts, and one that hits it does not.
    #[test]
    fn a_program_that_mostly_sleeps_has_its_own_time() {
        for turn in [10_000_000, 25_000_000] {
            let seen = seen_on_average(turn, &(0..500_000), |seed| seed * turn.div_euclid(100));
            // Chance alone moves it by about 15.
            assert!(seen.abs_diff(1_000) < 50, "{seen} for a turn of {turn} ns");
        }
    }

    // Kills more or fewer samples than the profile says, or more new periods.
    #[test]
    fn the_average_rate_is_the_wanted_one() {
        const DRAWS: u64 = 1_000;
        let draws = || (0..DRAWS).map(|draw| draw * u64::MAX.div_euclid(DRAWS));
        let rate = draws()
            .map(|draw| 1_000_000_000_000u64.div_euclid(period(draw)))
            .sum::<u64>();
        assert!(rate.div_euclid(DRAWS).abs_diff(1_000 * FREQUENCY) < 5_000);
        let interval = draws().map(interval).sum::<Duration>().as_nanos();
        let wanted = u128::from(DRAWS * INTERVAL);
        assert!(200 * interval.abs_diff(wanted) < wanted);
    }

    // Kills a wait that gives no new period when 1 is due, or gives it before, and a time to the next one
    // that is drawn only once.
    #[test]
    fn a_new_period_comes_when_it_is_due() {
        const LATER: Duration = Duration::from_secs(3_600);
        // A drain takes the spans that are counted here.
        let mut sampler = drained(Instant::now() + LATER);
        let mut intervals = HashSet::new();
        for given in 1..=10 {
            sampler.varied -= sampler.interval;
            sampler.poll().unwrap();
            assert_eq!(sampler.rings[0].spans.ended.len(), given);
            intervals.insert(sampler.interval);

            sampler.varied += LATER;
            sampler.poll().unwrap();
            assert_eq!(sampler.rings[0].spans.ended.len(), given);
            sampler.varied -= LATER;
        }
        assert_eq!(intervals.len(), 10);
    }

    // Kills a drain that never comes, that comes only once the rings have waited for too long, or that
    // does not start the wait for the next one.
    #[test]
    fn a_drain_comes_before_the_rings_wait_too_long() {
        let nearly = DRAIN_INTERVAL.mul_f64(0.9);
        let mut sampler = drained(Instant::now().checked_sub(nearly).unwrap());
        sampler.varied -= sampler.interval;
        let due = Instant::now();
        sampler.poll().unwrap();
        assert!(sampler.rings[0].spans.ended.is_empty());
        assert!(sampler.drained >= due);
    }

    /// A sampler of 1 vCPU whose rings were last drained at `drained`.
    fn drained(drained: Instant) -> Sampler {
        Sampler {
            rings: vec![refusing(&[])],
            backlog: Backlog::default(),
            folder: Folder::new(
                0,
                Vec::new(),
                |_time| None,
                Box::new(|_event, _mapped| None),
            ),
            varied: Instant::now(),
            interval: interval(random()),
            drained,
            // Told already, since only a guest's init can write to its console.
            is_fixed: true,
        }
    }

    // Kills 1 sequence of periods for every vCPU, or none at all.
    #[test]
    fn each_random_number_is_another() {
        let numbers: HashSet<u64> = std::iter::repeat_with(random).take(100).collect();
        assert_eq!(numbers.len(), 100);
    }

    // Kills a span whose samples stand for the time of another's period, or for time from before it or
    // before the kernel refused a new one.
    #[test]
    fn each_span_has_the_time_of_its_own_period() {
        let start = Instant::now();
        let after = |micros| start + Duration::from_micros(micros);
        let mut spans = Spans::new(1_000_000, start);
        spans.end(10, after(25_500), Some(2_000_000));
        spans.end(20, after(50_500), None);
        spans.end(30, after(70_500), Some(1_000_000));
        spans.end(40, after(80_500), None);

        let ended: Vec<_> = spans
            .ended
            .iter()
            .map(|span| (span.end, span.each))
            .collect();
        assert_eq!(
            ended,
            [
                (10, 25_500_000u64.div_euclid(25)),
                (20, 25_000_000u64.div_euclid(12)),
                (30, 45_000_000u64.div_euclid(22)),
                (40, 1_000_000)
            ]
        );
    }

    // Kills records that are lost when the kernel refuses a new period or to stop, or that move from 1
    // span to the next.
    #[test]
    fn a_ring_that_the_kernel_refuses_keeps_its_records() {
        let mut written = Records::default();
        written.exit(10, 1);
        let first = written.0.len();
        written.exit(20, 2);
        let mut ring = refusing(&written.0);
        let write = |ring: &Ring, end: usize| {
            ring.position(DATA_HEAD)
                .store(end as u64, Ordering::Release);
        };

        write(&ring, first);
        ring.vary().unwrap_err();
        write(&ring, written.0.len());
        ring.stop().unwrap_err();

        let mut backlog = Backlog::default();
        ring.drain_into(&mut backlog.0);
        let parts: Vec<_> = backlog.0.iter().map(|part| part.bytes.len()).collect();
        assert_eq!(parts, [first, written.0.len() - first]);
        let taken = taken(&mut backlog, u64::MAX);
        let exits: Vec<_> = taken
            .iter()
            .map(|(time, pid, _each)| (*time, *pid))
            .collect();
        assert_eq!(exits, [(10, 1), (20, 2)]);
        ring.drain_into(&mut backlog.0);
        assert!(backlog.0.is_empty(), "a span is drained twice");
    }

    /// A ring that holds `written`, whose event is no event, so that the kernel refuses every request.
    fn refusing(written: &[u8]) -> Ring {
        let page_len = page_len().unwrap();
        // SAFETY: A new mapping of nothing but memory, at an address the kernel picks.
        let pages = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                page_len + RING_LEN,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
                -1,
                0,
            )
        };
        assert_ne!(pages, libc::MAP_FAILED);
        let pages = NonNull::new(pages.cast::<u8>()).unwrap();
        let data = pages.as_ptr().wrapping_add(page_len);
        // SAFETY: The data that is mapped after the header page, which nothing else borrows yet.
        let data = unsafe { std::slice::from_raw_parts_mut(data, RING_LEN) };
        data[..written.len()].copy_from_slice(written);
        Ring {
            event: File::open("/dev/null").unwrap(),
            pages,
            page_len,
            spans: Spans::new(PERIOD, Instant::now()),
        }
    }

    // Kills a read past the end of a ring for positions more than a ring apart, which only a job that
    // writes to init's memory can make, and a part that is left out or read twice.
    #[hegel::test]
    #[hegel::explicit_test_case(tail = 7_u64, written = RING_LEN as u64 + 1)]
    fn property_a_ring_is_read_within_its_bounds(tc: TestCase) {
        let tail = tc.draw(gs::integers::<u64>());
        let written = tc.draw(gs::integers::<u64>().max_value(2 * RING_LEN as u64));

        let [(at, first), (start, second)] = unread(tail.wrapping_add(written), tail);

        assert!(at + first <= RING_LEN && start + second <= RING_LEN);
        assert_eq!((first + second) as u64, written.min(RING_LEN as u64));
        assert_eq!(at as u64, tail % RING_LEN as u64);
        assert!(second == 0 || (start == 0 && at + first == RING_LEN));
    }

    // Kills a file that counts as mapped when init drains the record of it, so what is written over it
    // before that passes for what ran.
    #[test]
    fn a_record_has_the_time_it_was_written_at() {
        const AGO: Duration = Duration::from_secs(1);
        let ago = u64::try_from(AGO.as_nanos()).unwrap();
        let time = monotonic().unwrap() - ago;

        let before = SystemTime::now();
        let system = system_time(time).unwrap();

        let off = (system + AGO)
            .duration_since(before)
            .unwrap_or_else(|earlier| earlier.duration());
        assert!(off < AGO.div_f64(2.0), "{off:?}");
    }

    // Kills a sample that is folded before the mapping it needs, which another vCPU wrote earlier but
    // init drained later, and a record that is lost, taken twice, or given another's time across 2 drains.
    #[test]
    fn records_of_every_ring_are_taken_in_the_order_of_their_times() {
        let mut backlog = Backlog::default();
        let push = |backlog: &mut Backlog, each, exits: &[(u64, u32)]| {
            let mut records = Records::default();
            for (time, pid) in exits {
                records.exit(*time, *pid);
            }
            backlog.0.push(Part {
                bytes: records.0,
                each,
            });
        };
        push(&mut backlog, 7, &[(10, 1), (30, 2), (50, 3)]);
        push(&mut backlog, 8, &[(20, 4)]);

        assert_eq!(
            taken(&mut backlog, 30),
            [(10, 1, 7), (20, 4, 8), (30, 2, 7)]
        );

        push(&mut backlog, 9, &[(40, 5)]);
        assert_eq!(taken(&mut backlog, u64::MAX), [(40, 5, 9), (50, 3, 7)]);
        assert!(backlog.0.is_empty());
    }
}
