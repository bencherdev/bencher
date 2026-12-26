//! The empty VM's counts, measured once for each VM shape on each host identity, and cached in the
//! state directory.
//!
//! The cache is one file, written whole to a temporary file and renamed over the last, so a
//! runner stopped at any point leaves either the cache it had or the new one. A calibration
//! writes only once every empty VM has run, so one cut short leaves no baseline at all.

use std::collections::BTreeMap;
use std::io::Write as _;
use std::os::unix::fs::DirBuilderExt as _;

use bencher_json::{Cpu, Disk, Memory, Sha256};
use bencher_output_protocol::results::Record;
use camino::{Utf8Path, Utf8PathBuf};
use serde::{Deserialize, Serialize};
use slog::{Logger, info, warn};

use super::{CALIBRATION_RUNS, CalibrationError, GuestCounts, NoCounters};

use crate::RunnerError;
use crate::firecracker::FirecrackerError;
use crate::jail::{COUNTERS_DIR, current_euid};
use crate::run::RunOutput;

const CACHE_FILE: &str = "baseline.json";

/// What an empty VM's counts depend on: a change to any part takes a new baseline.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct CacheKey {
    pub host: HostIdentity,
    pub shape: VmShape,
}

/// Everything about the runner and its host that changes an empty VM's counts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct HostIdentity {
    /// The runner's own binary, which holds the init, kernel, and Firecracker it bundles.
    pub runner: Sha256,
    pub on_disk: DiskDigests,
    pub cpu: CpuIdentity,
    /// The host kernel's release, or empty where the kernel does not say.
    pub kernel_release: String,
}

/// The digest of each binary the runner boots every VM from that it found on disk, and none of one
/// it bundles.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct DiskDigests {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub init: Option<Sha256>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kernel: Option<Sha256>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub firecracker: Option<Sha256>,
}

/// The CPU's model and microcode, as the kernel names them.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct CpuIdentity(BTreeMap<String, String>);

/// Everything about a VM that changes what its guest runs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct VmShape {
    pub vcpus: Cpu,
    pub memory: Memory,
    pub disk: Disk,
    pub network: bool,
    /// Whether the VM has the drive a job's declared artifacts are copied to.
    pub artifacts: bool,
    pub kernel_cmdline: String,
    /// The digest of a kernel other than the runner's own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kernel: Option<Sha256>,
}

/// Where the cache lives.
#[derive(Debug, Clone)]
pub(crate) struct BaselineStore {
    dir: Utf8PathBuf,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Cache {
    entries: Vec<Entry>,
}

#[derive(Debug, Serialize, Deserialize)]
struct Entry {
    key: CacheKey,
    baseline: GuestCounts,
}

impl CpuIdentity {
    /// The lines of `/proc/cpuinfo` that name the first CPU's model and microcode.
    pub(crate) fn from_cpuinfo(cpuinfo: &str) -> Self {
        const FIELDS: [&str; 10] = [
            "vendor_id",
            "cpu family",
            "model",
            "model name",
            "stepping",
            "microcode",
            "CPU implementer",
            "CPU variant",
            "CPU part",
            "CPU revision",
        ];
        Self(
            cpuinfo
                .lines()
                .take_while(|line| !line.trim().is_empty())
                .filter_map(|line| {
                    let (field, value) = line.split_once(':')?;
                    let field = field.trim();
                    FIELDS
                        .contains(&field)
                        .then(|| (field.to_owned(), value.trim().to_owned()))
                })
                .collect(),
        )
    }

    /// This host's CPU, or an empty identity where the kernel does not say.
    pub(crate) fn of_host() -> Self {
        std::fs::read_to_string("/proc/cpuinfo").map_or_else(
            |_unread| Self::default(),
            |cpuinfo| Self::from_cpuinfo(&cpuinfo),
        )
    }
}

impl HostIdentity {
    /// This host, with the runner whose digest is `runner` and what it boots from disk.
    pub(crate) fn of_host(runner: Sha256, on_disk: DiskDigests) -> Self {
        Self {
            runner,
            on_disk,
            cpu: CpuIdentity::of_host(),
            kernel_release: std::fs::read_to_string("/proc/sys/kernel/osrelease")
                .map_or_default(|release| release.trim().to_owned()),
        }
    }
}

/// The counts of a VM that ended as one with no command does, if they can be part of a baseline.
fn empty_vm_counts(
    output: RunOutput,
    counted: Result<GuestCounts, NoCounters>,
) -> Result<GuestCounts, RunnerError> {
    let RunOutput {
        exit_code, stderr, ..
    } = output;
    let no_command = Record::no_command();
    if (exit_code, stderr.as_bytes()) != (no_command.exit_code, &no_command.stderr) {
        return Err(CalibrationError::NotEmpty { exit_code, stderr }.into());
    }
    let counts = counted.map_err(FirecrackerError::NotCounted)?;
    if let Some((event, ring)) = counts.uncounted() {
        return Err(CalibrationError::Uncounted { event, ring }.into());
    }
    Ok(counts)
}

impl BaselineStore {
    pub(crate) fn new(state_dir: &Utf8Path) -> Self {
        Self {
            dir: state_dir.join(COUNTERS_DIR),
        }
    }

    fn path(&self) -> Utf8PathBuf {
        self.dir.join(CACHE_FILE)
    }

    /// The baseline cached for `key`.
    pub(crate) fn get(&self, log: &Logger, key: &CacheKey) -> Option<GuestCounts> {
        self.load(log)
            .entries
            .into_iter()
            .find(|entry| entry.key == *key)
            .map(|entry| entry.baseline)
    }

    /// The shapes cached for another host identity and not for `host`, which a runner takes new
    /// baselines of before it takes a job.
    pub(crate) fn stale_shapes(&self, log: &Logger, host: &HostIdentity) -> Vec<VmShape> {
        let entries = self.load(log).entries;
        let current = |shape: &VmShape| {
            entries
                .iter()
                .any(|entry| entry.key.shape == *shape && entry.key.host == *host)
        };
        let mut stale: Vec<VmShape> = Vec::new();
        for entry in &entries {
            if !current(&entry.key.shape) && !stale.contains(&entry.key.shape) {
                stale.push(entry.key.shape.clone());
            }
        }
        stale
    }

    /// Cache the median of [`CALIBRATION_RUNS`] empty VMs that `boot` runs as the baseline for
    /// `key`, once every one has. The first that fails, that ends as no empty VM does, or that
    /// lacks a count every baseline needs leaves the cache as it was, and so does a median that
    /// lacks a count the baseline cached for `key` holds. None runs for a cache that would not be
    /// written.
    pub(crate) fn calibrate<B>(
        &self,
        log: &Logger,
        key: CacheKey,
        mut boot: B,
    ) -> Result<(), RunnerError>
    where
        B: FnMut() -> Result<(RunOutput, Result<GuestCounts, NoCounters>), RunnerError>,
    {
        match self.check_private() {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
            Ok(()) | Err(_) => {},
        }
        let runs = std::iter::repeat_with(|| {
            let (output, counted) = boot()?;
            empty_vm_counts(output, counted)
        })
        .take(CALIBRATION_RUNS)
        .collect::<Result<Vec<_>, RunnerError>>()?;
        let baseline = GuestCounts::median(&runs);
        if let Some((event, ring)) = self
            .get(log, &key)
            .and_then(|cached| baseline.lacked_of(&cached))
        {
            return Err(CalibrationError::Poorer { event, ring }.into());
        }
        self.put(log, key, baseline.clone())?;
        info!(log, "Calibrated the empty VM's counters"; "baseline" => ?baseline);
        Ok(())
    }

    /// Cache `baseline` for `key`, in place of any baseline of the same shape.
    fn put(&self, log: &Logger, key: CacheKey, baseline: GuestCounts) -> std::io::Result<()> {
        let mut cache = self.load(log);
        cache.entries.retain(|entry| entry.key.shape != key.shape);
        cache.entries.push(Entry { key, baseline });
        let json = serde_json::to_vec_pretty(&cache).map_err(std::io::Error::other)?;

        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&self.dir)?;
        self.check_private()?;
        let temp = self.dir.join(format!("{CACHE_FILE}.tmp"));
        let mut file = std::fs::File::create(&temp)?;
        file.write_all(&json)?;
        file.sync_all()?;
        std::fs::rename(&temp, self.path())?;
        std::fs::File::open(&self.dir)?.sync_all()
    }

    /// Refuses a directory where anybody but the runner could have put the cache, which is trusted
    /// when read, or a link at a name that the runner writes.
    fn check_private(&self) -> std::io::Result<()> {
        if bencher_oci::private_to(self.dir.as_std_path(), current_euid())? {
            return Ok(());
        }
        Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            format!("{} is not a directory private to the runner", self.dir),
        ))
    }

    /// The cache, or an empty one where there is none or it does not read, which a calibration
    /// then writes over whole.
    fn load(&self, log: &Logger) -> Cache {
        let path = self.path();
        let bytes = match self.check_private().and_then(|()| std::fs::read(&path)) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Cache::default(),
            Err(e) => {
                warn!(log, "Counter baselines not read"; "path" => path.as_str(), "error" => %e);
                return Cache::default();
            },
        };
        serde_json::from_slice(&bytes).unwrap_or_else(|e| {
            warn!(log, "Counter baselines not read"; "path" => path.as_str(), "error" => %e);
            Cache::default()
        })
    }
}

#[cfg(test)]
mod tests {
    use bencher_json::runner::{CounterEvent, CounterRing};
    use bencher_json::{Cpu, Disk, Memory, Sha256};
    use camino::{Utf8Path, Utf8PathBuf};

    use super::{BaselineStore, CacheKey, CpuIdentity, DiskDigests, HostIdentity, VmShape};
    use crate::RunnerError;
    use crate::counter::tests::{empty_vm, no_command, required};
    use crate::counter::{CALIBRATION_RUNS, GuestCounts, NoCounters};
    use crate::firecracker::FirecrackerError;
    use crate::log::discard;
    use crate::run::RunOutput;

    const SKYLAKE: &str = "processor\t: 0\nvendor_id\t: GenuineIntel\ncpu family\t: 6\nmodel\t\t: 85\nmodel name\t: Intel(R) Xeon(R) W-2145\nstepping\t: 4\nmicrocode\t: 0x2007006\ncpu MHz\t\t: 3700.000\n\nprocessor\t: 1\nvendor_id\t: GenuineIntel\nmicrocode\t: 0x9999\ncpu MHz\t\t: 1200.000\n";

    fn store() -> (tempfile::TempDir, BaselineStore) {
        let dir = tempfile::tempdir().unwrap();
        let root = Utf8PathBuf::try_from(dir.path().to_path_buf()).unwrap();
        (dir, BaselineStore::new(&root))
    }

    fn shape() -> VmShape {
        VmShape {
            vcpus: Cpu::try_from(4).unwrap(),
            memory: Memory::from_mib(48 * 1024).unwrap(),
            disk: Disk::from_mib(10 * 1024).unwrap(),
            network: false,
            artifacts: false,
            kernel_cmdline: "console=ttyS0".to_owned(),
            kernel: None,
        }
    }

    fn key() -> CacheKey {
        CacheKey {
            host: HostIdentity {
                runner: Sha256::compute(b"runner"),
                on_disk: DiskDigests::default(),
                cpu: CpuIdentity::from_cpuinfo(SKYLAKE),
                kernel_release: "6.8.0-101-generic".to_owned(),
            },
            shape: shape(),
        }
    }

    /// Calibrate `key` with empty VMs that count `count`.
    fn calibrate(store: &BaselineStore, key: &CacheKey, count: u64) {
        store
            .calibrate(&discard(), key.clone(), || {
                Ok((no_command(), Ok(required(count))))
            })
            .unwrap();
    }

    // Kills an identity that reads a later CPU's lines, or a field that moves with load, either
    // of which takes a new baseline on an unchanged host.
    #[test]
    fn the_cpu_is_named_by_its_first_model_and_microcode() {
        let identity = CpuIdentity::from_cpuinfo(SKYLAKE);
        let reloaded = CpuIdentity::from_cpuinfo(&SKYLAKE.replace("3700.000", "1000.000"));
        let updated = CpuIdentity::from_cpuinfo(&SKYLAKE.replace("0x2007006", "0x2007008"));

        assert_eq!(identity, reloaded, "the clock is no part of the CPU");
        assert_ne!(identity, updated, "the microcode is");
        assert_ne!(identity, CpuIdentity::default());
    }

    // Kills a baseline that is not the median of every empty VM, and a calibration that leaves the
    // baseline it was asked to replace.
    #[test]
    fn a_calibration_caches_the_median_in_place_of_the_last() {
        let (_dir, store) = store();
        for (first, median) in [(0, 300), (1_000, 1_300)] {
            let mut boots = 0;

            store
                .calibrate(&discard(), key(), || {
                    boots += 1;
                    Ok((no_command(), Ok(required(first + 100 * boots))))
                })
                .unwrap();

            assert_eq!(boots, CALIBRATION_RUNS as u64);
            assert_eq!(store.get(&discard(), &key()), Some(required(median)));
        }
    }

    // Kills a new baseline that takes the place of one with a count it lacks, which that count's
    // line then loses, one refused although it holds every count, a loss that is not said, and a
    // baseline that another host's keeps out.
    #[test]
    fn a_calibration_never_replaces_a_baseline_with_a_poorer_one() {
        const BRANCHES: (CounterEvent, CounterRing) = (CounterEvent::Branches, CounterRing::User);
        const MISSES: (CounterEvent, CounterRing) = (CounterEvent::CacheMisses, CounterRing::User);
        let with = |count, more: &[(CounterEvent, CounterRing)]| {
            let mut counts = required(count);
            counts.extend(more.iter().map(|&key| (key, count)));
            counts
        };
        let mut other = key();
        other.host.runner = Sha256::compute(b"canary");
        for (new_key, new, replaces) in [
            (key(), with(200, &[]), false),
            (key(), with(200, &[MISSES]), false),
            (key(), with(200, &[BRANCHES]), true),
            (key(), with(200, &[BRANCHES, MISSES]), true),
            (other, with(200, &[]), true),
        ] {
            let (_dir, store) = store();
            let old = with(100, &[BRANCHES]);
            let calibrate = |key: &CacheKey, counts: &GuestCounts| {
                store.calibrate(&discard(), key.clone(), || {
                    Ok((no_command(), Ok(counts.clone())))
                })
            };
            calibrate(&key(), &old).unwrap();

            let calibrated = calibrate(&new_key, &new);

            let cached = store.get(&discard(), &new_key);
            if replaces {
                calibrated.unwrap();
                assert_eq!(cached, Some(new));
            } else {
                assert_eq!(cached, Some(old), "{new:?}");
                let error = calibrated.unwrap_err().to_string();
                assert!(
                    error.contains("Branches in the guest's user ring"),
                    "{error}"
                );
            }
        }
    }

    /// A part of the key, and how to change it.
    type Change = (&'static str, fn(&mut CacheKey));

    // Kills a key that leaves out any of its parts, which keeps a baseline a change to that part
    // has moved.
    #[test]
    fn each_part_of_the_key_has_a_baseline_of_its_own() {
        let changes: [Change; 14] = [
            ("runner", |key| {
                key.host.runner = Sha256::compute(b"canary");
            }),
            ("init on disk", |key| {
                key.host.on_disk.init = Some(Sha256::compute(b"init"));
            }),
            ("kernel on disk", |key| {
                key.host.on_disk.kernel = Some(Sha256::compute(b"kernel"));
            }),
            ("firecracker on disk", |key| {
                key.host.on_disk.firecracker = Some(Sha256::compute(b"firecracker"));
            }),
            ("host kernel", |key| key.host.kernel_release.push('2')),
            ("microcode", |key| {
                key.host.cpu =
                    CpuIdentity::from_cpuinfo(&SKYLAKE.replace("0x2007006", "0x2007008"));
            }),
            ("model", |key| {
                key.host.cpu = CpuIdentity::from_cpuinfo(&SKYLAKE.replace(": 85", ": 106"));
            }),
            ("vcpus", |key| key.shape.vcpus = Cpu::try_from(2).unwrap()),
            ("memory", |key| {
                key.shape.memory = Memory::from_mib(8 * 1024).unwrap();
            }),
            ("disk", |key| {
                key.shape.disk = Disk::from_mib(20 * 1024).unwrap();
            }),
            ("network", |key| key.shape.network = true),
            ("artifacts", |key| key.shape.artifacts = true),
            ("kernel command line", |key| {
                key.shape.kernel_cmdline.push_str(" quiet");
            }),
            ("kernel", |key| {
                key.shape.kernel = Some(Sha256::compute(b"kernel"));
            }),
        ];
        for (part, change) in changes {
            let (_dir, store) = store();
            calibrate(&store, &key(), 100);

            let mut other = key();
            change(&mut other);

            assert_eq!(store.get(&discard(), &key()), Some(required(100)));
            assert_eq!(store.get(&discard(), &other), None, "a new {part}");
        }
    }

    // Kills a calibration that caches what it has before every empty VM ran, one that goes on past
    // a VM that failed, hung, or could not be counted, or that swallows why, one that takes the
    // counts of a guest that stopped before it looked for its command, and one that caches a
    // baseline without a count every baseline needs. Each leaves the cache as it was.
    #[test]
    fn a_calibration_with_a_bad_vm_caches_nothing_and_says_why() {
        type Vm = (RunOutput, Result<GuestCounts, NoCounters>);
        type Boot = fn() -> Result<Vm, RunnerError>;
        fn ended(exit_code: i32, stderr: &str) -> Vm {
            let output = RunOutput {
                exit_code,
                stderr: stderr.to_owned(),
                ..no_command()
            };
            (output, Ok(required(100)))
        }
        /// An empty VM with every count a baseline needs but `lacked`.
        fn without(lacked: (CounterEvent, CounterRing)) -> Vm {
            let counts = required(100).less(&required(0));
            let kept = counts
                .into_iter()
                .map(|counter| (counter.event, counter.ring))
                .filter(|key| *key != lacked);
            (
                no_command(),
                Ok(GuestCounts::from_counts(kept.map(|key| (key, 100)))),
            )
        }
        let bad: [(&str, Boot); 7] = [
            ("Timeout: 120s", || {
                Err(FirecrackerError::Timeout("120s".to_owned()).into())
            }),
            ("not booted: the host counted nothing", || {
                Err(FirecrackerError::NotCounted(NoCounters::Nothing).into())
            }),
            ("exit code 1: init error: mount: proc", || {
                Ok(ended(1, "init error: mount: proc"))
            }),
            ("exit code 0", || Ok(ended(0, &no_command().stderr))),
            ("no count of Cycles in the guest's kernel ring", || {
                Ok(without((CounterEvent::Cycles, CounterRing::Kernel)))
            }),
            ("no count of Instructions in the guest's user ring", || {
                Ok(without((CounterEvent::Instructions, CounterRing::User)))
            }),
            ("no count of Instructions in the guest's user ring", || {
                Ok((no_command(), Ok(GuestCounts::default())))
            }),
        ];
        for (reason, vm) in bad {
            for cached in [None, Some(100)] {
                let (_dir, store) = store();
                if let Some(count) = cached {
                    calibrate(&store, &key(), count);
                }
                let mut boots = 0;

                let error = store
                    .calibrate(&discard(), key(), || {
                        boots += 1;
                        if boots == 3 { vm() } else { Ok(empty_vm()) }
                    })
                    .unwrap_err()
                    .to_string();

                assert!(error.contains(reason), "{reason}: {error}");
                assert_eq!(boots, 3, "{reason}");
                assert_eq!(
                    store.get(&discard(), &key()),
                    cached.map(required),
                    "{reason}"
                );
            }
        }
    }

    // Kills a cache a runner stopped partway through writing leaves for good, and one written in
    // place, which leaves a runner stopped there with no baseline at all.
    #[test]
    fn a_calibration_replaces_a_broken_cache_and_never_writes_in_place() {
        let (_dir, store) = store();
        calibrate(&store, &key(), 100);
        let whole = std::fs::read_to_string(store.path()).unwrap();
        std::fs::write(store.path(), &whole.as_bytes()[..100]).unwrap();
        assert_eq!(store.get(&discard(), &key()), None, "a cut cache is empty");

        calibrate(&store, &key(), 100);
        assert_eq!(store.get(&discard(), &key()), Some(required(100)));

        let last = std::fs::File::open(store.path()).unwrap();
        calibrate(&store, &key(), 200);
        assert_eq!(
            std::io::read_to_string(last).unwrap(),
            whole,
            "the last cache is whole until the new one is"
        );
        assert_eq!(store.get(&discard(), &key()), Some(required(200)));
    }

    // Kills a cache read or written through a link at its directory, one read from or written into a
    // directory where somebody else could have put a baseline, or a link at its name, and empty VMs
    // that boot for a cache that is not written.
    #[test]
    fn only_a_directory_private_to_the_runner_holds_the_cache() {
        use std::os::unix::fs::{PermissionsExt as _, symlink};

        let (_beside, linked) = store();
        calibrate(&linked, &key(), 200);
        let (_dir, link) = store();
        symlink(&linked.dir, &link.dir).unwrap();
        let (_shared, shared) = store();
        calibrate(&shared, &key(), 200);
        let open_to = |mode| {
            let mode = std::fs::Permissions::from_mode(mode);
            std::fs::set_permissions(&shared.dir, mode).unwrap();
        };
        open_to(0o770);

        for refused in [&link, &shared] {
            assert_eq!(refused.get(&discard(), &key()), None, "{refused:?}");
            refused
                .calibrate(&discard(), key(), || panic!("an empty VM booted"))
                .unwrap_err();
        }

        open_to(0o700);
        for untouched in [&linked, &shared] {
            assert_eq!(untouched.get(&discard(), &key()), Some(required(200)));
            assert_eq!(std::fs::read_dir(&untouched.dir).unwrap().count(), 1);
        }
    }

    // Kills a cache written into a directory that somebody else made while the empty VMs ran, or
    // through a link that came then.
    #[test]
    fn a_directory_that_comes_during_a_calibration_holds_no_cache() {
        use std::os::unix::fs::{PermissionsExt as _, symlink};

        type Come<'a> = &'a dyn Fn(&Utf8Path);
        let (_beside, linked) = store();
        calibrate(&linked, &key(), 200);
        let link: Come<'_> = &|dir| symlink(&linked.dir, dir).unwrap();
        let shared: Come<'_> = &|dir| {
            std::fs::create_dir(dir).unwrap();
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o770)).unwrap();
        };

        for (come, held) in [(link, 1), (shared, 0)] {
            let (_dir, late) = store();

            let error = late
                .calibrate(&discard(), key(), || {
                    if late.dir.symlink_metadata().is_err() {
                        come(&late.dir);
                    }
                    Ok(empty_vm())
                })
                .unwrap_err()
                .to_string();

            assert!(error.contains("not a directory private to"), "{error}");
            assert_eq!(std::fs::read_dir(&late.dir).unwrap().count(), held);
        }
        assert_eq!(linked.get(&discard(), &key()), Some(required(200)));
    }

    // Kills a startup that recalibrates nothing after a canary of the same version, or every
    // shape it holds a current baseline for.
    #[test]
    fn a_new_runner_finds_the_shapes_it_has_no_baseline_for() {
        let (_dir, store) = store();
        let mut small = key();
        small.shape.vcpus = Cpu::try_from(2).unwrap();
        calibrate(&store, &key(), 100);
        calibrate(&store, &small, 100);
        let mut current = key();
        current.host.runner = Sha256::compute(b"canary");
        calibrate(&store, &current, 100);

        assert_eq!(
            store.stale_shapes(&discard(), &current.host),
            vec![small.shape],
        );
    }
}
