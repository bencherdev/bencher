//! The guest's hardware counts, which the runner reads from the host for the whole VM.
//!
//! The guest has no PMU, so the host counts it with guest-only events, split into the guest's
//! user and kernel rings. Every boundary of the count is the host's own: the counters open before
//! the VMM starts and are read once it has exited, so nothing the guest does moves them.
//!
//! Every count is reported less the median count of an empty VM of the same shape, which the
//! runner measures once and caches in its state directory, see [`baseline`].

use std::collections::{BTreeMap, VecDeque};

use bencher_json::{
    Sha256,
    runner::{CounterEvent, CounterRing, CounterValue, JsonCounter},
};
use serde::{Deserialize, Serialize};
use slog::{Logger, warn};

use crate::RunnerError;
use crate::checksum::self_checksum;

use baseline::{DiskDigests, HostIdentity, VmShape};

pub(crate) mod baseline;
pub(crate) mod perf;

/// How many empty VMs a baseline is the median of.
pub(crate) const CALIBRATION_RUNS: usize = 5;

/// A count of each event in each of the guest's rings, for one whole VM.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "Vec<Count>", into = "Vec<Count>")]
pub(crate) struct GuestCounts(BTreeMap<(CounterEvent, CounterRing), u64>);

/// Why the runner reports no counters.
#[derive(Debug, thiserror::Error)]
pub enum NoCounters {
    #[error("the host cannot count {event:?} in the guest's {ring} ring: {source}")]
    Open {
        event: CounterEvent,
        ring: CounterRing,
        source: std::io::Error,
    },
    #[error("the VM's cores could not be listed: {0}")]
    Cores(std::io::Error),
    #[error("the VM's cgroup could not be opened: {0}")]
    Cgroup(std::io::Error),
    #[error("the limit on open files could not be read: {0}")]
    Limit(std::io::Error),
    #[error("{descriptors} file descriptors are too few to count {cores} cores with")]
    Descriptors { cores: usize, descriptors: u64 },
    #[error("the host counted nothing for the whole VM")]
    Nothing,
    #[error("the empty VM's baseline could not be named: {0}")]
    Key(Box<RunnerError>),
    #[error("the empty VM's baseline is not cached for this shape yet")]
    Uncalibrated,
    #[error("no event has both a count and a baseline")]
    Unmatched,
}

/// Why the runner took no baseline of an empty VM.
#[derive(Debug, thiserror::Error)]
pub enum CalibrationError {
    #[error("the empty VM did not end as one with no command: exit code {exit_code}: {stderr}")]
    NotEmpty { exit_code: i32, stderr: String },
    #[error("the empty VM has no count of {event:?} in the guest's {ring} ring")]
    Uncounted {
        event: CounterEvent,
        ring: CounterRing,
    },
    #[error(
        "the new baseline lacks the count of {event:?} in the guest's {ring} ring that the cached one holds, which stays"
    )]
    Poorer {
        event: CounterEvent,
        ring: CounterRing,
    },
}

impl GuestCounts {
    #[cfg(test)]
    pub(crate) fn from_counts<I>(counts: I) -> Self
    where
        I: IntoIterator<Item = ((CounterEvent, CounterRing), u64)>,
    {
        Self(counts.into_iter().collect())
    }

    #[cfg(test)]
    pub(crate) fn extend<I>(&mut self, counts: I)
    where
        I: IntoIterator<Item = ((CounterEvent, CounterRing), u64)>,
    {
        self.0.extend(counts);
    }

    /// Each count less its baseline, with the raw count and the baseline beside it. A count with
    /// no baseline is left out, since it cannot be reported less one.
    pub(crate) fn less(&self, baseline: &Self) -> Vec<JsonCounter> {
        self.0
            .iter()
            .filter_map(|(&(event, ring), &raw)| {
                let base = *baseline.0.get(&(event, ring))?;
                let value = i64::try_from(i128::from(raw) - i128::from(base)).ok()?;
                Some(JsonCounter {
                    event,
                    ring,
                    value: CounterValue(value),
                    raw: raw.into(),
                    baseline: base.into(),
                })
            })
            .collect()
    }

    /// The median of each count that every run holds.
    pub(crate) fn median(runs: &[Self]) -> Self {
        let Some((first, rest)) = runs.split_first() else {
            return Self::default();
        };
        Self(
            first
                .0
                .keys()
                .filter(|key| rest.iter().all(|run| run.0.contains_key(key)))
                .filter_map(|key| {
                    let mut counts: Vec<u64> = runs
                        .iter()
                        .filter_map(|run| run.0.get(key).copied())
                        .collect();
                    counts.sort_unstable();
                    counts
                        .get(counts.len().div_euclid(2))
                        .map(|&median| (*key, median))
                })
                .collect(),
        )
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The first count `other` holds that these do not.
    pub(crate) fn lacked_of(&self, other: &Self) -> Option<(CounterEvent, CounterRing)> {
        other
            .0
            .keys()
            .find(|key| !self.0.contains_key(key))
            .copied()
    }

    /// The first count these lack that every baseline needs.
    pub(crate) fn uncounted(&self) -> Option<(CounterEvent, CounterRing)> {
        perf::REQUIRED
            .into_iter()
            .flat_map(|event| perf::RINGS.map(|ring| (event, ring)))
            .find(|key| !self.0.contains_key(key))
    }
}

/// What an execution, or the runner's start, found a shape to lack, which is why the runner
/// calibrates it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub(crate) enum Lack {
    /// The shape has no baseline cached.
    #[error("this runner has no baseline of the shape")]
    Baseline,
    /// The shape's baseline lacks a count the execution holds, this one first.
    #[error("the shape's baseline lacks the count of {event:?} in the guest's {ring} ring")]
    Count {
        event: CounterEvent,
        ring: CounterRing,
    },
}

impl Lack {
    /// How often a runner calibrates one shape for this in its lifetime, so an empty VM that never
    /// calibrates is not booted after every job of its shape: the first baseline and 1 more try,
    /// and 1 try to fill in a baseline.
    const fn tries(self) -> usize {
        match self {
            Self::Baseline => 2,
            Self::Count { .. } => 1,
        }
    }

    /// Whether both are a missing baseline, or both a missing count, whichever count each names.
    const fn is_same_kind(self, other: Self) -> bool {
        matches!(
            (self, other),
            (Self::Baseline, Self::Baseline) | (Self::Count { .. }, Self::Count { .. })
        )
    }
}

/// What the runner keeps about counting its guests from one execution to the next.
#[derive(Debug, Default)]
pub(crate) struct Counting {
    /// Why the runner last counted nothing, so a reason is logged when it starts and not again
    /// for every execution it holds for.
    unavailable: Option<String>,
    /// Each shape that waits for `runner up` to calibrate it before it takes its next job, and why.
    uncalibrated: VecDeque<(VmShape, Lack)>,
    /// Every shape noted so far, once for each try it was given, with what it lacked.
    noted: Vec<(VmShape, Lack)>,
    /// The digests of the runner and of what its VMs boot from disk, which a running runner never
    /// changes.
    digests: Option<(Sha256, DiskDigests)>,
}

impl Counting {
    /// The counters an execution reports: what `counted` holds less `baseline`, or none, with
    /// the reason logged once.
    pub(crate) fn report(
        &mut self,
        log: &Logger,
        counted: Result<GuestCounts, NoCounters>,
        baseline: Option<&GuestCounts>,
    ) -> Option<Vec<JsonCounter>> {
        let reported = match (counted, baseline) {
            (Err(no_counters), _) => Err(no_counters),
            (Ok(_), None) => Err(NoCounters::Uncalibrated),
            (Ok(counts), Some(baseline)) => {
                let counters = counts.less(baseline);
                if counters.is_empty() {
                    Err(NoCounters::Unmatched)
                } else {
                    Ok(counters)
                }
            },
        };
        match reported {
            Ok(counters) => {
                self.unavailable = None;
                Some(counters)
            },
            Err(no_counters) => {
                self.log_unavailable(log, no_counters.to_string());
                None
            },
        }
    }

    fn log_unavailable(&mut self, log: &Logger, reason: String) {
        if self.unavailable.as_ref() != Some(&reason) {
            warn!(log, "No counters for the guest"; "reason" => &reason);
            self.unavailable = Some(reason);
        }
    }

    /// Note that `shape` lacks its baseline, or a part of it, for `runner up` to calibrate.
    pub(crate) fn note_uncalibrated(&mut self, shape: VmShape, lack: Lack) {
        if self.uncalibrated.iter().any(|(noted, _)| *noted == shape) {
            return;
        }
        let tried = self
            .noted
            .iter()
            .filter(|(noted, past)| *noted == shape && past.is_same_kind(lack))
            .count();
        if tried >= lack.tries() {
            return;
        }
        self.noted.push((shape.clone(), lack));
        self.uncalibrated.push_back((shape, lack));
    }

    /// The next shape to calibrate and why, which is then no longer noted.
    pub(crate) fn next_uncalibrated(&mut self) -> Option<(VmShape, Lack)> {
        self.uncalibrated.pop_front()
    }

    /// Give a shape back its try, since no calibration began for it.
    pub(crate) fn give_back(&mut self, shape: &VmShape, lack: Lack) {
        if let Some(index) = self
            .noted
            .iter()
            .position(|(noted, past)| noted == shape && *past == lack)
        {
            self.noted.swap_remove(index);
        }
    }

    /// This host, with the digests of this runner and of what its VMs boot from disk, which are
    /// taken the first time, those on disk with `on_disk`.
    pub(crate) fn host<D>(&mut self, on_disk: D) -> Result<HostIdentity, RunnerError>
    where
        D: FnOnce() -> Result<DiskDigests, RunnerError>,
    {
        let (runner, on_disk) = if let Some(digests) = &self.digests {
            digests.clone()
        } else {
            self.digests.insert((self_checksum()?, on_disk()?)).clone()
        };
        Ok(HostIdentity::of_host(runner, on_disk))
    }
}

/// One count, as the cache file keeps it.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Count {
    event: CounterEvent,
    ring: CounterRing,
    value: u64,
}

impl From<Vec<Count>> for GuestCounts {
    fn from(counts: Vec<Count>) -> Self {
        Self(
            counts
                .into_iter()
                .map(|Count { event, ring, value }| ((event, ring), value))
                .collect(),
        )
    }
}

impl From<GuestCounts> for Vec<Count> {
    fn from(counts: GuestCounts) -> Self {
        counts
            .0
            .into_iter()
            .map(|((event, ring), value)| Count { event, ring, value })
            .collect()
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::time::Duration;

    use bencher_json::{
        Sha256,
        runner::{CounterEvent, CounterRing, CounterValue},
    };
    use bencher_output_protocol::results::Record;

    use super::baseline::{CpuIdentity, DiskDigests, HostIdentity, VmShape};
    use super::{Counting, GuestCounts, Lack, NoCounters};
    use crate::log::Messages;
    use crate::run::RunOutput;

    /// What an empty VM that counts every event a baseline needs leaves.
    pub(crate) fn empty_vm() -> (RunOutput, Result<GuestCounts, NoCounters>) {
        (no_command(), Ok(required(100)))
    }

    /// This host, with its digests set, since a debug build takes long to digest the runner's own
    /// binary.
    pub(crate) fn digested(counting: &mut Counting) -> HostIdentity {
        counting.digests = Some((Sha256::compute(b"runner"), DiskDigests::default()));
        counting.host(|| panic!("the digests are set")).unwrap()
    }

    /// The output of a VM with no command.
    pub(crate) fn no_command() -> RunOutput {
        let record = Record::no_command();
        RunOutput {
            exit_code: record.exit_code,
            stdout: String::from_utf8(record.stdout).unwrap(),
            stderr: String::from_utf8(record.stderr).unwrap(),
            output_files: None,
            duration: Duration::ZERO,
            artifacts: Vec::new(),
            counters: None,
        }
    }

    /// `count` of each event in each ring that a baseline needs.
    pub(crate) fn required(count: u64) -> GuestCounts {
        GuestCounts::from_counts(
            [CounterEvent::Instructions, CounterEvent::Cycles]
                .into_iter()
                .flat_map(|event| {
                    [CounterRing::User, CounterRing::Kernel].map(|ring| (event, ring))
                })
                .map(|key| (key, count)),
        )
    }

    // Kills a key that leaves out the runner's own binary, its CPU, or the host's kernel, or fills
    // any of them from something other than this host.
    #[test]
    fn the_host_is_named_by_the_runner_s_bytes_its_cpu_and_its_kernel() {
        let exe = std::fs::read(std::env::current_exe().unwrap()).unwrap();
        let cpuinfo = std::fs::read_to_string("/proc/cpuinfo").unwrap();
        let uname = std::process::Command::new("uname")
            .arg("-r")
            .output()
            .unwrap();
        let on_disk = DiskDigests {
            kernel: Some(Sha256::compute(b"vmlinux")),
            ..DiskDigests::default()
        };
        let mut counting = Counting::default();

        let host = counting.host(|| Ok(on_disk.clone())).unwrap();

        assert_eq!(
            host,
            HostIdentity {
                runner: Sha256::compute(&exe),
                on_disk,
                cpu: CpuIdentity::from_cpuinfo(&cpuinfo),
                kernel_release: String::from_utf8(uname.stdout).unwrap().trim().to_owned(),
            }
        );
        assert_ne!(host.cpu, CpuIdentity::default());
        assert_eq!(
            counting
                .host(|| panic!("the digests are taken once"))
                .unwrap(),
            host
        );
    }

    // Kills a runner that calibrates a shape after every job that finds it uncalibrated, which
    // boots empty VMs for good for a VM that never calibrates, one that never tries again, one that
    // takes a try from another shape or another lack, and one that gives each missing count a try.
    #[test]
    fn a_shape_is_tried_again_once_for_each_lack() {
        let mut counting = Counting::default();
        let shape = |vcpus: u32| {
            VmShape::of(&crate::Config::new("").with_vcpus(vcpus.try_into().unwrap())).unwrap()
        };
        let mut tries = |vcpus, lack| {
            (0..10)
                .filter(|_job| {
                    // Twice before the next calibration, as 2 iterations of one job are.
                    counting.note_uncalibrated(shape(vcpus), lack);
                    counting.note_uncalibrated(shape(vcpus), lack);
                    let next = counting.next_uncalibrated();
                    assert_eq!(counting.next_uncalibrated(), None);
                    next == Some((shape(vcpus), lack))
                })
                .count()
        };
        let count = |ring| Lack::Count {
            event: CounterEvent::Branches,
            ring,
        };

        assert_eq!(tries(1, Lack::Baseline), 2, "the first and 1 more");
        assert_eq!(tries(1, count(CounterRing::User)), 1);
        assert_eq!(tries(1, count(CounterRing::Kernel)), 0, "that was its try");
        assert_eq!(tries(2, Lack::Baseline), 2);
        assert_eq!(tries(2, count(CounterRing::User)), 1);
    }

    const USER: (CounterEvent, CounterRing) = (CounterEvent::Instructions, CounterRing::User);
    const KERNEL: (CounterEvent, CounterRing) = (CounterEvent::Instructions, CounterRing::Kernel);
    const CYCLES: (CounterEvent, CounterRing) = (CounterEvent::Cycles, CounterRing::User);

    // Kills a mean, a first or last run, and a median over unsorted runs, each of which an
    // outlier VM moves.
    #[test]
    fn the_baseline_is_the_median_of_each_count() {
        let runs: Vec<GuestCounts> = [500, 100, 9_000, 300, 200]
            .into_iter()
            .map(|count| GuestCounts::from_counts([(USER, count), (KERNEL, count * 10)]))
            .collect();

        assert_eq!(
            GuestCounts::median(&runs),
            GuestCounts::from_counts([(USER, 300), (KERNEL, 3_000)])
        );
    }

    // Kills a median over the runs that hold a count, which mixes a count every VM could not
    // take into a baseline as if it were whole.
    #[test]
    fn a_count_some_run_lacks_has_no_baseline() {
        let mut runs: Vec<GuestCounts> = (1..=5)
            .map(|count| GuestCounts::from_counts([(USER, count), (CYCLES, count)]))
            .collect();
        runs[3] = GuestCounts::from_counts([(USER, 4)]);

        assert_eq!(
            GuestCounts::median(&runs),
            GuestCounts::from_counts([(USER, 3)])
        );
    }

    // Kills a saturating or unsigned difference, which turns a nearly empty job's noisy kernel
    // count into zero or a wrap, and a report that loses the raw count or the baseline.
    #[test]
    fn a_count_is_reported_less_its_baseline_and_may_be_negative() {
        let raw = GuestCounts::from_counts([(USER, 1_500), (KERNEL, 990), (CYCLES, 70)]);
        let baseline = GuestCounts::from_counts([(USER, 1_000), (KERNEL, 1_000)]);

        let reported: Vec<_> = raw
            .less(&baseline)
            .into_iter()
            .map(|counter| {
                (
                    counter.event,
                    counter.ring,
                    counter.value,
                    u64::from(counter.raw),
                    u64::from(counter.baseline),
                )
            })
            .collect();

        assert_eq!(
            reported,
            vec![
                (USER.0, USER.1, CounterValue(500), 1_500, 1_000),
                (KERNEL.0, KERNEL.1, CounterValue(-10), 990, 1_000),
            ],
            "a count with no baseline is left out"
        );
    }

    // Kills a run that reports zeros when the host cannot count, and a reason logged for every
    // execution, which floods a runner without a PMU.
    #[test]
    fn a_host_that_cannot_count_reports_none_and_says_why_once() {
        let messages = Messages::default();
        let log = messages.logger();
        let mut counting = Counting::default();
        let refused = || NoCounters::Open {
            event: CounterEvent::Instructions,
            ring: CounterRing::User,
            source: std::io::Error::from_raw_os_error(libc::ENOENT),
        };

        for _ in 0..3 {
            assert_eq!(counting.report(&log, Err(refused()), None), None);
        }
        assert_eq!(messages.count("No counters for the guest"), 1);

        let counts = GuestCounts::from_counts([(USER, 10)]);
        assert_eq!(
            counting.report(&log, Ok(counts.clone()), None),
            None,
            "no baseline"
        );
        assert_eq!(
            messages.count("No counters for the guest"),
            2,
            "a new reason is said"
        );

        let reported = counting.report(
            &log,
            Ok(counts),
            Some(&GuestCounts::from_counts([(USER, 4)])),
        );
        assert_eq!(reported.map(|counters| counters.len()), Some(1));
    }
}
