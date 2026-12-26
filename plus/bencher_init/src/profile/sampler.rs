//! Samples every vCPU of the guest on the software CPU clock, through the kernel's perf interface.
//!
//! Each vCPU has an event and a ring of its own, which hold every process of the guest. Init drains
//! the rings in its own wait loop, since it forks and so must have no other thread.

use std::fs::File;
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

/// How often each busy vCPU is sampled in a second. Not a multiple of the kernel's tick, so work
/// that keeps time with the tick is not seen too much or too little.
const FREQUENCY: u64 = 997;

/// The CPU time that 1 sample stands for, in nanoseconds.
const PERIOD: u64 = 1_000_000_000u64.div_euclid(FREQUENCY);

/// The size of a ring's data: a power of 2, and a few times what the busiest guest writes between 2
/// drains.
const RING_LEN: usize = 512 * 1024;

const DRAIN_INTERVAL: Duration = Duration::from_millis(100);

/// How far the kernel may be behind with a record whose time it has already taken.
const SETTLED: u64 = 1_000_000;

type Open = Box<dyn FnMut(&MapEvent<'_>, SystemTime) -> Option<HeldFile>>;

pub(super) struct Sampler {
    rings: Vec<Ring>,
    backlog: Backlog,
    folder: Folder<Open>,
    drained: Instant,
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
            drained: Instant::now(),
        })
    }

    /// Drains the rings if they are due, and gives how long until they are again.
    pub(super) fn poll(&mut self) -> io::Result<Duration> {
        if self.drained.elapsed() >= DRAIN_INTERVAL {
            self.drained = Instant::now();
            // What another vCPU writes from now on may be from before a record already drained, so it
            // waits for the next drain.
            let settled = monotonic()?.saturating_sub(SETTLED);
            self.drain(settled);
        }
        Ok(DRAIN_INTERVAL.saturating_sub(self.drained.elapsed()))
    }

    /// Stops the clock, and folds what is left for a command that ran for `duration` and ended with
    /// `exit_code`.
    pub(super) fn stop(mut self, duration: Duration, exit_code: i32) -> io::Result<Stacks> {
        for ring in &self.rings {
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
        for ring in &self.rings {
            ring.drain_into(&mut self.backlog.0);
        }
        self.backlog
            .take_until(settled, |record| self.folder.add(record));
    }
}

/// Records of every ring that are not yet folded, in the order drained.
#[derive(Default)]
struct Backlog(Vec<u8>);

impl Backlog {
    /// Gives each record up to the time `settled` to `add` in the order of their times, and keeps
    /// the rest.
    fn take_until<F>(&mut self, settled: u64, mut add: F)
    where
        F: FnMut(&Record<'_>),
    {
        let mut ready = Vec::new();
        let mut later = Vec::new();
        let mut rest = self.0.as_slice();
        while let Some((bytes, after)) =
            records::length(rest).and_then(|length| rest.split_at_checked(length))
        {
            match records::read(bytes) {
                Some(record) if record.time <= settled => ready.push(record),
                Some(_record) => later.extend_from_slice(bytes),
                None => {},
            }
            rest = after;
        }
        ready.sort_by_key(|record| record.time);
        for record in &ready {
            add(record);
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
}

/// Where the kernel's `perf_event_mmap_page` holds how much it has written.
const DATA_HEAD: usize = 1024;
/// Where it reads how much init has read.
const DATA_TAIL: usize = 1032;

/// `PERF_EVENT_IOC_DISABLE`
const IOC_DISABLE: libc::Ioctl = 0x2401;

impl Ring {
    fn open(cpu: libc::c_int) -> io::Result<Self> {
        let event = open_event(cpu)?;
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
        })
    }

    fn position(&self, offset: usize) -> &AtomicU64 {
        let position = self.pages.as_ptr().wrapping_add(offset);
        // SAFETY: `offset` is 1 of the 2 positions in the header page, which are aligned, stay
        // mapped as long as `self`, and are only read and written whole by both sides.
        unsafe { AtomicU64::from_ptr(position.cast()) }
    }

    /// Moves what the kernel has written to the end of `backlog`.
    fn drain_into(&self, backlog: &mut Vec<u8>) {
        let head = self.position(DATA_HEAD).load(Ordering::Acquire);
        let tail = self.position(DATA_TAIL);
        let start = tail.load(Ordering::Relaxed);
        for (offset, length) in unread(head, start) {
            let data = self.pages.as_ptr().wrapping_add(self.page_len + offset);
            // SAFETY: `unread` keeps `offset + length` to at most `RING_LEN`, the length of the data
            // that is mapped after the header page, and the kernel does not write between the tail and
            // the head.
            let data = unsafe { std::slice::from_raw_parts(data, length) };
            backlog.extend_from_slice(data);
        }
        tail.store(head, Ordering::Release);
    }

    fn stop(&self) -> io::Result<()> {
        // SAFETY: The event is open, and this request takes no argument.
        let stopped = unsafe { libc::ioctl(self.event.as_raw_fd(), IOC_DISABLE, 0) };
        if stopped == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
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
    sample_frequency: u64,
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
const FREQ: u64 = 1 << 10;
const TASK: u64 = 1 << 13;
const SAMPLE_ID_ALL: u64 = 1 << 18;
const MMAP2: u64 = 1 << 23;
const COMM_EXEC: u64 = 1 << 24;
const USE_CLOCKID: u64 = 1 << 25;
const BUILD_ID: u64 = 1 << 34;

const PERF_FLAG_FD_CLOEXEC: libc::c_ulong = 1 << 3;

/// Opens an event that samples whatever runs on `cpu`, and records each process that starts, runs a
/// program, maps code, or ends there.
fn open_event(cpu: libc::c_int) -> io::Result<File> {
    let attr = PerfEventAttr {
        kind: PERF_TYPE_SOFTWARE,
        size: u32::try_from(size_of::<PerfEventAttr>()).unwrap_or(u32::MAX),
        config: PERF_COUNT_SW_CPU_CLOCK,
        sample_frequency: FREQUENCY,
        sample_type: SAMPLE_TYPE,
        read_format: READ_FORMAT,
        // The kernel stops the clock of an idle vCPU that it samples too often, until its next tick.
        flags: EXCLUDE_IDLE
            | FREQ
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
    use hegel::{TestCase, generators as gs};

    use super::super::records::{Event, tests::Ring};
    use super::*;

    fn taken(backlog: &mut Backlog, settled: u64) -> Vec<(u64, u32)> {
        let mut taken = Vec::new();
        backlog.take_until(settled, |record| {
            if let Event::Exit { pid } = record.event {
                taken.push((record.time, pid));
            }
        });
        taken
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
    // init drained later, and a record that is lost or taken twice across 2 drains.
    #[test]
    fn records_of_every_ring_are_taken_in_the_order_of_their_times() {
        let mut backlog = Backlog::default();
        let mut first = Ring::default();
        first.exit(10, 1);
        first.exit(30, 2);
        first.exit(50, 3);
        backlog.0.extend(first.0);
        let mut second = Ring::default();
        second.exit(20, 4);
        backlog.0.extend(second.0);

        assert_eq!(taken(&mut backlog, 30), [(10, 1), (20, 4), (30, 2)]);

        let mut late = Ring::default();
        late.exit(40, 5);
        backlog.0.extend(late.0);
        assert_eq!(taken(&mut backlog, u64::MAX), [(40, 5), (50, 3)]);
        assert_eq!(backlog.0, b"");
    }
}
