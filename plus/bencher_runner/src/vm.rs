//! Linux VM execution — runs benchmarks in Firecracker microVMs.

use std::borrow::Cow;
use std::fs::File;
use std::io::{self, Write as _};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::SystemTime;

use bencher_json::Sha256;
use bencher_oci::{LayersLimit, Rootfs};
use bencher_rootfs::Ext4Capacity;
use camino::{Utf8Path, Utf8PathBuf};
use slog::{Logger, info};

use crate::checksum::file_checksum;
use crate::counter::baseline::{BaselineStore, CacheKey, DiskDigests, HostIdentity, VmShape};
use crate::counter::{GuestCounts, Lack, NoCounters};
use crate::cutoff::Cutoff;
use crate::error::RunnerError;
use crate::firecracker::{
    ArtifactsDrive, FirecrackerJobConfig, ProfileDrives, ResultsDrive, VmPurpose, refuse_cancelled,
    run_firecracker,
};
use crate::jail::{HostPreparation, JailDir, JailPaths, StateDir, VmId, chroot, netns, state};
use crate::leftovers::Leftovers;
use crate::profile::{GuestProfile, NoProfile};
use crate::run::{PulledImage, RunOutput};
use crate::work_dir::WorkDir;
use crate::{Disk, JobDeadline};

/// How many times over the layers of an image may fill its disk, since a layer
/// can replace files of the layers below it. Zeros count too: `mkfs.ext4` leaves
/// them out of the disk, but they take room on the host once unpacked.
const LAYERS_BYTES_PER_DISK: u64 = 4;

/// How many times over they may take up its inodes.
const LAYERS_ENTRIES_PER_DISK: u64 = 2;

/// An image unpacked once, with init and its config in place, which every
/// iteration builds a new guest disk from. The guest writes only to its disk,
/// so the tree stays as it was unpacked.
pub(crate) struct GuestTree {
    source: TreeSource,
    rootfs: Utf8PathBuf,
}

/// What a guest tree was built from.
enum TreeSource {
    Image(PulledImage),
    /// Only the guest's init, with no command, which calibrates the counters.
    Empty(WorkDir),
}

impl TreeSource {
    fn work_dir(&self) -> &WorkDir {
        match self {
            Self::Image(image) => image.work_dir(),
            Self::Empty(work_dir) => work_dir,
        }
    }

    fn store_dir(&self) -> Option<&Utf8Path> {
        match self {
            Self::Image(image) => Some(image.store_dir()),
            Self::Empty(_) => None,
        }
    }
}

impl GuestTree {
    pub(crate) fn prepare(
        log: &Logger,
        config: &crate::Config,
        host: &mut HostPreparation,
        cancel_flag: Option<&AtomicBool>,
        deadline: JobDeadline,
    ) -> Result<Self, RunnerError> {
        // Before the image pull, so a host that cannot jail at all fails fast.
        let cutoff = Cutoff::sandboxed(cancel_flag, deadline);
        let state_dir = prepare_state_dir(log, config, host)?;
        make_room(log, &state_dir, config.disk, host.leftovers(), cutoff)?;
        refuse_cancelled(cancel_flag)?;

        let work = state_dir.work();
        let image = PulledImage::pull(log, config, host.leftovers(), cutoff, work.as_std_path())?;
        Self::of(log, config, host.leftovers(), image, cutoff)
    }

    fn of(
        log: &Logger,
        config: &crate::Config,
        leftovers: &mut Leftovers,
        image: PulledImage,
        cutoff: Cutoff<'_>,
    ) -> Result<Self, RunnerError> {
        let rootfs = image.work_dir().path().join("rootfs");
        let filled = leftovers.run_until(cutoff, "the image was unpacked", {
            let (log, config) = (log.clone(), config.clone());
            let (image, tree) = (image.clone(), rootfs.clone());
            move |should_stop| Self::fill(&log, &config, &image, &tree, should_stop)
        });
        if let Err(e) = filled {
            leftovers.discard(cutoff, image);
            return Err(e);
        }
        Ok(Self {
            source: TreeSource::Image(image),
            rootfs,
        })
    }

    fn fill(
        log: &Logger,
        config: &crate::Config,
        image: &PulledImage,
        tree: &Utf8Path,
        should_stop: &AtomicBool,
    ) -> Result<(), RunnerError> {
        let rootfs = image.unpack(log, tree, Some(layers_limit(config.disk)), should_stop)?;

        let oci_config = image.oci_config();
        info!(log, "Writing init config");
        write_init_config(
            &rootfs,
            &oci_config.command,
            &oci_config.working_dir,
            &oci_config.env,
            config.file_paths.as_deref(),
            &config.artifact_paths,
            config.max_output_size,
        )?;

        info!(log, "Installing init binary");
        install_init_binary(&rootfs)
    }

    /// A tree of the guest's init alone, which finds no command, writes its record, and powers
    /// off: the empty VM a baseline is the count of.
    fn empty(
        log: &Logger,
        config: &crate::Config,
        host: &mut HostPreparation,
        cutoff: Cutoff<'_>,
    ) -> Result<Self, RunnerError> {
        let state_dir = prepare_state_dir(log, config, host)?;
        make_room(log, &state_dir, config.disk, host.leftovers(), cutoff)?;
        host.leftovers()
            .run_until(cutoff, "the empty VM's tree was built", {
                let (log, config) = (log.clone(), config.clone());
                move |_| {
                    let work_dir = WorkDir::create_in(&log, state_dir.work().as_std_path())?;
                    let tree = work_dir.path().join("rootfs");
                    std::fs::create_dir(&tree)?;
                    let rootfs = Rootfs::open(tree.as_std_path())?;
                    write_init_config(
                        &rootfs,
                        &[],
                        "/",
                        &[],
                        None,
                        &config.artifact_paths,
                        config.max_output_size,
                    )?;
                    install_init_binary(&rootfs)?;
                    Ok(Self {
                        source: TreeSource::Empty(work_dir),
                        rootfs: tree,
                    })
                }
            })
    }
}

/// What the layers of an image may hold whose tree has to fit `disk`.
fn layers_limit(disk: Disk) -> LayersLimit {
    let Ext4Capacity { bytes, inodes } = Ext4Capacity::of_size(disk.to_mib());
    LayersLimit {
        bytes: bytes.saturating_mul(LAYERS_BYTES_PER_DISK),
        entries: inodes.saturating_mul(LAYERS_ENTRIES_PER_DISK),
    }
}

/// The bytes that the guest's disk takes on the host, all of them allocated.
fn disk_size(disk: Disk) -> u64 {
    Ext4Capacity::of_size(disk.to_mib()).bytes
}

/// How long one empty VM may take to boot, find no command, and power off.
const CALIBRATION_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(120);

/// Boot empty VMs of `config`'s shape, and cache the median of their counts as its baseline, in
/// place of any it has that holds no count the new one lacks.
pub(crate) fn calibrate(
    log: &Logger,
    config: &crate::Config,
    host: &mut HostPreparation,
    cancel_flag: Option<&AtomicBool>,
) -> Result<(), RunnerError> {
    // The empty VMs of another shape can leave some too.
    host.leftovers()
        .settle(|| refuse_cancelled(cancel_flag).is_err());
    refuse_cancelled(cancel_flag)?;
    let key = cache_key(config, host)?;
    let cutoff = Cutoff::sandboxed(cancel_flag, JobDeadline::start(CALIBRATION_TIMEOUT));
    let tree = GuestTree::empty(log, config, host, cutoff)?;
    calibrate_from(log, config, host, cancel_flag, cutoff, key, tree)
}

/// [`calibrate`] once the empty VMs have their tree, which is removed after them.
fn calibrate_from(
    log: &Logger,
    config: &crate::Config,
    host: &mut HostPreparation,
    cancel_flag: Option<&AtomicBool>,
    cutoff: Cutoff<'_>,
    key: CacheKey,
    tree: GuestTree,
) -> Result<(), RunnerError> {
    let mut run = 0;
    let calibrated = BaselineStore::new(&config.state_dir).calibrate(log, key, || {
        run += 1;
        let log = log.new(slog::o!("calibration" => run));
        let deadline = JobDeadline::start(CALIBRATION_TIMEOUT);
        let vm = Vm {
            config,
            tree: &tree,
            purpose: VmPurpose::Calibration,
        };
        let (output, counted) = vm.boot(&log, host, cancel_flag, deadline, |fc_config| {
            Ok(run_firecracker(&log, fc_config, cancel_flag, deadline)?)
        })?;
        Ok((output, counted.unwrap_or(Err(NoCounters::Nothing))))
    });
    host.leftovers().discard(cutoff, tree);
    calibrated
}

/// What the baseline of `config`'s VMs is cached under.
fn cache_key(config: &crate::Config, host: &mut HostPreparation) -> Result<CacheKey, RunnerError> {
    Ok(CacheKey {
        host: host_identity(host)?,
        shape: VmShape::of(config)?,
    })
}

/// This host, with the digests of this runner and of what it boots every VM from on disk.
pub(crate) fn host_identity(host: &mut HostPreparation) -> Result<HostIdentity, RunnerError> {
    host.counting().host(|| disk_digests(vm_binaries()))
}

/// Finds a binary on disk.
type Find = fn() -> Result<Utf8PathBuf, RunnerError>;

fn vm_binaries() -> Binaries<Find, Find, Find> {
    Binaries {
        init: (crate::init::INIT_BUNDLED, find_init_binary),
        kernel: (crate::kernel::KERNEL_BUNDLED, find_kernel),
        firecracker: (
            crate::firecracker_bin::FIRECRACKER_BUNDLED,
            find_firecracker_binary,
        ),
    }
}

/// Each binary the runner boots every VM from: whether it is bundled, and how to find it on disk.
struct Binaries<I, K, F> {
    init: (bool, I),
    kernel: (bool, K),
    firecracker: (bool, F),
}

/// The digest of each of the `binaries` that is found on disk.
fn disk_digests<I, K, F>(binaries: Binaries<I, K, F>) -> Result<DiskDigests, RunnerError>
where
    I: FnOnce() -> Result<Utf8PathBuf, RunnerError>,
    K: FnOnce() -> Result<Utf8PathBuf, RunnerError>,
    F: FnOnce() -> Result<Utf8PathBuf, RunnerError>,
{
    let Binaries {
        init,
        kernel,
        firecracker,
    } = binaries;
    Ok(DiskDigests {
        init: disk_digest(init)?,
        kernel: disk_digest(kernel)?,
        firecracker: disk_digest(firecracker)?,
    })
}

/// The digest of the binary that `find` finds on disk, or none of one that is `bundled`, which the
/// runner's own digest covers.
fn disk_digest<F>((bundled, find): (bool, F)) -> Result<Option<Sha256>, RunnerError>
where
    F: FnOnce() -> Result<Utf8PathBuf, RunnerError>,
{
    if bundled {
        return Ok(None);
    }
    Ok(Some(file_checksum(find()?.as_std_path())?))
}

impl VmShape {
    /// The shape of the VMs `config` boots.
    pub(crate) fn of(config: &crate::Config) -> Result<Self, RunnerError> {
        let kernel = config
            .kernel
            .as_ref()
            .map(|kernel| file_checksum(kernel.as_std_path()))
            .transpose()?;
        Ok(Self {
            vcpus: config.vcpus,
            memory: config.memory,
            disk: config.disk,
            network: config.network,
            artifacts: !config.artifact_paths.is_empty(),
            kernel_cmdline: config.kernel_cmdline.clone(),
            kernel,
        })
    }
}

/// Execute a single benchmark run in a jailed Firecracker microVM, booted from
/// a new disk built from `tree`, which gets only what is left of `deadline`.
///
/// A run that is to be counted reports its guest's counts less the empty VM's baseline for its
/// shape. A shape with no baseline yet reports none, and is noted for `runner up` to calibrate.
pub fn vm_execute(
    log: &Logger,
    config: &crate::Config,
    tree: &GuestTree,
    host: &mut HostPreparation,
    cancel_flag: Option<&AtomicBool>,
    deadline: JobDeadline,
) -> Result<RunOutput, RunnerError> {
    let vm = Vm {
        config,
        tree,
        purpose: VmPurpose::Benchmark(config.counters),
    };
    let (mut output, counted) = vm.boot(log, host, cancel_flag, deadline, |fc_config| {
        Ok(run_firecracker(log, fc_config, cancel_flag, deadline)?)
    })?;
    if let Some(counted) = counted {
        let (counted, baseline) = with_baseline(log, config, host, counted);
        output.counters = host.counting().report(log, counted, baseline.as_ref());
    }
    Ok(output)
}

/// Run the image once more, in a VM whose init samples its guest, and return the pprof profile that
/// the guest left. The VM is that of a measured run, plus the drives the profile needs, but its
/// guest is never counted and its results are dropped.
///
/// It leaves init's config of a profile in `tree`, which no other VM may then be built from.
pub fn vm_profile(
    log: &Logger,
    config: &crate::Config,
    tree: &GuestTree,
    host: &mut HostPreparation,
    cancel_flag: Option<&AtomicBool>,
    deadline: JobDeadline,
) -> Result<GuestProfile, NoProfile> {
    let vm = Vm {
        config,
        tree,
        purpose: VmPurpose::Profile,
    };
    vm.boot(log, host, cancel_flag, deadline, |fc_config| {
        let drives = fc_config.profile.clone();
        let ran = run_firecracker(log, fc_config, cancel_flag, deadline);
        Ok(match drives {
            Some(drives) => drives.read(
                ran.map(|(output, _counted)| output.exit_code)
                    .map_err(RunnerError::from),
            ),
            None => Err(NoProfile::Nothing),
        })
    })?
}

/// Note the shape of the VMs `config` boots for `runner up` to calibrate, if it has no baseline.
///
/// This is for every sandboxed job, before its run, so that a later one of its shape that asks for
/// its counters seldom goes without, even if this one fails or asks for none. Nothing is opened or
/// logged for it: whatever keeps a baseline from being read is logged as `runner up` calibrates the
/// shape.
pub(crate) fn note_new_shape(config: &crate::Config, host: &mut HostPreparation) {
    let quiet = Logger::root(slog::Discard, slog::o!());
    if let Ok(key) = cache_key(config, host)
        && BaselineStore::new(&config.state_dir)
            .get(&quiet, &key)
            .is_none()
    {
        host.counting().note_uncalibrated(key.shape, Lack::Baseline);
    }
}

/// What a run counted, with the baseline cached for its shape. A shape with none, or whose baseline
/// lacks a count the run holds, is noted for `runner up` to calibrate, unless the host counted
/// nothing, which no baseline would help. No failure here fails the run.
fn with_baseline(
    log: &Logger,
    config: &crate::Config,
    host: &mut HostPreparation,
    counted: Result<GuestCounts, NoCounters>,
) -> (Result<GuestCounts, NoCounters>, Option<GuestCounts>) {
    let Ok(counts) = &counted else {
        return (counted, None);
    };
    if counts.is_empty() {
        return (Err(NoCounters::Nothing), None);
    }
    let key = match cache_key(config, host) {
        Ok(key) => key,
        Err(e) => return (Err(NoCounters::Key(Box::new(e))), None),
    };
    let baseline = BaselineStore::new(&config.state_dir).get(log, &key);
    let lack = match &baseline {
        None => Some(Lack::Baseline),
        Some(baseline) => baseline
            .lacked_of(counts)
            .map(|(event, ring)| Lack::Count { event, ring }),
    };
    if let Some(lack) = lack {
        host.counting().note_uncalibrated(key.shape, lack);
    }
    (counted, baseline)
}

/// A VM to boot from `tree`.
struct Vm<'a> {
    config: &'a crate::Config,
    tree: &'a GuestTree,
    purpose: VmPurpose,
}

impl Vm<'_> {
    /// Builds the VM's jail and everything it boots from, then boots it with `run`.
    fn boot<R, T>(
        &self,
        log: &Logger,
        host: &mut HostPreparation,
        cancel_flag: Option<&AtomicBool>,
        deadline: JobDeadline,
        run: R,
    ) -> Result<T, RunnerError>
    where
        R: FnOnce(FirecrackerJobConfig) -> Result<T, RunnerError>,
    {
        let Self {
            config,
            tree: _,
            purpose,
        } = *self;
        match purpose {
            VmPurpose::Benchmark(_) => info!(log, "Executing benchmark run";
                "image" => bencher_logger::capped(&config.oci_image),
                "kernel" => config.kernel.as_ref().map_or("(system)", |p| p.as_str()),
                "vcpus" => u32::from(config.vcpus),
                "memory_mib" => config.memory.to_mib(),
                "timeout_secs" => config.timeout_secs,
            ),
            VmPurpose::Profile => info!(log, "Executing a run to profile its guest";
                "image" => bencher_logger::capped(&config.oci_image),
                "vcpus" => u32::from(config.vcpus),
                "memory_mib" => config.memory.to_mib(),
            ),
            VmPurpose::Calibration => info!(log, "Booting an empty VM to calibrate the counters";
                "vcpus" => u32::from(config.vcpus),
                "memory_mib" => config.memory.to_mib(),
            ),
        }

        let state_dir = prepare_state_dir(log, config, host)?;
        refuse_cancelled(cancel_flag)?;

        // Every job, not once per process, so a teardown this runner could not
        // finish is retried.
        state_dir.sweep(log)?;
        refuse_cancelled(cancel_flag)?;

        self.boot_in(
            log,
            &state_dir,
            host.leftovers(),
            cancel_flag,
            deadline,
            run,
        )
    }

    /// [`Self::boot`] once the state directory is ready for a jail.
    fn boot_in<R, T>(
        &self,
        log: &Logger,
        state_dir: &StateDir,
        leftovers: &mut Leftovers,
        cancel_flag: Option<&AtomicBool>,
        deadline: JobDeadline,
        run: R,
    ) -> Result<T, RunnerError>
    where
        R: FnOnce(FirecrackerJobConfig) -> Result<T, RunnerError>,
    {
        let Self {
            config,
            tree,
            purpose,
        } = *self;
        let cutoff = Cutoff::sandboxed(cancel_flag, deadline);
        // By now the image is there too.
        let (with_image, needed) = (state_dir.clone(), disk_size(config.disk));
        leftovers.run_bare_until(cutoff, "the disk was built", move |_| {
            Ok(with_image.require_space(needed)?)
        })?;

        // Rebuilt per job rather than once per daemon lifetime: the handle lives
        // on a tmpfs and is operator visible, so it has to be self-healing.
        let netns = netns::ensure(log)?;

        // Minted before any artifact exists, because the jail root is a function of
        // the VM id and the artifacts are built inside it.
        let vm_id = VmId::new();
        let jail_dir = Arc::new(JailDir::create(log, state_dir, &vm_id)?);
        let jail = JailPaths::new(jail_dir.root());
        info!(log, "Jail built"; "jail_root" => jail.root().as_str());

        // The tree, with the staged binaries beside it, the jail, with the kernel
        // and both drives in it, and the blobs the pull wrote.
        let written: Vec<Utf8PathBuf> = [
            Some(tree.source.work_dir().path()),
            Some(jail_dir.root()),
            tree.source.store_dir(),
        ]
        .into_iter()
        .flatten()
        .map(Utf8Path::to_owned)
        .collect();
        let build_in = Arc::clone(&jail_dir);
        build_flush_boot(
            leftovers,
            cutoff,
            jail_dir,
            |leftovers| {
                // Everything Firecracker reads has to be inside the chroot, so the
                // kernel lands in the jail root whatever its source.
                let kernel_dest = jail.kernel().host().as_path();
                if let Some(kernel) = &config.kernel {
                    copy_file(log, kernel, kernel_dest)?;
                } else if crate::kernel::KERNEL_BUNDLED {
                    crate::kernel::write_kernel_to_file(kernel_dest)?;
                    info!(log, "Extracted the bundled kernel"; "path" => kernel_dest.as_str());
                } else {
                    copy_file(log, &find_kernel()?, kernel_dest)?;
                }

                // Step 6: Create the ext4 rootfs directly in the jail root
                let rootfs_dest = jail.rootfs().host().as_path();
                info!(log, "Creating the ext4 rootfs";
                    "path" => rootfs_dest.as_str(),
                    "disk_mib" => config.disk.to_mib(),
                );
                let profile = match purpose {
                    VmPurpose::Benchmark(_) | VmPurpose::Calibration => None,
                    VmPurpose::Profile => Some(deadline),
                };
                create_rootfs(
                    leftovers,
                    cutoff,
                    tree,
                    build_in,
                    config.disk.to_mib(),
                    profile,
                )?;

                // The jailer does not chown what the runner placed in the chroot:
                // the rootfs is written by Firecracker so it is given away, while
                // the kernel is only read so it stays root-owned.
                chroot::chown_to_jail(rootfs_dest, config.jail_user)?;
                chroot::grant_jail_read(kernel_dest)?;

                // Step 7: Build the Firecracker config
                self.build_firecracker_config(log, vm_id, state_dir, jail, netns)
            },
            |leftovers| crate::flush::flush_until(log, written, cutoff, leftovers),
            // Step 8: Run the microVM
            |fc_config| {
                refuse_cancelled(cancel_flag)?;
                run(fc_config)
            },
        )
    }

    /// Build the Firecracker job config: stage the binaries, make the results
    /// drive, and convert types.
    fn build_firecracker_config(
        &self,
        log: &Logger,
        vm_id: VmId,
        state_dir: &StateDir,
        jail: JailPaths,
        netns: Utf8PathBuf,
    ) -> Result<FirecrackerJobConfig, RunnerError> {
        let Self {
            config,
            tree,
            purpose,
        } = *self;
        let work_dir = tree.source.work_dir().path();
        // Staged outside the jail under a fixed name: the jailer copies
        // `--exec-file` in itself, rejects a hardlinked one, and derives the chroot
        // layout from its base name.
        let firecracker_bin = free_path(work_dir, state::EXEC_FILE_NAME)?;
        if crate::firecracker_bin::FIRECRACKER_BUNDLED {
            crate::firecracker_bin::write_firecracker_to_file(&firecracker_bin)?;
            info!(log, "Extracted the bundled firecracker"; "path" => firecracker_bin.as_str());
        } else {
            copy_binary(log, &find_firecracker_binary()?, &firecracker_bin)?;
        }

        // The jailer runs outside the chroot and is never copied into it, so it
        // can be used wherever it is found.
        let jailer_bin = if crate::jailer_bin::JAILER_BUNDLED {
            let jailer_dest = free_path(work_dir, "jailer")?;
            crate::jailer_bin::write_jailer_to_file(&jailer_dest)?;
            info!(log, "Extracted the bundled jailer"; "path" => jailer_dest.as_str());
            jailer_dest
        } else {
            find_jailer_binary()?
        };

        info!(log, "Launching the jailed Firecracker microVM");
        let vcpus = u8::try_from(u32::from(config.vcpus)).map_err(|_err| {
            crate::error::ConfigError::OutOfRange {
                name: "vCPU count",
                value: config.vcpus.to_string(),
                range: "0-255",
            }
        })?;
        #[expect(
            clippy::cast_possible_truncation,
            reason = "Practical memory fits in u32 MiB for Firecracker"
        )]
        let memory_mib = config.memory.to_mib() as u32;

        // Like the rootfs, and before any guest code runs, so the host holds the
        // drive it made.
        let results = ResultsDrive::create(
            jail.results().host().as_path(),
            config.jail_user,
            config.max_output_size,
        )?;
        let profile = match purpose {
            VmPurpose::Benchmark(_) | VmPurpose::Calibration => None,
            VmPurpose::Profile => Some(ProfileDrives::create(
                &jail,
                config.jail_user,
                &find_profiler()?,
            )?),
        };
        let artifacts = if config.artifact_paths.is_empty() || profile.is_some() {
            None
        } else {
            Some(ArtifactsDrive::create(
                jail.artifacts().host().as_path(),
                config.jail_user,
                u64::from(config.disk),
                config.artifact_paths.clone(),
            )?)
        };

        Ok(FirecrackerJobConfig {
            purpose,
            firecracker_bin,
            jailer_bin,
            vm_id,
            jail,
            jail_user: config.jail_user,
            chroot_base_dir: state_dir.chroot_base(),
            netns,
            vcpus,
            memory_mib,
            boot_args: config.kernel_cmdline.clone(),
            cpu_layout: config.cpu_layout.clone(),
            log_level: config.sandbox_log_level,
            max_file_count: config.max_file_count,
            max_content_size: config.max_content_size,
            results,
            artifacts,
            profile,
        })
    }
}

/// Builds the files a VM boots from, flushes them to disk, and only then
/// boots it, so no writeback of them runs while the benchmark does. Then the
/// VM's jail goes, however far it came. Each step is a parameter, so a test can
/// stand in for each.
fn build_flush_boot<J, C, B, F, R, T>(
    leftovers: &mut Leftovers,
    cutoff: Cutoff<'_>,
    jail: J,
    build: B,
    flush: F,
    boot: R,
) -> Result<T, RunnerError>
where
    J: Send + 'static,
    B: FnOnce(&mut Leftovers) -> Result<C, RunnerError>,
    F: FnOnce(&mut Leftovers) -> Result<(), RunnerError>,
    R: FnOnce(C) -> Result<T, RunnerError>,
{
    let ran = build(leftovers).and_then(|files| {
        flush(leftovers)?;
        boot(files)
    });
    leftovers.discard(cutoff, jail);
    ran
}

/// Builds a VM's disk in its `jail` from `tree`, and with a `profile` deadline that of the VM that
/// takes a profile until then.
///
/// All of it is work on the disk, which can hold a write for seconds, so none of it is done on the
/// thread that ends at the cutoff. The step holds a share of both directories that it writes into.
fn create_rootfs(
    leftovers: &mut Leftovers,
    cutoff: Cutoff<'_>,
    tree: &GuestTree,
    jail: Arc<JailDir>,
    size_mib: u64,
    profile: Option<JobDeadline>,
) -> Result<(), RunnerError> {
    let work_dir = tree.source.work_dir().clone();
    let tree = tree.rootfs.clone();
    leftovers.run_until(cutoff, "the disk was built", move |should_stop| {
        let _work_dir = work_dir;
        if let Some(deadline) = profile {
            write_profile_settings(&Rootfs::open(tree.as_std_path())?, deadline)?;
        }
        Ok(bencher_rootfs::create_ext4_with_size(
            &tree,
            JailPaths::new(jail.root()).rootfs().host().as_path(),
            size_mib,
            &|| should_stop.load(Ordering::SeqCst),
        )?)
    })
}

/// Makes room in the state directory for the guest's disk: what earlier Jobs and
/// calibrations left there takes some of it. The jails are swept again before
/// each disk is built.
///
/// A busy disk can hold a removal or a sync for seconds, so none of them is done
/// on the thread that ends at the cutoff.
fn make_room(
    log: &Logger,
    state_dir: &StateDir,
    disk: Disk,
    leftovers: &mut Leftovers,
    cutoff: Cutoff<'_>,
) -> Result<(), RunnerError> {
    let (log, state_dir, needed) = (log.clone(), state_dir.clone(), disk_size(disk));
    leftovers.run_bare_until(cutoff, "the state directory had room", move |_| {
        state_dir.sweep(&log)?;
        state_dir.sweep_work(&log)?;
        Ok(state_dir.require_space(needed)?)
    })
}

fn prepare_state_dir(
    log: &Logger,
    config: &crate::Config,
    host: &mut HostPreparation,
) -> Result<StateDir, RunnerError> {
    let state_dir = StateDir::new(config.state_dir.clone())?;
    host.ensure(log, state_dir.path(), config.jail_user)?;
    state_dir.refuse_unusable_mount()?;
    Ok(state_dir)
}

/// The path of `name` in `dir`, with the file of an earlier run removed: ext4 writes a file that
/// replaces the contents of another out as it is closed, which a busy disk holds for seconds.
fn free_path(dir: &Utf8Path, name: &str) -> Result<Utf8PathBuf, RunnerError> {
    let path = dir.join(name);
    match std::fs::remove_file(&path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e.into()),
        Ok(()) | Err(_) => Ok(path),
    }
}

fn copy_file(log: &Logger, src: &Utf8Path, dest: &Utf8Path) -> Result<(), RunnerError> {
    std::fs::copy(src, dest).map_err(|e| crate::error::ConfigError::CopyFile {
        src: src.to_owned(),
        dest: dest.to_owned(),
        source: e,
    })?;
    info!(log, "Copied"; "src" => src.as_str(), "dest" => dest.as_str());
    Ok(())
}

/// Forces mode 0755, because `fs::copy` carries over whatever mode the host
/// gave the source.
fn copy_binary(log: &Logger, src: &Utf8Path, dest: &Utf8Path) -> Result<(), RunnerError> {
    use std::os::unix::fs::PermissionsExt as _;

    copy_file(log, src, dest)?;
    let chmod = |source| crate::error::ConfigError::ChmodBinary {
        path: dest.to_owned(),
        source,
    };
    let mut perms = std::fs::metadata(dest).map_err(chmod)?.permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(dest, perms).map_err(chmod)?;
    Ok(())
}

/// Where in the VM's disk `bencher-init` reads its config.
const INIT_CONFIG: &str = "etc/bencher/config.json";

/// The most links that the guest's kernel follows on the way to a file.
const MAX_SYMLINKS: u32 = 40;

/// Write the init config for the VM.
///
/// This creates `/etc/bencher/config.json` which is read by `bencher-init`,
/// and so follows the image's links on the way as the guest will.
fn write_init_config(
    rootfs: &Rootfs,
    command: &[String],
    workdir: &str,
    env: &[(String, String)],
    file_paths: Option<&[Utf8PathBuf]>,
    artifact_paths: &[Utf8PathBuf],
    max_output_size: usize,
) -> Result<(), RunnerError> {
    // Build the config JSON
    let config = serde_json::json!({
        "command": command,
        "workdir": workdir,
        "env": env,
        "file_paths": file_paths,
        "artifact_paths": artifact_paths,
        "max_output_size": max_output_size,
    });

    let config_str =
        serde_json::to_string_pretty(&config).map_err(crate::error::ConfigError::Serialize)?;
    rootfs
        .create_file(Path::new(INIT_CONFIG), 0o644)?
        .write_all(config_str.as_bytes())?;

    Ok(())
}

/// Tells init to take a profile until `deadline`.
///
/// A profile VM has no artifacts, since the profile is on their drive.
fn write_profile_settings(rootfs: &Rootfs, deadline: JobDeadline) -> Result<(), RunnerError> {
    let written = std::fs::read(rootfs.resolve(Path::new(INIT_CONFIG), MAX_SYMLINKS)?)?;
    let mut settings: serde_json::Map<String, serde_json::Value> =
        serde_json::from_slice(&written).map_err(crate::error::ConfigError::Serialize)?;
    let ends = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .saturating_add(deadline.remaining());
    settings.insert("artifact_paths".to_owned(), serde_json::json!([]));
    settings.insert(
        "profile".to_owned(),
        serde_json::json!({ "deadline": u64::try_from(ends.as_millis()).unwrap_or(u64::MAX) }),
    );
    let settings =
        serde_json::to_string_pretty(&settings).map_err(crate::error::ConfigError::Serialize)?;
    rootfs
        .create_file(Path::new(INIT_CONFIG), 0o644)?
        .write_all(settings.as_bytes())?;
    Ok(())
}

/// Install the bencher-init binary into the rootfs at /init.
///
/// Uses the bundled init binary if available, otherwise falls back to searching on disk.
fn install_init_binary(rootfs: &Rootfs) -> Result<(), RunnerError> {
    use crate::init;

    let create = || rootfs.create_file(Path::new("init"), 0o755);

    if init::INIT_BUNDLED {
        // Use the bundled init binary
        create()?.write_all(init::init_bytes())?;
    } else {
        // Fall back to searching for the binary on disk
        let init_binary = find_init_binary()?;
        let mut init = create()?;
        File::open(&init_binary)
            .and_then(|mut binary| io::copy(&mut binary, &mut init))
            .map_err(|e| crate::error::ConfigError::CopyInit {
                src: init_binary,
                source: e,
            })?;
    }

    Ok(())
}

/// Beside the runner first, so a self-contained install finds its own copy
/// before the host's.
fn binary_candidates(name: &str) -> impl Iterator<Item = Utf8PathBuf> {
    [
        std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(|dir| dir.join(name)))
            .and_then(|path| Utf8PathBuf::try_from(path).ok()),
        Some(Utf8PathBuf::from(format!("/usr/local/bin/{name}"))),
        Some(Utf8PathBuf::from(format!("/usr/bin/{name}"))),
    ]
    .into_iter()
    .flatten()
}

/// A candidate that cannot be stat'ed is passed over, since the search is a
/// list of guesses and only finding nothing is worth reporting.
fn find_binary(name: &str, hint: &str) -> Result<Utf8PathBuf, RunnerError> {
    binary_candidates(name)
        .find(|candidate| candidate.exists())
        .ok_or_else(|| {
            crate::error::ConfigError::BinaryNotFound {
                name: name.to_owned(),
                hint: hint.to_owned(),
            }
            .into()
        })
}

const FIRECRACKER_RELEASES: &str =
    "Install from: https://github.com/firecracker-microvm/firecracker/releases";

/// Find the bencher-init binary on disk (fallback when not bundled).
fn find_init_binary() -> Result<Utf8PathBuf, RunnerError> {
    find_binary("bencher-init", "Build with: cargo build -p bencher_init")
}

/// The helper that names a profile's addresses: the bundled one, or one found on disk.
fn find_profiler() -> Result<Cow<'static, [u8]>, RunnerError> {
    if crate::profiler::PROFILER_BUNDLED {
        return Ok(Cow::Borrowed(crate::profiler::profiler_bytes()));
    }
    let path = find_binary(
        "bencher-profiler",
        "Build with: cargo build -p bencher_profiler",
    )?;
    Ok(Cow::Owned(std::fs::read(path)?))
}

/// Find the Firecracker binary on the system.
fn find_firecracker_binary() -> Result<Utf8PathBuf, RunnerError> {
    find_binary("firecracker", FIRECRACKER_RELEASES)
}

fn find_jailer_binary() -> Result<Utf8PathBuf, RunnerError> {
    find_binary("jailer", FIRECRACKER_RELEASES)
}

/// Find the kernel image on the system.
fn find_kernel() -> Result<Utf8PathBuf, RunnerError> {
    let candidates = [
        // Bencher's shared location
        "/usr/local/share/bencher/vmlinux",
        // Next to the current executable
    ];

    for candidate in candidates {
        if Utf8Path::new(candidate).exists() {
            return Ok(Utf8PathBuf::from(candidate));
        }
    }

    // Try next to the current executable
    if let Ok(exe) = std::env::current_exe()
        && let Some(parent) = exe.parent()
    {
        let kernel = parent.join("vmlinux");
        if kernel.exists()
            && let Some(path) = kernel.to_str()
        {
            return Ok(Utf8PathBuf::from(path));
        }
    }

    Err(crate::error::ConfigError::BinaryNotFound {
        name: "vmlinux".to_owned(),
        hint: "Place at /usr/local/share/bencher/vmlinux".to_owned(),
    }
    .into())
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::sync::mpsc;
    use std::time::Duration;

    use nix::sys::stat::Mode;
    use nix::unistd::mkfifo;

    use super::*;
    use crate::error::ExecutionError;
    use crate::run::tests::{cut_held_unpacking, local_image, pulled};
    use crate::work_dir::PREFIX;

    fn powered_off() -> RunOutput {
        RunOutput {
            exit_code: 0,
            stdout: String::new(),
            stderr: String::new(),
            output_files: None,
            duration: Duration::ZERO,
            artifacts: Vec::new(),
            counters: None,
        }
    }

    // Kills a profile VM with no deadline for its profile, or with artifacts, and a config of a
    // measured VM that says anything of a profile.
    #[test]
    fn only_a_profile_vms_config_asks_for_a_profile() {
        let dir = tempfile::tempdir().unwrap();
        let rootfs = Rootfs::open(dir.path()).unwrap();
        let artifacts = [Utf8PathBuf::from("/out.bin")];
        let command = ["/bin/bench".to_owned()];
        write_init_config(&rootfs, &command, "/work", &[], None, &artifacts, 1024).unwrap();
        let config = || std::fs::read_to_string(dir.path().join(INIT_CONFIG)).unwrap();
        let measured = config();
        assert_eq!(
            measured,
            r#"{
  "artifact_paths": [
    "/out.bin"
  ],
  "command": [
    "/bin/bench"
  ],
  "env": [],
  "file_paths": null,
  "max_output_size": 1024,
  "workdir": "/work"
}"#
        );
        let deadline = JobDeadline::start(Duration::from_secs(60));

        write_profile_settings(&rootfs, deadline).unwrap();

        let mut profiled: serde_json::Value = serde_json::from_str(&config()).unwrap();
        let ends = profiled["profile"]["deadline"].take().as_u64().unwrap();
        let now = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap();
        let left = Duration::from_millis(ends).checked_sub(now).unwrap();
        assert!(left > Duration::from_secs(50) && left <= Duration::from_secs(60));
        let mut expected: serde_json::Value = serde_json::from_str(&measured).unwrap();
        expected["artifact_paths"] = serde_json::json!([]);
        expected["profile"] = serde_json::json!({ "deadline": null });
        assert_eq!(profiled, expected);
    }

    // Kills a write of init's config on the thread that has to end at the cutoff, whether before the
    // disk is built or once that is cut, and a removal of the tree or the jail beside it: the disk can
    // hold each write for seconds. A FIFO that nothing reads holds one here.
    #[test]
    fn a_profiles_disk_held_in_any_write_ends_at_the_cutoff() {
        for holds_config in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let log = crate::log::discard();
            let state_dir =
                StateDir::new(Utf8PathBuf::try_from(dir.path().join("state")).unwrap()).unwrap();
            state_dir.create().unwrap();
            let jail = Arc::new(JailDir::create(&log, &state_dir, &VmId::new()).unwrap());
            let jail_root = jail.root().to_owned();
            let work_dir = WorkDir::create_in(&log, dir.path()).unwrap();
            let rootfs = work_dir.path().join("rootfs");
            std::fs::create_dir(&rootfs).unwrap();
            let in_tree = Rootfs::open(rootfs.as_std_path()).unwrap();
            write_init_config(&in_tree, &[], "/", &[], None, &[], 1024).unwrap();
            let config = rootfs.join(INIT_CONFIG);
            let held = if holds_config {
                std::fs::remove_file(&config).unwrap();
                config.clone()
            } else {
                JailPaths::new(&jail_root)
                    .rootfs()
                    .host()
                    .as_path()
                    .to_owned()
            };
            mkfifo(held.as_std_path(), Mode::S_IRWXU).unwrap();
            let tree = GuestTree {
                source: TreeSource::Empty(work_dir),
                rootfs: rootfs.clone(),
            };
            let (sender, ended) = mpsc::sync_channel(1);

            std::thread::spawn(move || {
                let soon = JobDeadline::start(Duration::from_millis(200));
                // Its drop waits for the write, which never ends.
                let mut leftovers = Leftovers::default();
                let cutoff = Cutoff::sandboxed(None, soon);
                let built = create_rootfs(&mut leftovers, cutoff, &tree, jail, 64, Some(soon));
                drop(tree);
                sender.send((built, leftovers.hold_files())).unwrap();
            });

            let (built, is_waited_for) = ended
                .recv_timeout(Duration::from_secs(10))
                .unwrap_or_else(|_| panic!("the write of {held} held the run"));
            assert_eq!(
                built.unwrap_err().to_string(),
                "Firecracker error: Timeout: the timeout ran out before the disk was built (timeout 200ms)"
            );
            assert!(is_waited_for, "an exit leaves the files for good");
            assert!(rootfs.is_dir(), "the tree went beside the write");
            assert!(jail_root.is_dir(), "the jail went beside the write");
            if !holds_config {
                let config = std::fs::read_to_string(config).unwrap();
                assert!(
                    config.contains("\"profile\""),
                    "written after the cutoff: {config}"
                );
            }
        }
    }

    // Kills a sweep of the state directory, or a check of its room, on the thread that has to end at
    // the cutoff, before the pull and before each disk: a busy disk can hold either for seconds.
    #[test]
    fn a_state_directory_is_swept_and_checked_only_until_the_cutoff() {
        let dir = tempfile::tempdir().unwrap();
        let root = Utf8PathBuf::try_from(dir.path().join("state")).unwrap();
        let state_dir = StateDir::new(root).unwrap();
        state_dir.create().unwrap();
        let stale = state_dir.work().join(format!("{PREFIX}stale"));
        std::fs::create_dir(&stale).unwrap();
        let log = crate::log::discard();
        // It has no kernel, so a boot that goes past the check of the room fails in another way.
        let config = crate::Config::with_kernel("image", "/nonexistent/vmlinux".into());
        let tree = GuestTree {
            source: TreeSource::Empty(WorkDir::create_in(&log, dir.path()).unwrap()),
            rootfs: Utf8PathBuf::from("/nonexistent"),
        };
        let vm = Vm {
            config: &config,
            tree: &tree,
            purpose: VmPurpose::Calibration,
        };
        let over = JobDeadline::start(Duration::ZERO);
        let mut leftovers = Leftovers::default();

        let swept = make_room(
            &log,
            &state_dir,
            config.disk,
            &mut leftovers,
            Cutoff::sandboxed(None, over),
        );
        let booted = vm.boot_in(&log, &state_dir, &mut leftovers, None, over, |_| Ok(()));

        for (ended, before) in [
            (swept, "the state directory had room"),
            (booted, "the disk was built"),
        ] {
            assert_eq!(
                ended.unwrap_err().to_string(),
                format!(
                    "Firecracker error: Timeout: the timeout ran out before {before} (timeout 0ns)"
                )
            );
        }
        assert!(stale.is_dir(), "swept after the cutoff");
    }

    // Kills a run that writes over the file of the one before it, and one that has to have such a file.
    #[test]
    fn a_later_run_stages_its_files_anew() {
        let dir = tempfile::tempdir().unwrap();
        let dir = Utf8Path::from_path(dir.path()).unwrap();
        for _run in 0..2 {
            let path = free_path(dir, "jailer").unwrap();
            assert!(!path.exists());
            std::fs::write(&path, "").unwrap();
        }
    }

    // Kills an unpacking on the thread that has to end at the cutoff, and one whose tree is removed while
    // it still writes into it.
    #[test]
    fn an_unpacking_that_the_disk_holds_ends_at_the_cutoff_and_leaves_nothing() {
        let error = cut_held_unpacking(|config, image, host, deadline| {
            let cutoff = Cutoff::sandboxed(None, deadline);
            GuestTree::of(
                &crate::log::discard(),
                config,
                host.leftovers(),
                image,
                cutoff,
            )
            .map(drop)
        });

        assert_eq!(
            error.to_string(),
            "Firecracker error: Timeout: the timeout ran out before the image was unpacked (timeout 200ms)"
        );
    }

    // Kills a cut preparation that holds its runner until all that it unpacked is removed.
    #[test]
    fn an_image_cut_as_it_is_unpacked_does_not_wait_to_be_gone() {
        let dir = tempfile::tempdir().unwrap();
        let config = local_image(dir.path());
        let over = JobDeadline::start(Duration::ZERO);
        let log = crate::log::discard();
        let image = pulled(&config, dir.path());
        let mut leftovers = Leftovers::default();
        let gate = leftovers.gate();
        let held = gate.lock();

        let tree = GuestTree::of(
            &log,
            &config,
            &mut leftovers,
            image,
            Cutoff::sandboxed(None, over),
        );

        assert!(tree.is_err());
        assert!(!leftovers.are_gone());
        drop(held);
    }

    // Kills a cut run that waits until its jail is removed, and a jail that stays.
    #[test]
    fn a_cut_run_does_not_wait_for_its_jail_to_be_gone() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_owned();
        let mut leftovers = Leftovers::default();
        let gate = leftovers.gate();
        let held = gate.lock();
        let over = Cutoff::sandboxed(None, JobDeadline::start(Duration::ZERO));

        build_flush_boot(
            &mut leftovers,
            over,
            dir,
            |_| Err::<(), _>(over.error("the disk was built").unwrap()),
            |_| Ok(()),
            |()| Ok(()),
        )
        .unwrap_err();

        assert!(!leftovers.are_gone());
        drop(held);
        assert!(leftovers.settle(|| false));
        assert!(!path.exists());
    }

    // Kills a profile's disk that panics for a time that never ends, which fails a run whose
    // iterations have all passed.
    #[test]
    fn a_job_without_an_end_still_has_a_profile_vm() {
        let dir = tempfile::tempdir().unwrap();
        let rootfs = Rootfs::open(dir.path()).unwrap();
        write_init_config(&rootfs, &[], "/", &[], None, &[], 1024).unwrap();

        write_profile_settings(&rootfs, JobDeadline::start(Duration::from_secs(u64::MAX))).unwrap();

        let config = std::fs::read(dir.path().join(INIT_CONFIG)).unwrap();
        let config: serde_json::Value = serde_json::from_slice(&config).unwrap();
        let ends = config["profile"]["deadline"].as_u64();
        let year = 365 * 24 * 60 * 60 * 1000;
        assert!(ends.unwrap() > 1000 * year, "{ends:?}");
    }

    // Kills a run that asks for a baseline on a host whose PMU counts nothing, which no baseline
    // helps, one that asks for none where a count needs it, one that leaves a baseline without a
    // count it holds as it is, which never reports that count, and one that asks again for a whole
    // baseline.
    #[test]
    fn only_a_run_whose_counts_lack_a_baseline_asks_for_one() {
        use bencher_json::runner::{CounterEvent, CounterRing};

        use crate::counter::tests::{digested, empty_vm, required};

        let dir = tempfile::tempdir().unwrap();
        let state_dir = Utf8PathBuf::try_from(dir.path().to_path_buf()).unwrap();
        let config = crate::Config::new("image").with_state_dir(state_dir);
        let shape = VmShape::of(&config).unwrap();
        let log = crate::log::discard();
        let mut more = required(500);
        more.extend([((CounterEvent::Branches, CounterRing::User), 1)]);
        let run = |counted| {
            let mut host = HostPreparation::new();
            digested(host.counting());
            let (_, baseline) = with_baseline(&log, &config, &mut host, counted);
            (baseline, host.counting().next_uncalibrated())
        };

        assert_eq!(run(Ok(GuestCounts::default())), (None, None));
        assert_eq!(run(Err(NoCounters::Uncalibrated)), (None, None));
        assert_eq!(
            run(Ok(required(500))),
            (None, Some((shape.clone(), Lack::Baseline)))
        );

        let mut host = HostPreparation::new();
        let key = CacheKey {
            host: digested(host.counting()),
            shape: shape.clone(),
        };
        BaselineStore::new(&config.state_dir)
            .calibrate(&log, key, || Ok(empty_vm()))
            .unwrap();
        let baseline = Some(required(100));
        assert_eq!(run(Ok(required(500))), (baseline.clone(), None));
        let lack = Lack::Count {
            event: CounterEvent::Branches,
            ring: CounterRing::User,
        };
        assert_eq!(run(Ok(more)), (baseline, Some((shape, lack))));
    }

    // Kills a note that is taken for a shape that has its baseline, and one that is taken again
    // after every job, which boots empty VMs for good for a shape that never calibrates.
    #[test]
    fn a_new_shape_is_noted_until_it_has_a_baseline_or_no_try_left() {
        use crate::counter::tests::{digested, empty_vm};

        let dir = tempfile::tempdir().unwrap();
        let state_dir = Utf8PathBuf::try_from(dir.path().to_path_buf()).unwrap();
        let config = crate::Config::new("image").with_state_dir(state_dir);
        let shape = VmShape::of(&config).unwrap();
        let mut host = HostPreparation::new();
        let identity = digested(host.counting());
        let noted = |host: &mut HostPreparation| {
            note_new_shape(&config, host);
            host.counting().next_uncalibrated()
        };

        let lack = Some((shape.clone(), Lack::Baseline));
        assert_eq!(noted(&mut host), lack);
        assert_eq!(noted(&mut host), lack, "1 more try");
        assert_eq!(noted(&mut host), None);

        let mut host = HostPreparation::new();
        digested(host.counting());
        let key = CacheKey {
            host: identity,
            shape,
        };
        BaselineStore::new(&config.state_dir)
            .calibrate(&crate::log::discard(), key, || Ok(empty_vm()))
            .unwrap();
        assert_eq!(noted(&mut host), None, "the baseline is cached");
    }

    // Kills a run that notes a missing baseline as a missing count, whose first failed calibration
    // is then its last, and one that notes a missing count as a missing baseline, which boots the
    // empty VMs of 2 calibrations for it.
    #[test]
    fn a_shape_with_no_baseline_is_noted_twice_and_one_that_lacks_a_count_once() {
        use bencher_json::runner::{CounterEvent, CounterRing};

        use crate::counter::tests::{digested, empty_vm, required};

        let log = crate::log::discard();
        let mut more = required(500);
        more.extend([((CounterEvent::Branches, CounterRing::User), 1)]);
        for (calibrated, tries) in [(false, 2), (true, 1)] {
            let dir = tempfile::tempdir().unwrap();
            let state_dir = Utf8PathBuf::try_from(dir.path().to_path_buf()).unwrap();
            let config = crate::Config::new("image").with_state_dir(state_dir);
            let mut host = HostPreparation::new();
            let identity = digested(host.counting());
            if calibrated {
                let key = CacheKey {
                    host: identity,
                    shape: VmShape::of(&config).unwrap(),
                };
                BaselineStore::new(&config.state_dir)
                    .calibrate(&log, key, || Ok(empty_vm()))
                    .unwrap();
            }

            let noted = (0..5)
                .filter(|_run| {
                    drop(with_baseline(&log, &config, &mut host, Ok(more.clone())));
                    host.counting().next_uncalibrated().is_some()
                })
                .count();

            assert_eq!(noted, tries, "calibrated: {calibrated}");
        }
    }

    // Kills a key that hashes a bundled binary again, one that misses a binary found on disk or
    // puts it in the part of another, and one that names it by anything but its bytes.
    #[test]
    fn each_binary_on_disk_has_a_digest_in_its_own_part_of_the_key() {
        let dir = tempfile::tempdir().unwrap();
        let find = |name: &'static str| {
            let path = Utf8PathBuf::try_from(dir.path().join(name)).unwrap();
            std::fs::write(&path, name).unwrap();
            move || Ok(path)
        };
        let digest = |name: &str| Some(Sha256::compute(name.as_bytes()));

        for bundled in [false, true] {
            let digests = disk_digests(Binaries {
                init: (bundled, find("init")),
                kernel: (bundled, find("kernel")),
                firecracker: (bundled, find("firecracker")),
            })
            .unwrap();

            let expected = if bundled {
                DiskDigests::default()
            } else {
                DiskDigests {
                    init: digest("init"),
                    kernel: digest("kernel"),
                    firecracker: digest("firecracker"),
                }
            };
            assert_eq!(digests, expected, "bundled: {bundled}");
        }
    }

    // Kills a part of the key that is filled from another binary, or from none since it always reads
    // as bundled, either of which keeps an old baseline once its own binary changes.
    #[test]
    fn each_part_of_the_key_looks_for_its_own_binary() {
        /// The name of the binary `find` looks for, whether or not this host has it.
        fn looked_for(find: Find) -> String {
            match find() {
                Ok(path) => path.file_name().unwrap().to_owned(),
                Err(RunnerError::Config(crate::error::ConfigError::BinaryNotFound {
                    name,
                    ..
                })) => name,
                Err(e) => panic!("{e}"),
            }
        }
        let Binaries {
            init,
            kernel,
            firecracker,
        } = vm_binaries();

        assert_eq!(
            [init, kernel, firecracker].map(|(bundled, find)| (bundled, looked_for(find))),
            [
                (crate::init::INIT_BUNDLED, "bencher-init".to_owned()),
                (crate::kernel::KERNEL_BUNDLED, "vmlinux".to_owned()),
                (
                    crate::firecracker_bin::FIRECRACKER_BUNDLED,
                    "firecracker".to_owned()
                ),
            ]
        );
    }

    // Kills a shape that leaves out what the VM is made of, so 2 different VMs share a baseline.
    #[test]
    fn each_part_of_a_vm_is_in_its_shape() {
        let base = || crate::Config::new("image");
        let shape = |config: &crate::Config| VmShape::of(config).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let kernel = Utf8PathBuf::try_from(dir.path().join("vmlinux")).unwrap();
        std::fs::write(&kernel, "a kernel").unwrap();

        for (part, config) in [
            ("vcpus", base().with_vcpus(3.try_into().unwrap())),
            (
                "memory",
                base().with_memory(bencher_json::Memory::from_mib(3 * 1024).unwrap()),
            ),
            ("disk", base().with_disk(Disk::from_mib(3 * 1024).unwrap())),
            ("network", base().with_network(true)),
            (
                "artifacts",
                base().with_artifact_paths(vec![Utf8PathBuf::from("/out")]),
            ),
            (
                "kernel command line",
                base().with_kernel_cmdline("console=ttyS1"),
            ),
            ("kernel", crate::Config::with_kernel("image", kernel)),
        ] {
            assert_ne!(shape(&config), shape(&base()), "{part}");
        }
        assert_eq!(
            shape(&crate::Config::new("another image")),
            shape(&base()),
            "the image is no part of an empty VM"
        );
    }

    #[test]
    fn the_flush_runs_after_the_disk_is_built_and_before_the_vm_boots() {
        // Kills a flush that is skipped or runs once the VM is up, which leaves
        // the writeback of the tree and the disk to run during the benchmark.
        let steps = RefCell::new(Vec::new());

        build_flush_boot(
            &mut Leftovers::default(),
            Cutoff::sandboxed(None, JobDeadline::start(Duration::MAX)),
            (),
            |_| {
                steps.borrow_mut().push("build");
                Ok(())
            },
            |_| {
                steps.borrow_mut().push("flush");
                Ok(())
            },
            |()| {
                steps.borrow_mut().push("boot");
                Ok(powered_off())
            },
        )
        .unwrap();

        assert_eq!(steps.into_inner(), ["build", "flush", "boot"]);
    }

    #[test]
    fn a_failed_flush_fails_the_run_before_the_vm_boots() {
        let booted = RefCell::new(false);

        let result = build_flush_boot(
            &mut Leftovers::default(),
            Cutoff::sandboxed(None, JobDeadline::start(Duration::MAX)),
            (),
            |_| Ok(()),
            |_| {
                Err(ExecutionError::Flush {
                    path: Utf8PathBuf::from("/var/lib/bencher"),
                    source: io::Error::from_raw_os_error(libc::EIO),
                }
                .into())
            },
            |()| {
                *booted.borrow_mut() = true;
                Ok(powered_off())
            },
        );

        let Err(RunnerError::Execution(ExecutionError::Flush { path, .. })) = &result else {
            panic!("the run must fail with its flush error, got: {result:?}");
        };
        assert_eq!(path, "/var/lib/bencher");
        assert!(!booted.into_inner(), "a VM booted after its flush failed");
    }

    // Kills empty VMs that are counted while the disk still writes what a VM before them left, and a
    // wait for that which a stop of the runner does not end.
    #[test]
    fn a_calibration_waits_until_earlier_files_are_gone() {
        use crate::{counter::tests::digested, leftovers::tests::leave_files};

        let mut host = HostPreparation::new();
        // Set now, so what is left of a calibration that does not wait takes no time.
        digested(host.counting());
        let (release, gone) = leave_files(host.leftovers());
        // It has no kernel, so no VM boots.
        let config = crate::Config::with_kernel("empty", "/nonexistent/vmlinux".into());
        let mut calibrate = |canceled| {
            calibrate(
                &crate::log::discard(),
                &config,
                &mut host,
                Some(&AtomicBool::new(canceled)),
            )
        };

        let stopped = calibrate(true);
        assert!(!gone.load(Ordering::SeqCst), "a stop ends the wait");
        assert!(
            matches!(
                stopped,
                Err(RunnerError::Firecracker(
                    crate::firecracker::FirecrackerError::Cancelled
                ))
            ),
            "{stopped:?}"
        );
        std::thread::scope(|scope| {
            scope.spawn(move || {
                std::thread::sleep(Duration::from_millis(100));
                drop(release);
            });
            calibrate(false).unwrap_err();
            assert!(gone.load(Ordering::SeqCst), "calibrated beside the files");
        });
    }

    // Kills a stopped calibration that waits until the empty VM's tree is removed, and a tree that stays.
    #[test]
    fn a_stopped_calibration_does_not_wait_for_its_tree_to_be_gone() {
        use crate::counter::tests::digested;

        let dir = tempfile::tempdir().unwrap();
        let log = crate::log::discard();
        let mut config = crate::Config::new("empty");
        config.state_dir = Utf8PathBuf::try_from(dir.path().join("state")).unwrap();
        let mut host = HostPreparation::new();
        digested(host.counting());
        let key = cache_key(&config, &mut host).unwrap();
        let work_dir = WorkDir::create_in(&log, dir.path()).unwrap();
        let path = work_dir.path().to_owned();
        let tree = GuestTree {
            source: TreeSource::Empty(work_dir),
            rootfs: path.clone(),
        };
        let gate = host.leftovers().gate();
        let held = gate.lock();
        let stop = AtomicBool::new(true);
        let cutoff = Cutoff::sandboxed(Some(&stop), JobDeadline::start(Duration::MAX));

        // It ends before any VM, as root because of the stop, and else because it is not root.
        calibrate_from(&log, &config, &mut host, Some(&stop), cutoff, key, tree).unwrap_err();

        assert!(path.is_dir(), "removed on the caller's thread");
        drop(held);
        assert!(host.leftovers().settle(|| false));
        assert!(!path.exists());
    }

    #[test]
    fn the_init_config_is_where_the_guest_looks_and_nowhere_on_the_host() {
        // Kills a write, of the config or of a profile's settings, that follows a
        // link of the image from the host's root.
        use std::os::unix::fs::symlink;

        const HOST: &str = r#"{"command":["host"]}"#;
        let dir = tempfile::tempdir().unwrap();
        let outside = dir.path().canonicalize().unwrap().join("outside");
        std::fs::create_dir_all(outside.join("bencher")).unwrap();
        std::fs::write(outside.join("bencher/config.json"), HOST).unwrap();
        for target in [outside.as_path(), Path::new("/usr/etc")] {
            let tree = tempfile::tempdir().unwrap();
            symlink(target, tree.path().join("etc")).unwrap();
            let rootfs = Rootfs::open(tree.path()).unwrap();
            let in_guest = tree
                .path()
                .join(target.strip_prefix("/").unwrap())
                .join("bencher/config.json");
            let check = |step: &str, has_profile: bool| {
                let on_host = std::fs::read_to_string(outside.join("bencher/config.json")).unwrap();
                assert_eq!(on_host, HOST, "{step}: {target:?}");
                let config: serde_json::Value =
                    serde_json::from_slice(&std::fs::read(&in_guest).unwrap()).unwrap();
                assert_eq!(
                    config["command"],
                    serde_json::json!(["true"]),
                    "{step}: {target:?}"
                );
                assert_eq!(
                    config["profile"].is_object(),
                    has_profile,
                    "{step}: {target:?}"
                );
            };

            write_init_config(&rootfs, &["true".to_owned()], "/", &[], None, &[], 1).unwrap();
            check("the config", false);

            let deadline = JobDeadline::start(Duration::from_secs(60));
            write_profile_settings(&rootfs, deadline).unwrap();
            check("the profile's settings", true);
        }
    }
}
