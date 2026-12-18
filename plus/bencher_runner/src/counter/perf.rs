//! Guest-only hardware events, through the host's perf interface.
//!
//! Each event is opened once for each of the VM's cores, filtered to the VM's cgroup, so it counts
//! only the VMM's threads while they run guest code (`exclude_host`), in one of the guest's rings.
//! The events open once the cgroup exists and before the VMM starts in it, and are read once the
//! VMM has exited, so the count spans the whole VM and no guest work can move its edges.
//!
//! Every event is pinned, so the PMU never multiplexes it: one that does not fit beside the
//! others never counts, and reads as nothing. A read also drops any event whose time enabled and
//! time running differ, so a series never mixes a scaled count with an exact one.
//!
//! What fits depends on SMT, since the 2 threads of a core share its general counters. On Skylake,
//! with SMT on in the firmware, a thread has 4, which hold instructions, cycles, and branches in
//! both rings, beside the fixed counters. With SMT off in the firmware it has 8, which hold every
//! event. SMT turned off by the kernel alone leaves a thread its 4.

use std::fs::File;
use std::io::Read as _;
use std::os::fd::{AsRawFd as _, FromRawFd as _, OwnedFd};

use bencher_json::runner::{CounterEvent, CounterRing};
use camino::Utf8Path;
use nix::sys::resource::{Resource, getrlimit};

use super::{GuestCounts, NoCounters};
use crate::jail::CGROUP_ROOT;

/// Without these, the runner reports no counters at all.
pub(super) const REQUIRED: [CounterEvent; 2] = [CounterEvent::Instructions, CounterEvent::Cycles];
/// These take whatever counters the PMU has left, in this order.
const OPTIONAL: [CounterEvent; 3] = [
    CounterEvent::Branches,
    CounterEvent::BranchMisses,
    CounterEvent::CacheMisses,
];
pub(super) const RINGS: [CounterRing; 2] = [CounterRing::User, CounterRing::Kernel];

/// The file descriptors the counters leave to the rest of the runner.
const SPARE_DESCRIPTORS: u64 = 256;

/// The guest-only events open on the VM's cores, until they are read.
pub(crate) struct PerfSession<C = File> {
    events: Vec<OpenEvent<C>>,
}

struct OpenEvent<C> {
    event: CounterEvent,
    ring: CounterRing,
    cores: Vec<C>,
}

/// One event's count on one core, with the time it was enabled and the time it ran.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Reading {
    pub value: u64,
    pub enabled: u64,
    pub running: u64,
}

/// A counter that reads once.
pub(crate) trait ReadCounter {
    /// `None` where the counter never counted, as a pinned event the PMU had no room for.
    fn read(&mut self) -> Option<Reading>;
}

/// Open the guest-only events on `cpus` for the tasks of the cgroup at `cgroup`.
pub(crate) fn open(cgroup: &Utf8Path, cpus: &[usize]) -> Result<PerfSession, NoCounters> {
    let (limit, _hard) =
        getrlimit(Resource::RLIMIT_NOFILE).map_err(|e| NoCounters::Limit(e.into()))?;
    let cgroup = File::open(cgroup).map_err(NoCounters::Cgroup)?;
    PerfSession::open_with(cpus, limit, |event, ring, cpu| {
        open_event(&cgroup, event, ring, cpu)
    })
}

/// Whether the host opens the guest-only events that every baseline needs, found on 1 core for the
/// root cgroup while no VM runs, with every event closed again at once. A host can still count
/// nothing once a guest runs, as a nested one may, which only a VM shows.
pub(crate) fn host_can_count() -> bool {
    crate::cpu::online_cpus().is_ok_and(|cpus| {
        open(
            Utf8Path::new(CGROUP_ROOT),
            cpus.get(..1).unwrap_or_default(),
        )
        .is_ok()
    })
}

impl<C: ReadCounter> PerfSession<C> {
    /// Open each event in each ring on every core with `open`, which takes a descriptor each. An
    /// event the host cannot count, or that the process's `limit` on descriptors has no room for, is
    /// left out, unless the runner reports nothing without it.
    pub(crate) fn open_with<F>(cpus: &[usize], limit: u64, mut open: F) -> Result<Self, NoCounters>
    where
        F: FnMut(CounterEvent, CounterRing, usize) -> std::io::Result<C>,
    {
        let descriptors = limit.saturating_sub(SPARE_DESCRIPTORS);
        let each = u64::try_from(cpus.len() * RINGS.len()).unwrap_or(u64::MAX);
        let room = descriptors.checked_div_euclid(each).unwrap_or_default();
        let room = usize::try_from(room).unwrap_or(usize::MAX);
        if room < REQUIRED.len() {
            return Err(NoCounters::Descriptors {
                cores: cpus.len(),
                descriptors,
            });
        }
        let mut events = Vec::new();
        for event in REQUIRED.into_iter().chain(OPTIONAL).take(room) {
            for ring in RINGS {
                let opened: std::io::Result<Vec<C>> =
                    cpus.iter().map(|&cpu| open(event, ring, cpu)).collect();
                if REQUIRED.contains(&event) {
                    let cores = opened.map_err(|source| NoCounters::Open {
                        event,
                        ring,
                        source,
                    })?;
                    events.push(OpenEvent { event, ring, cores });
                } else if let Ok(cores) = opened {
                    events.push(OpenEvent { event, ring, cores });
                }
            }
        }
        Ok(Self { events })
    }

    /// Each event's count summed over the VM's cores, leaving out any event that did not count
    /// for the whole time it was enabled on every core, and any whose sum is 0. Every guest that
    /// boots runs both rings, so a 0 says the PMU counted nothing, not that the guest did nothing.
    pub(crate) fn read(self) -> GuestCounts {
        GuestCounts(
            self.events
                .into_iter()
                .filter_map(|OpenEvent { event, ring, cores }| {
                    let mut total = 0u64;
                    for mut core in cores {
                        let Reading {
                            value,
                            enabled,
                            running,
                        } = core.read()?;
                        if enabled != running {
                            return None;
                        }
                        total = total.checked_add(value)?;
                    }
                    (total > 0).then_some(((event, ring), total))
                })
                .collect(),
        )
    }
}

impl ReadCounter for File {
    #[expect(
        clippy::host_endian_bytes,
        reason = "the kernel writes a perf read in the host's own byte order"
    )]
    fn read(&mut self) -> Option<Reading> {
        let mut buf = [0u8; 24];
        self.read_exact(&mut buf).ok()?;
        let word = |at: usize| {
            buf.get(at..at + 8)
                .and_then(|bytes| bytes.try_into().ok())
                .map(u64::from_ne_bytes)
        };
        Some(Reading {
            value: word(0)?,
            enabled: word(8)?,
            running: word(16)?,
        })
    }
}

/// `perf_event_attr` up to `PERF_ATTR_SIZE_VER5`, which every kernel the runner supports reads.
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

const PERF_TYPE_HARDWARE: u32 = 0;
const PERF_FORMAT_TOTAL_TIME_ENABLED: u64 = 1 << 0;
const PERF_FORMAT_TOTAL_TIME_RUNNING: u64 = 1 << 1;
const FLAG_PINNED: u64 = 1 << 2;
const FLAG_EXCLUDE_USER: u64 = 1 << 4;
const FLAG_EXCLUDE_KERNEL: u64 = 1 << 5;
const FLAG_EXCLUDE_HV: u64 = 1 << 6;
const FLAG_EXCLUDE_HOST: u64 = 1 << 19;
const PERF_FLAG_PID_CGROUP: libc::c_ulong = 1 << 2;
const PERF_FLAG_FD_CLOEXEC: libc::c_ulong = 1 << 3;

/// The generic hardware event the kernel maps `event` to, if any.
fn hardware_config(event: CounterEvent) -> Option<u64> {
    match event {
        CounterEvent::Cycles => Some(0),
        CounterEvent::Instructions => Some(1),
        CounterEvent::CacheMisses => Some(3),
        CounterEvent::Branches => Some(4),
        CounterEvent::BranchMisses => Some(5),
        CounterEvent::Other => None,
    }
}

/// The flag that leaves out the guest's ring other than `ring`, if the runner counts `ring`.
fn exclude_other_ring(ring: CounterRing) -> Option<u64> {
    match ring {
        CounterRing::User => Some(FLAG_EXCLUDE_KERNEL),
        CounterRing::Kernel => Some(FLAG_EXCLUDE_USER),
        CounterRing::Other => None,
    }
}

fn open_event(
    cgroup: &File,
    event: CounterEvent,
    ring: CounterRing,
    cpu: usize,
) -> std::io::Result<File> {
    let (Some(config), Some(exclude_ring)) = (hardware_config(event), exclude_other_ring(ring))
    else {
        return Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "no hardware event",
        ));
    };
    let attr = PerfEventAttr {
        kind: PERF_TYPE_HARDWARE,
        size: u32::try_from(size_of::<PerfEventAttr>()).unwrap_or(u32::MAX),
        config,
        read_format: PERF_FORMAT_TOTAL_TIME_ENABLED | PERF_FORMAT_TOTAL_TIME_RUNNING,
        flags: FLAG_PINNED | FLAG_EXCLUDE_HV | FLAG_EXCLUDE_HOST | exclude_ring,
        ..PerfEventAttr::default()
    };
    let cpu =
        libc::c_long::try_from(cpu).map_err(|_err| std::io::Error::other("CPU out of range"))?;
    #[expect(
        unsafe_code,
        reason = "perf_event_open has no std wrapper; it reads one struct the call owns"
    )]
    // SAFETY: `attr` is a `perf_event_attr` whose `size` is its own, and outlives the call, which
    // only reads it; every other argument is a plain integer, widened to `c_long` because
    // `syscall` is variadic.
    let raw = unsafe {
        libc::syscall(
            libc::SYS_perf_event_open,
            &raw const attr,
            libc::c_long::from(cgroup.as_raw_fd()),
            cpu,
            libc::c_long::from(-1i32),
            PERF_FLAG_PID_CGROUP | PERF_FLAG_FD_CLOEXEC,
        )
    };
    if raw < 0 {
        return Err(std::io::Error::last_os_error());
    }
    let raw = libc::c_int::try_from(raw)
        .map_err(|_err| std::io::Error::other("perf descriptor out of range"))?;
    #[expect(
        unsafe_code,
        reason = "taking ownership of a descriptor this call just created"
    )]
    // SAFETY: `raw` is a fresh descriptor the syscall above returned, owned by nothing else.
    let fd = unsafe { OwnedFd::from_raw_fd(raw) };
    Ok(File::from(fd))
}

#[cfg(test)]
mod tests {
    use bencher_json::runner::{CounterEvent, CounterRing};

    use super::{PerfSession, RINGS, ReadCounter, Reading};
    use crate::counter::{GuestCounts, NoCounters};

    /// A counter that reads as given.
    struct Fake(Option<Reading>);

    impl ReadCounter for Fake {
        fn read(&mut self) -> Option<Reading> {
            self.0
        }
    }

    /// Room for every event on any host.
    const AMPLE: u64 = u64::MAX;

    fn exact(value: u64) -> Reading {
        Reading {
            value,
            enabled: 1_000,
            running: 1_000,
        }
    }

    // Kills a read that keeps a multiplexed event, scaled or not, one that reports the count of the
    // cores an event ran on as the whole VM's, and one that drops every event once any is dropped.
    #[test]
    fn an_event_that_did_not_count_the_whole_time_is_dropped() {
        let session = PerfSession::open_with(&[1, 2], AMPLE, |event, ring, cpu| {
            Ok(Fake(match (event, ring, cpu) {
                (CounterEvent::Branches, CounterRing::User, 2) => Some(Reading {
                    value: 10,
                    enabled: 1_000,
                    running: 500,
                }),
                (CounterEvent::BranchMisses, CounterRing::User, 2) => None,
                (CounterEvent::Instructions, CounterRing::User, cpu) => {
                    Some(exact(100 * cpu as u64))
                },
                _ => Some(exact(7)),
            }))
        })
        .unwrap();

        let counts = session.read();

        let has = |event, ring| counts.0.contains_key(&(event, ring));
        assert!(
            !has(CounterEvent::Branches, CounterRing::User),
            "multiplexed"
        );
        assert!(
            !has(CounterEvent::BranchMisses, CounterRing::User),
            "never counted on one core"
        );
        assert!(
            has(CounterEvent::Branches, CounterRing::Kernel),
            "the other ring counted"
        );
        assert_eq!(
            counts
                .0
                .get(&(CounterEvent::Instructions, CounterRing::User)),
            Some(&300),
            "summed over the VM's cores"
        );
    }

    // Kills a read that reports a count of zero, whether the event never ran, as a PMU with no
    // room left for it gives, or ran and counted nothing, as a nested PMU gives, and one that
    // drops an event for a zero on one core alone.
    #[test]
    fn a_count_of_zero_is_dropped() {
        let never_ran = Reading {
            value: 0,
            enabled: 0,
            running: 0,
        };
        for zero in [never_ran, exact(0)] {
            let session = PerfSession::open_with(&[1, 2], AMPLE, |event, ring, cpu| {
                Ok(Fake(Some(match (event, ring, cpu) {
                    (CounterEvent::Branches, CounterRing::Kernel, _)
                    | (CounterEvent::Branches, CounterRing::User, 1) => zero,
                    _ => exact(7),
                })))
            })
            .unwrap();

            let counts = session.read();

            assert_eq!(
                counts.0.get(&(CounterEvent::Branches, CounterRing::Kernel)),
                None,
                "{zero:?}"
            );
            assert_eq!(
                counts.0.get(&(CounterEvent::Branches, CounterRing::User)),
                Some(&7),
                "{zero:?}"
            );
        }
    }

    // Kills counters that open a descriptor for every event on every core of a host with no
    // cpuset, or every one the limit allows, either of which leaves the runner none to start the VMM
    // with, a host with room for only some of the events that counts none, and one that gives up
    // instructions, cycles, or branches for an event after them.
    #[test]
    fn the_counters_take_only_the_descriptors_they_have() {
        let taken = |cores: usize, limit: u64| {
            let mut opened = 0;
            let cpus: Vec<usize> = (0..cores).collect();
            let session = PerfSession::open_with(&cpus, limit, |_event, _ring, _cpu| {
                opened += 1;
                Ok(Fake(Some(exact(1))))
            });
            let counted = session.map(|session| session.read().0.into_keys().collect::<Vec<_>>());
            (opened, counted)
        };
        let events = [
            CounterEvent::Instructions,
            CounterEvent::Cycles,
            CounterEvent::Branches,
            CounterEvent::BranchMisses,
            CounterEvent::CacheMisses,
        ];
        for (cores, open, fit) in [(4, 40, 5), (128, 768, 3), (192, 768, 2)] {
            let (opened, counted) = taken(cores, 1_024);
            let expected: Vec<_> = events[..fit]
                .iter()
                .flat_map(|&event| RINGS.map(|ring| (event, ring)))
                .collect();
            assert_eq!(opened, open, "{cores} cores");
            assert_eq!(counted.unwrap(), expected, "{cores} cores");
        }
        assert!(matches!(
            taken(193, 1_024),
            (
                0,
                Err(NoCounters::Descriptors {
                    cores: 193,
                    descriptors: 768
                })
            )
        ));
    }

    // Kills a session that opens with instructions or cycles missing, which would report a run
    // as counted without its headline counts.
    #[test]
    fn a_host_that_refuses_a_required_event_counts_nothing() {
        let refused = PerfSession::<Fake>::open_with(&[1], AMPLE, |event, ring, _cpu| {
            if event == CounterEvent::Cycles && ring == CounterRing::Kernel {
                Err(std::io::Error::from_raw_os_error(libc::EOPNOTSUPP))
            } else {
                Ok(Fake(Some(exact(1))))
            }
        });

        let Err(NoCounters::Open { event, ring, .. }) = refused else {
            panic!("a refused required event opens no session");
        };
        assert_eq!((event, ring), (CounterEvent::Cycles, CounterRing::Kernel));
    }

    // Kills a session that a missing optional event fails, which leaves a PMU without, say, a
    // cache miss event with no counters at all.
    #[test]
    fn an_optional_event_the_host_lacks_is_left_out() {
        let session = PerfSession::open_with(&[1], AMPLE, |event, _ring, _cpu| {
            if event == CounterEvent::CacheMisses {
                Err(std::io::Error::from_raw_os_error(libc::ENOENT))
            } else {
                Ok(Fake(Some(exact(1))))
            }
        })
        .unwrap();

        let counts = session.read();

        assert_eq!(counts.0.len(), 8, "4 events in 2 rings: {counts:?}");
        assert_ne!(counts, GuestCounts::default());
    }
}
