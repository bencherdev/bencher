//! CPU isolation for benchmark runners.
//!
//! This module provides CPU core partitioning and thread affinity management
//! to isolate benchmark execution from housekeeping tasks (heartbeat, networking).
//!
//! # Layout
//!
//! On startup, the runner detects available CPUs and partitions them:
//! - **Housekeeping cores**: Core 0 (and core 1 on systems with 8+ cores)
//! - **Benchmark cores**: All remaining cores
//!
//! The heartbeat thread is pinned to housekeeping cores, while the Firecracker
//! VM process is pinned to benchmark cores via cgroups cpuset.

#[cfg(target_os = "linux")]
use std::fs;
#[cfg(target_os = "linux")]
use std::io;

use slog::{Logger, info};

#[cfg(target_os = "linux")]
const ONLINE_CPUS: &str = "/sys/devices/system/cpu/online";

/// The fallback assumes cores are numbered `0..n`, so on a host whose online
/// set has gaps the benchmark cores may be wrong.
#[cfg(target_os = "linux")]
fn warn_guessed_layout(log: &Logger, reason: &str) {
    slog::warn!(log, "CPU layout guessed from the core count"; "reason" => reason);
}

/// CPU layout for the runner.
///
/// Partitions available cores into housekeeping (for heartbeat, networking)
/// and benchmark (for Firecracker VM) sets.
#[derive(Debug, Clone)]
pub struct CpuLayout {
    /// Cores reserved for housekeeping tasks (heartbeat, networking, etc.)
    pub housekeeping: Vec<usize>,
    /// Cores reserved for benchmark execution (Firecracker VM)
    pub benchmark: Vec<usize>,
}

impl CpuLayout {
    /// Detect available CPUs and create a layout.
    ///
    /// Reserves 1-2 cores for housekeeping (depending on total core count)
    /// and assigns the rest to benchmarks. On Linux this reads the actual
    /// online CPU IDs rather than a count: disabling SMT on topologies with
    /// interleaved sibling numbering (common on AMD) leaves a non-contiguous
    /// online set like `0,2,4,6`, and a count-based layout would pin to
    /// offline cores.
    #[must_use]
    #[cfg_attr(
        not(target_os = "linux"),
        expect(unused_variables, reason = "only Linux reads the online CPU list")
    )]
    pub fn detect(log: &Logger) -> Self {
        #[cfg(target_os = "linux")]
        match fs::read_to_string(ONLINE_CPUS) {
            Ok(online) => match parse_cpu_id_list(&online).filter(|ids| !ids.is_empty()) {
                Some(ids) => return Self::with_cpu_ids(ids),
                None => warn_guessed_layout(
                    log,
                    &bencher_logger::capped(format_args!(
                        "{ONLINE_CPUS} reads as '{}'",
                        online.trim()
                    )),
                ),
            },
            Err(e) => warn_guessed_layout(log, &format!("{ONLINE_CPUS} could not be read: {e}")),
        }

        Self::with_core_count(Self::available_cores())
    }

    /// Create a layout from an explicit list of online CPU IDs.
    ///
    /// IDs need not be contiguous. The lowest 1-2 IDs become housekeeping
    /// cores and the rest benchmark cores:
    /// - 1 ID: housekeeping and benchmark share it (no isolation)
    /// - 2-7 IDs: housekeeping = first, benchmark = rest
    /// - 8+ IDs: housekeeping = first two, benchmark = rest
    #[must_use]
    pub fn with_cpu_ids(mut ids: Vec<usize>) -> Self {
        ids.sort_unstable();
        ids.dedup();

        if ids.is_empty() {
            // Fallback for edge cases
            return Self {
                housekeeping: vec![0],
                benchmark: vec![0],
            };
        }

        if ids.len() == 1 {
            // Single core - no isolation possible
            return Self {
                housekeeping: ids.clone(),
                benchmark: ids,
            };
        }

        // Reserve 1 core for housekeeping on small systems, 2 on larger ones
        let housekeeping_count = if ids.len() >= 8 { 2 } else { 1 };
        let benchmark = ids.split_off(housekeeping_count);

        Self {
            housekeeping: ids,
            benchmark,
        }
    }

    /// Create a layout for a given number of contiguous cores `0..n`.
    #[must_use]
    pub fn with_core_count(num_cores: usize) -> Self {
        Self::with_cpu_ids((0..num_cores).collect())
    }

    /// Get the number of available CPU cores.
    ///
    /// Count-based fallback for when the online CPU ID list is unavailable.
    #[cfg(target_os = "linux")]
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "sysconf returns c_long; core count always fits in usize"
    )]
    fn available_cores() -> usize {
        match nix::unistd::sysconf(nix::unistd::SysconfVar::_NPROCESSORS_ONLN) {
            Ok(Some(n)) if n > 0 => n as usize,
            _ => 1, // Ultimate fallback
        }
    }

    #[cfg(not(target_os = "linux"))]
    fn available_cores() -> usize {
        std::thread::available_parallelism().map_or(1, std::num::NonZero::get)
    }

    /// Format benchmark cores as a cpuset string (e.g., "2-7" or "2,3,4,5").
    #[must_use]
    pub fn benchmark_cpuset(&self) -> String {
        format_cpuset(&self.benchmark)
    }

    /// Format housekeeping cores as a cpuset string.
    #[must_use]
    pub fn housekeeping_cpuset(&self) -> String {
        format_cpuset(&self.housekeeping)
    }

    /// Check if meaningful isolation is possible.
    ///
    /// Returns false if there's only 1 core or housekeeping/benchmark overlap.
    #[must_use]
    pub fn has_isolation(&self) -> bool {
        !self.benchmark.is_empty()
            && !self.housekeeping.is_empty()
            && self
                .housekeeping
                .iter()
                .all(|h| !self.benchmark.contains(h))
    }

    pub fn log_isolation(&self, log: &Logger) {
        if self.has_isolation() {
            info!(log, "CPU isolation";
                "housekeeping" => self.housekeeping_cpuset(),
                "benchmark" => self.benchmark_cpuset(),
            );
        } else {
            info!(log, "CPU isolation disabled"; "reason" => "insufficient cores");
        }
    }
}

/// Every online CPU, by its ID.
#[cfg(target_os = "linux")]
pub(crate) fn online_cpus() -> io::Result<Vec<usize>> {
    read_cpu_list(camino::Utf8Path::new(ONLINE_CPUS))
}

/// The CPU IDs a kernel CPU list file names, which must name at least one.
#[cfg(target_os = "linux")]
pub(crate) fn read_cpu_list(path: &camino::Utf8Path) -> io::Result<Vec<usize>> {
    let list = fs::read_to_string(path)?;
    parse_cpu_id_list(&list)
        .filter(|ids| !ids.is_empty())
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("{path} reads as '{}'", list.trim()),
            )
        })
}

/// Parse a kernel CPU list string like "0-3" or "0,2,4" or "0-3,8-11"
/// into the expanded list of CPU IDs.
#[cfg(target_os = "linux")]
fn parse_cpu_id_list(s: &str) -> Option<Vec<usize>> {
    let mut ids = Vec::new();
    for part in s.trim().split(',') {
        let part = part.trim();
        if let Some((start, end)) = part.split_once('-') {
            let start: usize = start.trim().parse().ok()?;
            let end: usize = end.trim().parse().ok()?;
            if end < start {
                return None;
            }
            ids.extend(start..=end);
        } else {
            ids.push(part.parse().ok()?);
        }
    }
    Some(ids)
}

/// Format a list of CPU IDs as a cpuset string.
///
/// Produces compact ranges where possible (e.g., [2,3,4,5] -> "2-5").
fn format_cpuset(cpus: &[usize]) -> String {
    use std::fmt::Write as _;

    if cpus.is_empty() {
        return String::new();
    }

    let mut sorted: Vec<usize> = cpus.to_vec();
    sorted.sort_unstable();
    sorted.dedup();

    let mut result = String::new();
    let mut i = 0;

    while i < sorted.len() {
        let Some(&start) = sorted.get(i) else {
            break;
        };
        let mut end = start;

        // Find consecutive range
        while i + 1 < sorted.len() {
            let Some(&next) = sorted.get(i + 1) else {
                break;
            };
            if next != end + 1 {
                break;
            }
            i += 1;
            end = next;
        }

        if !result.is_empty() {
            result.push(',');
        }

        if start == end {
            // write! to String is infallible
            _ = write!(result, "{start}");
        } else {
            _ = write!(result, "{start}-{end}");
        }

        i += 1;
    }

    result
}

/// Format a list of CPU IDs as a kernel hex bitmask string.
///
/// Produces the comma-separated 32-bit word format used by files like
/// `/proc/irq/default_smp_affinity` and
/// `/sys/devices/virtual/workqueue/cpumask`. Words are ordered most
/// significant first; all words after the first are zero-padded to
/// 8 hex digits (e.g., `[0, 1]` -> `"3"`, `[32]` -> `"1,00000000"`).
#[cfg(target_os = "linux")]
#[must_use]
#[expect(
    clippy::integer_division,
    reason = "dividing CPU IDs into 32-bit mask words"
)]
pub(crate) fn format_cpumask(cpus: &[usize]) -> String {
    use std::fmt::Write as _;

    let Some(&max) = cpus.iter().max() else {
        return "0".to_owned();
    };

    let mut words = vec![0u32; max / 32 + 1];
    for &cpu in cpus {
        if let Some(word) = words.get_mut(cpu / 32) {
            *word |= 1u32 << (cpu % 32);
        }
    }

    let mut result = String::new();
    for (index, word) in words.iter().rev().enumerate() {
        if index == 0 {
            // write! to String is infallible
            _ = write!(result, "{word:x}");
        } else {
            _ = write!(result, ",{word:08x}");
        }
    }

    result
}

/// Pin the current thread to the specified CPU cores.
///
/// Uses `sched_setaffinity` on Linux via the `nix` crate.
#[cfg(target_os = "linux")]
pub fn pin_current_thread(cpus: &[usize]) -> io::Result<()> {
    pin_tid(0, cpus)
}

/// Pin a thread by its kernel thread ID (TID) to the specified CPU cores.
///
/// Unlike [`pin_thread`], this works on threads of other processes
/// (e.g., Firecracker vCPU threads found under `/proc/<pid>/task`).
/// A TID of 0 targets the calling thread.
#[cfg(target_os = "linux")]
pub fn pin_tid(tid: libc::pid_t, cpus: &[usize]) -> io::Result<()> {
    use nix::sched::{CpuSet, sched_setaffinity};
    use nix::unistd::Pid;

    if cpus.is_empty() {
        return Ok(());
    }

    let mut set = CpuSet::new();
    for &cpu in cpus {
        set.set(cpu)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
    }

    sched_setaffinity(Pid::from_raw(tid), &set).map_err(io::Error::other)
}

/// Pin the current thread to the specified CPU cores.
///
/// No-op on non-Linux platforms.
#[cfg(not(target_os = "linux"))]
pub fn pin_current_thread(_cpus: &[usize]) -> std::io::Result<()> {
    Ok(())
}

/// Pin a thread by its native handle to the specified CPU cores.
///
/// Uses `pthread_setaffinity_np` on Linux.
#[cfg(target_os = "linux")]
pub fn pin_thread(thread_id: libc::pthread_t, cpus: &[usize]) -> io::Result<()> {
    if cpus.is_empty() {
        return Ok(());
    }

    #[expect(
        unsafe_code,
        clippy::multiple_unsafe_ops_per_block,
        reason = "pthread_setaffinity_np requires unsafe FFI"
    )]
    // SAFETY: Same as pin_current_thread, plus we're passing a valid pthread_t.
    unsafe {
        let mut set: libc::cpu_set_t = std::mem::zeroed();
        libc::CPU_ZERO(&mut set);

        for &cpu in cpus {
            if cpu < libc::CPU_SETSIZE as usize {
                libc::CPU_SET(cpu, &mut set);
            }
        }

        let result =
            libc::pthread_setaffinity_np(thread_id, size_of::<libc::cpu_set_t>(), &raw const set);

        if result == 0 {
            Ok(())
        } else {
            Err(io::Error::from_raw_os_error(result))
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use hegel::{TestCase, generators as gs};

    use super::*;

    /// Online CPU IDs as a host reports them: unsorted, with duplicates, and with gaps.
    fn cpu_ids() -> impl gs::PrintableGenerator<Vec<usize>> {
        gs::vecs(gs::integers::<usize>().max_value(255)).max_size(24)
    }

    /// The IDs of a cpuset string, read range by range, with each range checked to be
    /// written in the most compact form: `a-b` only for `a < b`, and no two ranges that
    /// could have been one.
    fn read_compact_cpuset(cpuset: &str) -> Vec<usize> {
        let mut ids = Vec::new();
        if cpuset.is_empty() {
            return ids;
        }
        let mut last_end: Option<usize> = None;
        for part in cpuset.split(',') {
            let (start, end) = if let Some((start, end)) = part.split_once('-') {
                let (start, end) = (start.parse().unwrap(), end.parse().unwrap());
                assert!(start < end, "{part} in {cpuset} is a range of one");
                (start, end)
            } else {
                let id = part.parse().unwrap();
                (id, id)
            };
            if let Some(last_end) = last_end {
                assert!(
                    start > last_end + 1,
                    "{part} in {cpuset} joins the range before it"
                );
            }
            ids.extend(start..=end);
            last_end = Some(end);
        }
        ids
    }

    /// The housekeeping cores are the lowest one, or the lowest two from eight IDs up,
    /// and the benchmark cores are the rest, so the two never share a core unless there is
    /// only one. No IDs at all falls back to core 0 for both.
    fn assert_partitions(ids: &[usize], layout: &CpuLayout) {
        let online = ids.iter().copied().collect::<BTreeSet<_>>();
        let sorted = online.iter().copied().collect::<Vec<_>>();
        match sorted.as_slice() {
            [] => {
                assert_eq!(layout.housekeeping, [0], "{ids:?}");
                assert_eq!(layout.benchmark, [0], "{ids:?}");
            },
            [only] => {
                assert_eq!(layout.housekeeping, [*only], "{ids:?}");
                assert_eq!(layout.benchmark, [*only], "{ids:?}");
            },
            _ => {
                let housekeeping = if sorted.len() >= 8 { 2 } else { 1 };
                assert_eq!(layout.housekeeping, sorted[..housekeeping], "{ids:?}");
                assert_eq!(layout.benchmark, sorted[housekeeping..], "{ids:?}");
            },
        }
        assert_eq!(layout.has_isolation(), online.len() >= 2, "{ids:?}");
        assert_eq!(
            read_compact_cpuset(&layout.housekeeping_cpuset()),
            layout.housekeeping,
            "{ids:?}"
        );
        assert_eq!(
            read_compact_cpuset(&layout.benchmark_cpuset()),
            layout.benchmark,
            "{ids:?}"
        );
    }

    #[hegel::test]
    #[hegel::explicit_test_case(ids = Vec::<usize>::new())]
    #[hegel::explicit_test_case(ids = vec![5usize])]
    // The scenario suite runs on two-vCPU runners, so without isolation at two cores its
    // cgroup placement would silently go unexercised in CI.
    #[hegel::explicit_test_case(ids = vec![0usize, 1])]
    #[hegel::explicit_test_case(ids = vec![0usize, 1, 2, 3, 4, 5, 6])]
    #[hegel::explicit_test_case(ids = vec![0usize, 1, 2, 3, 4, 5, 6, 7])]
    // SMT disabled on an interleaved-sibling topology (e.g., AMD): only the even-numbered
    // cores remain online.
    #[hegel::explicit_test_case(ids = vec![0usize, 2, 4, 6])]
    #[hegel::explicit_test_case(ids = vec![0usize, 2, 4, 6, 8, 10, 12, 14])]
    #[hegel::explicit_test_case(ids = vec![6usize, 2, 0, 4, 2])]
    fn property_layout_partitions_the_online_ids(tc: TestCase) {
        let ids: Vec<usize> = tc.draw(cpu_ids());
        assert_partitions(&ids, &CpuLayout::with_cpu_ids(ids.clone()));
    }

    #[hegel::test]
    #[hegel::explicit_test_case(cores = 0usize)]
    #[hegel::explicit_test_case(cores = 1usize)]
    #[hegel::explicit_test_case(cores = 7usize)]
    #[hegel::explicit_test_case(cores = 8usize)]
    fn property_core_count_layout_numbers_cores_from_zero(tc: TestCase) {
        let cores = tc.draw(gs::integers::<usize>().max_value(256));
        let ids = (0..cores).collect::<Vec<_>>();
        assert_partitions(&ids, &CpuLayout::with_core_count(cores));
    }

    #[hegel::test]
    #[hegel::explicit_test_case(cpus = Vec::<usize>::new())]
    #[hegel::explicit_test_case(cpus = vec![3usize])]
    #[hegel::explicit_test_case(cpus = vec![2usize, 3, 4, 5])]
    #[hegel::explicit_test_case(cpus = vec![0usize, 2, 3, 4, 7, 8])]
    #[hegel::explicit_test_case(cpus = vec![5usize, 3, 4, 2])]
    fn property_cpuset_lists_each_cpu_once_in_compact_ranges(tc: TestCase) {
        let cpus: Vec<usize> = tc.draw(cpu_ids());
        let cpuset = format_cpuset(&cpus);
        let expected = cpus.iter().copied().collect::<BTreeSet<_>>();
        assert_eq!(
            read_compact_cpuset(&cpuset),
            expected.iter().copied().collect::<Vec<_>>(),
            "{cpus:?} as {cpuset}"
        );
        #[cfg(target_os = "linux")]
        if !cpus.is_empty() {
            assert_eq!(
                parse_cpu_id_list(&cpuset),
                Some(expected.into_iter().collect()),
                "{cpus:?} as {cpuset}"
            );
        }
    }

    /// A kernel CPU list as `/sys/devices/system/cpu/online` writes it, from
    /// `(start, extra)` parts: `start` alone when `extra` is `None`, else `start-(start+extra)`.
    #[cfg(target_os = "linux")]
    fn cpu_list(parts: &[(usize, Option<usize>)]) -> (String, Vec<usize>) {
        let mut ids = Vec::new();
        let list = parts
            .iter()
            .map(|&(start, extra)| {
                if let Some(extra) = extra {
                    ids.extend(start..=start + extra);
                    format!("{start}-{}", start + extra)
                } else {
                    ids.push(start);
                    start.to_string()
                }
            })
            .collect::<Vec<_>>()
            .join(",");
        (list, ids)
    }

    #[cfg(target_os = "linux")]
    #[hegel::test]
    #[hegel::explicit_test_case(parts = vec![(0usize, Some(3usize))], newline = false)]
    #[hegel::explicit_test_case(parts = vec![(0usize, Some(3usize)), (8, Some(3))], newline = true)]
    #[hegel::explicit_test_case(parts = vec![(0usize, None::<usize>), (2, None), (4, None)], newline = false)]
    #[hegel::explicit_test_case(parts = vec![(3usize, Some(0usize))], newline = false)]
    fn property_cpu_id_list_expands_each_part_in_order(tc: TestCase) {
        let parts = tc.draw(
            gs::vecs(gs::tuples!(
                gs::integers::<usize>().max_value(255),
                gs::optional(gs::integers::<usize>().max_value(8)),
            ))
            .min_size(1)
            .max_size(8),
        );
        let newline = tc.draw(gs::booleans());
        let (mut list, ids) = cpu_list(&parts);
        if newline {
            list.push('\n');
        }
        assert_eq!(parse_cpu_id_list(&list), Some(ids), "{list:?}");
    }

    #[cfg(target_os = "linux")]
    #[hegel::test]
    #[hegel::explicit_test_case(low = 1usize, gap = 2usize, word = "abc".to_owned())]
    #[hegel::explicit_test_case(low = 0usize, gap = 1usize, word = "x".to_owned())]
    fn property_cpu_id_list_refuses_a_reversed_range_or_a_word(tc: TestCase) {
        let low = tc.draw(gs::integers::<usize>().max_value(255));
        let gap = tc.draw(gs::integers::<usize>().min_value(1).max_value(255));
        let word = tc.draw(
            gs::text()
                .alphabet("abcdefghijklmnopqrstuvwxyz")
                .min_size(1)
                .max_size(8),
        );
        let reversed = format!("{}-{low}", low + gap);
        assert_eq!(parse_cpu_id_list(&reversed), None, "{reversed}");
        assert_eq!(parse_cpu_id_list(&word), None, "{word}");
        let trailing = format!("0-3,{word}");
        assert_eq!(parse_cpu_id_list(&trailing), None, "{trailing}");
    }

    /// The CPUs whose bits a kernel hex bitmask sets, with each word after the first checked
    /// to be eight hex digits and the first to carry no leading zero.
    #[cfg(target_os = "linux")]
    fn read_cpumask(mask: &str) -> BTreeSet<usize> {
        let words = mask.split(',').collect::<Vec<_>>();
        let (first, rest) = words.split_first().unwrap();
        assert!(
            *first == "0" || !first.starts_with('0'),
            "{mask} has a leading zero word or digit"
        );
        let mut cpus = BTreeSet::new();
        for (index, word) in words.iter().rev().enumerate() {
            if rest.len() == index {
                assert!(word.len() <= 8, "{mask}");
            } else {
                assert_eq!(word.len(), 8, "{mask}");
            }
            let bits = u32::from_str_radix(word, 16).unwrap();
            for bit in 0..32 {
                if bits & (1 << bit) != 0 {
                    cpus.insert(index * 32 + bit);
                }
            }
        }
        cpus
    }

    #[cfg(target_os = "linux")]
    #[hegel::test]
    #[hegel::explicit_test_case(cpus = Vec::<usize>::new())]
    #[hegel::explicit_test_case(cpus = vec![0usize])]
    #[hegel::explicit_test_case(cpus = vec![0usize, 1, 2, 3, 4, 5, 6, 7])]
    #[hegel::explicit_test_case(cpus = vec![31usize])]
    #[hegel::explicit_test_case(cpus = vec![32usize])]
    #[hegel::explicit_test_case(cpus = vec![0usize, 32, 33])]
    #[hegel::explicit_test_case(cpus = vec![64usize, 1])]
    fn property_cpumask_sets_one_bit_per_cpu(tc: TestCase) {
        let cpus: Vec<usize> = tc.draw(cpu_ids());
        let mask = format_cpumask(&cpus);
        assert_eq!(
            read_cpumask(&mask),
            cpus.iter().copied().collect::<BTreeSet<_>>(),
            "{cpus:?} as {mask}"
        );
    }
}
