//! Scenarios side by side, each in a lane of its own.
//!
//! A runner takes a whole host for itself: its locks, its cgroups, and its network namespace are at fixed
//! paths, its sweep kills every VM of the host's that it did not boot, and it puts every VM on the host's
//! last CPUs. A lane is a part of the host that looks like a whole one. It has CPUs, cgroups, processes, a
//! `/run`, and a work directory of its own, so neither a runner nor the check of a scenario meets what
//! another lane runs.
//!
//! Before it boots a VM, a runner flushes each filesystem that has a file of the run, and waits for all that
//! any process wrote there. On the host's disk that is what the other lanes and the image builds wrote, which
//! can take longer than a run's timeout. So the work directory is an ext4 in memory, and the images are read
//! through an overlay with nothing to flush. A tmpfs alone would take the memory of a VM's whole disk, which
//! the runner allocates before it boots.

use std::fs;
use std::process::Command;
use std::sync::{Arc, Mutex, PoisonError};

use anyhow::{Context as _, Result};
use camino::{Utf8Path, Utf8PathBuf};

/// The fewest with which a runner keeps its VMs off the CPU that it works on itself.
const LANE_CPUS: usize = 2;
/// Each VM of a scenario has up to 1 GiB, and a second one may outlive its runner.
const MAX_LANES: usize = 4;

const ONLINE_CPUS: &str = "/sys/devices/system/cpu/online";
const CGROUP_ROOT: &str = "/sys/fs/cgroup";
const LANES_CGROUP: &str = "/sys/fs/cgroup/bencher-lanes";

/// Enters the lane whose cgroup and directory are the first 2 arguments, with a work directory and the images
/// at the next 2, and runs the rest there.
///
/// The harness has a cgroup below the lane's, since one that holds a process gives its children no
/// controllers. The last shell stays as the first process of the lane, where it reaps what a killed runner
/// leaves, and takes every process with it as it ends.
const ENTER: &str = r#"
set -e
echo $$ > "$0/cgroup.procs"
exec unshare --mount --cgroup --propagation private sh -e -c '
umount --lazy /sys/fs/cgroup
mount -t cgroup2 lane /sys/fs/cgroup
mkdir -p /sys/fs/cgroup/harness
echo $$ > /sys/fs/cgroup/harness/cgroup.procs
mount -t tmpfs lane /run
mount --bind "$0/online" /sys/devices/system/cpu/online
mount -t tmpfs lane "$1"
truncate --size 16G "$1/disk"
mkfs.ext4 -q "$1/disk"
mount -o loop,discard "$1/disk" "$1"
export TMPDIR="$1"
mount -t overlay -o "lowerdir=$2:$0/empty" lane "$2"
shift 2
exec unshare --pid --fork --kill-child --mount-proc sh -c "\"\$@\"; exit \$?" sh "$@"
' "$@"
"#;

pub(super) struct Lane {
    is_for_waits: bool,
    cpus: String,
    cgroup: Utf8PathBuf,
    dir: Utf8PathBuf,
    _parent: Arc<LanesCgroup>,
}

/// The cgroup above the lanes' own, which goes with the last of them. A lane that is done must leave it, since
/// the others still make their cgroups there, with the controllers that it gives them.
struct LanesCgroup;

impl LanesCgroup {
    fn create() -> Result<Self> {
        fs::create_dir_all(LANES_CGROUP)
            .with_context(|| format!("Failed to create {LANES_CGROUP}"))?;
        let created = Self;
        // At the root systemd takes back a controller that no cgroup below gives to its own.
        for cgroup in [CGROUP_ROOT, LANES_CGROUP] {
            for controller in ["+cpuset", "+memory"] {
                write(
                    &Utf8Path::new(cgroup).join("cgroup.subtree_control"),
                    controller,
                )?;
            }
        }
        Ok(created)
    }
}

impl Drop for LanesCgroup {
    fn drop(&mut self) {
        if let Err(e) = fs::remove_dir(LANES_CGROUP) {
            println!("Failed to remove {LANES_CGROUP}: {e}");
        }
    }
}

impl Lane {
    /// As many lanes as the online CPUs have room for, with their files in `dir`.
    pub(super) fn all(dir: &Utf8Path) -> Result<Vec<Self>> {
        let online = fs::read_to_string(ONLINE_CPUS)
            .with_context(|| format!("Failed to read {ONLINE_CPUS}"))?;
        let parent = Arc::new(LanesCgroup::create()?);
        Ok(cpu_sets(&cpu_ids(&online)?)
            .into_iter()
            .enumerate()
            .map(|(index, CpuSet { cpus, is_shared })| Self {
                is_for_waits: is_shared,
                cpus,
                cgroup: Utf8Path::new(LANES_CGROUP).join(index.to_string()),
                dir: dir.join(index.to_string()),
                _parent: Arc::clone(&parent),
            })
            .collect())
    }

    /// Whether the lane is for scenarios that mostly wait, since it shares its CPUs with other lanes.
    pub(super) fn is_for_waits(&self) -> bool {
        self.is_for_waits
    }

    /// Runs `program` in the lane, with `work_dir` as the path of the lane's own work directory, and with the
    /// host's `images_dir` to read.
    pub(super) fn command(
        &self,
        work_dir: &Utf8Path,
        images_dir: &Utf8Path,
        program: &std::path::Path,
    ) -> Result<Command> {
        // New for each program, since no process enters a cgroup whose children have controllers.
        if self.cgroup.exists() {
            remove_cgroup(&self.cgroup)
                .with_context(|| format!("Failed to remove {}", self.cgroup))?;
        }
        // An overlay takes no fewer than 2 directories.
        for dir in [&self.cgroup, &self.dir.join("empty")] {
            fs::create_dir_all(dir).with_context(|| format!("Failed to create {dir}"))?;
        }
        write(&self.cgroup.join("cpuset.cpus"), &self.cpus)?;
        write(&self.dir.join("online"), &self.cpus)?;
        let mut command = Command::new("sh");
        command
            .args(["-c", ENTER, self.cgroup.as_str()])
            .args([&self.dir, work_dir, images_dir])
            .arg(program);
        Ok(command)
    }
}

impl Drop for Lane {
    fn drop(&mut self) {
        if self.cgroup.exists()
            && let Err(e) = remove_cgroup(&self.cgroup)
        {
            println!("Failed to remove {}: {e}", self.cgroup);
        }
        drop(fs::remove_dir_all(&self.dir));
    }
}

fn write(path: &Utf8Path, value: &str) -> Result<()> {
    fs::write(path, value).with_context(|| format!("Failed to write {value} to {path}"))
}

fn remove_cgroup(cgroup: &Utf8Path) -> std::io::Result<()> {
    for entry in cgroup.read_dir_utf8()? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            remove_cgroup(entry.path())?;
        }
    }
    fs::remove_dir(cgroup)
}

/// The CPUs of a kernel's list, as in `0-3,8`.
fn cpu_ids(list: &str) -> Result<Vec<usize>> {
    let mut ids = Vec::new();
    for range in list.trim().split(',') {
        let (from, to) = range.split_once('-').unwrap_or((range, range));
        ids.extend(from.parse()?..=to.parse::<usize>()?);
    }
    Ok(ids)
}

#[derive(Debug, PartialEq, Eq)]
struct CpuSet {
    /// As a kernel's list.
    cpus: String,
    is_shared: bool,
}

/// The CPUs of each lane. No 2 lanes share one, so a VM that is timed or sampled in one lane has as much of
/// its CPU as it has alone. But where there are 2 lanes, there is 1 more for scenarios that mostly wait, on
/// the first CPU of each of the 2, where a runner has no VM.
fn cpu_sets(ids: &[usize]) -> Vec<CpuSet> {
    let set_of = |ids: &[usize], is_shared| CpuSet {
        cpus: ids
            .iter()
            .map(usize::to_string)
            .collect::<Vec<_>>()
            .join(","),
        is_shared,
    };
    let (lanes, _rest) = ids.as_chunks::<LANE_CPUS>();
    let lanes = lanes.get(..MAX_LANES).unwrap_or(lanes);
    let mut sets: Vec<_> = lanes.iter().map(|lane| set_of(lane, false)).collect();
    match lanes {
        [] => sets.push(set_of(ids, false)),
        [[first, _], [second, _], ..] => sets.push(set_of(&[*first, *second], true)),
        _ => {},
    }
    sets
}

/// Gives each worker that is free the item that `next` takes for it from those that are left, and returns
/// once every worker finds none.
pub(super) fn share_out<W: Send, T: Send>(
    workers: impl IntoIterator<Item = W>,
    items: Vec<T>,
    next: impl Fn(&W, &mut Vec<T>) -> Option<T> + Sync,
    work: impl Fn(&W, T) + Sync,
) {
    let items = Mutex::new(items);
    let (items, next, work) = (&items, &next, &work);
    std::thread::scope(|scope| {
        for worker in workers {
            scope.spawn(move || {
                loop {
                    let item = next(
                        &worker,
                        &mut items.lock().unwrap_or_else(PoisonError::into_inner),
                    );
                    let Some(item) = item else { break };
                    work(&worker, item);
                }
            });
        }
    });
}

/// Takes the first item for a lane: for one that is for waits, the first that waits, and for any other
/// the first that does not, or else what is left.
pub(super) fn take_for_lane<T>(
    is_for_waits: bool,
    items: &mut Vec<T>,
    waits: impl Fn(&T) -> bool,
) -> Option<T> {
    let suited = items.iter().position(|item| waits(item) == is_for_waits);
    let at = if is_for_waits {
        suited?
    } else {
        suited.unwrap_or(0)
    };
    (at < items.len()).then(|| items.remove(at))
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use super::*;

    // Kills a lane that shares a CPU where a VM may be timed, one of a single CPU, on which a runner
    // isolates nothing, one for waits that has a VM where another lane has one, and a host too small for 1
    // lane that gets none.
    #[test]
    fn each_lane_that_does_not_wait_has_cpus_of_its_own() {
        for (online, lanes, for_waits) in [
            ("0", &["0"][..], None),
            ("0-1\n", &["0,1"], None),
            ("0-3\n", &["0,1", "2,3"], Some("0,2")),
            ("0-4", &["0,1", "2,3"], Some("0,2")),
            ("0,2,4,6-7", &["0,2", "4,6"], Some("0,4")),
            ("0-15", &["0,1", "2,3", "4,5", "6,7"], Some("0,2")),
        ] {
            let set = |cpus: &&str, is_shared| CpuSet {
                cpus: (*cpus).to_owned(),
                is_shared,
            };
            let expected: Vec<_> = lanes
                .iter()
                .map(|cpus| set(cpus, false))
                .chain(for_waits.iter().map(|cpus| set(cpus, true)))
                .collect();

            assert_eq!(cpu_sets(&cpu_ids(online).unwrap()), expected, "{online}");
        }
        cpu_ids("").unwrap_err();
    }

    // Kills a queue that drops or repeats an item, and one that gives a worker its next item only once
    // every other is done with theirs.
    #[test]
    fn each_item_is_done_once_by_the_first_free_worker() {
        let (sender, done) = mpsc::sync_channel(9);
        let (release, held) = mpsc::sync_channel::<()>(0);
        let held = Mutex::new(held);
        let release = Mutex::new(Some(release));

        share_out(
            0..2,
            (0..9).collect(),
            |_worker, items| (!items.is_empty()).then(|| items.remove(0)),
            |_worker, item| {
                if item == 0 {
                    held.lock().unwrap().recv().unwrap_err();
                }
                sender.send(item).unwrap();
                if item == 8 {
                    release.lock().unwrap().take();
                }
            },
        );
        drop(sender);

        assert_eq!(done.iter().collect::<Vec<_>>(), [1, 2, 3, 4, 5, 6, 7, 8, 0]);
    }

    // Kills a scenario that is timed or sampled on the CPUs that lanes share, and one that waits and is
    // left over once the lane for waits is busy.
    #[test]
    fn only_what_waits_runs_in_the_lane_for_waits() {
        let take = |is_for_waits| {
            let mut items = vec!["a", "wait b", "c", "wait d"];
            std::iter::from_fn(|| {
                take_for_lane(is_for_waits, &mut items, |item| item.starts_with("wait"))
            })
            .collect::<Vec<_>>()
        };

        assert_eq!(take(true), ["wait b", "wait d"]);
        assert_eq!(take(false), ["a", "c", "wait b", "wait d"]);
    }
}
