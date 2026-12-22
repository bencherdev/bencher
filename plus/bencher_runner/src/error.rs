use camino::Utf8PathBuf;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum RunnerError {
    #[error("OCI error: {0}")]
    Oci(#[from] bencher_oci::OciError),

    #[error("Rootfs error: {0}")]
    Rootfs(#[from] bencher_rootfs::RootfsError),

    #[cfg(target_os = "linux")]
    #[error("Firecracker error: {0}")]
    Firecracker(#[from] crate::firecracker::FirecrackerError),

    #[error("Jail error: {0}")]
    Jail(#[from] JailError),

    #[cfg(target_os = "linux")]
    #[error("Runner lock error: {0}")]
    Lock(#[from] LockError),

    #[error("Config error: {0}")]
    Config(#[from] ConfigError),

    #[error("Execution error: {0}")]
    Execution(#[from] ExecutionError),

    #[error("Checksum error: {0}")]
    Checksum(#[from] crate::checksum::ChecksumError),

    #[cfg(target_os = "linux")]
    #[error("Calibration error: {0}")]
    Calibration(#[from] crate::counter::CalibrationError),

    #[error("Benchmark exited with non-zero exit code: {0}")]
    NonZeroExitCode(i32),

    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),
}

#[cfg(target_os = "linux")]
#[derive(Debug, Error)]
pub enum LockError {
    #[error(
        "Another runner holds the runner lock {path}. A host runs one runner at a time, whatever its state directory, so stop that runner before starting this one."
    )]
    Held { path: Utf8PathBuf },

    #[error("Failed to open the runner lock {path}: {source}")]
    Open {
        path: Utf8PathBuf,
        source: std::io::Error,
    },

    #[error("Failed to take the runner lock {path}: {source}")]
    Lock {
        path: Utf8PathBuf,
        source: std::io::Error,
    },

    #[error("Failed to open the job lock {path}: {source}")]
    OpenJob {
        path: Utf8PathBuf,
        source: std::io::Error,
    },

    #[error("Failed to take the job lock {path}: {source}")]
    LockJob {
        path: Utf8PathBuf,
        source: std::io::Error,
    },
}

#[derive(Debug, Error)]
pub enum JailError {
    #[error("Failed to create cgroup {path}: {source}")]
    CreateCgroup {
        path: Utf8PathBuf,
        source: std::io::Error,
    },

    #[cfg(target_os = "linux")]
    #[error("{parent} does not offer the {controller} controller")]
    ControllerNotOffered {
        controller: &'static str,
        parent: Utf8PathBuf,
    },

    #[cfg(target_os = "linux")]
    #[error("{path} refused the {controller} controller: {source}")]
    ControllerRefused {
        controller: &'static str,
        path: Utf8PathBuf,
        source: std::io::Error,
    },

    #[error("Failed to write cgroup file {path}: {source}")]
    WriteCgroup {
        path: Utf8PathBuf,
        source: std::io::Error,
    },

    #[error("Cpuset partition mode '{mode}' rejected by the kernel: {state}")]
    PartitionInvalid { mode: String, state: String },

    #[error(
        "The jail {field} must not be 0: the sandbox is built by dropping privilege, so a jail user of root is no jail at all"
    )]
    PrivilegedJailUser { field: &'static str },

    #[error(
        "The state directory {path} must be an absolute path. It reaches the jailer as --chroot-base-dir, which the jailer resolves against its own working directory rather than the runner's, so a relative path builds the chroot somewhere the runner does not look."
    )]
    RelativeStateDir { path: Utf8PathBuf },

    #[error(
        "The state directory {path} already exists and holds '{entry}', which the runner did not put there. Point --state-dir at a directory the runner owns, or at a subdirectory of this one."
    )]
    ForeignStateDir { path: Utf8PathBuf, entry: String },

    #[error(
        "The state directory {path} holds an image cache in blobs, but the directory is not owned by the runner's user, or its group or others may write to it, so somebody else could have put a blob there, and the runner trusts every blob it reads. Remove {path}/blobs, which the runner fills again, and keep the state directory the runner's own."
    )]
    ForeignBlobStore { path: Utf8PathBuf },

    #[error(transparent)]
    BlobStore(#[from] bencher_oci::OciError),

    #[error(
        "The state directory component {path} is a symbolic link. The runner tightens every directory of this tree to 0700 and sweeps what is under it, so following the link would apply both to a directory somebody else chose. A link is followed only at the state directory root, and only when the directory holding it is writable by nobody but root, it points directly at its final target, and that target already exists with every directory on the way to / writable by nobody but root: an extra symlink hop, a group- or other-writable directory in the target's path, or a target that does not exist yet all fail that proof. Replace the link with a real directory, or repair it to meet those conditions."
    )]
    SymlinkedStateDir { path: Utf8PathBuf },

    #[cfg(target_os = "linux")]
    #[error(
        "The chroots of the state directory {state_dir} live in {path}, on a filesystem mounted {option}, which the jail cannot run from: the VMM opens a /dev/kvm node and executes its own binary there. Remount that filesystem without {option}, or point --state-dir at another filesystem; /tmp, /dev/shm, and /run are often mounted this way."
    )]
    StateDirMountOption {
        state_dir: Utf8PathBuf,
        path: Utf8PathBuf,
        option: &'static str,
    },

    #[cfg(target_os = "linux")]
    #[error(
        "The state directory {path} has {free_mib} MiB free, but the disk of the Job's guest takes {needed_mib} MiB there, beside the Job's unpacked image. Make room in it, or point --state-dir at a larger filesystem."
    )]
    StateDirSpace {
        path: Utf8PathBuf,
        free_mib: u64,
        needed_mib: u64,
    },

    #[error("Failed to create runner state directory {path}: {source}")]
    CreateStateDir {
        path: Utf8PathBuf,
        source: std::io::Error,
    },

    #[error(
        "Failed to read the runner state directory {path}: {source}. The runner cannot tell whether this directory is its own, and it will not tighten the permissions of one that might not be."
    )]
    ReadStateDir {
        path: Utf8PathBuf,
        source: std::io::Error,
    },

    #[error(
        "Failed to read the jail directory {path}: {source}. The sweep cannot tell what a previous runner left behind, and a directory it could not read is not an empty one."
    )]
    ReadJailParent {
        path: Utf8PathBuf,
        source: std::io::Error,
    },

    #[cfg(target_os = "linux")]
    #[error("Failed to create network namespace directory {path}: {source}")]
    NetnsDir {
        path: Utf8PathBuf,
        source: std::io::Error,
    },

    #[cfg(target_os = "linux")]
    #[error("Failed to create network namespace handle {path}: {source}")]
    NetnsHandle {
        path: Utf8PathBuf,
        source: std::io::Error,
    },

    #[cfg(target_os = "linux")]
    #[error("Failed to unshare the network namespace: {0}")]
    Unshare(#[source] nix::Error),

    #[cfg(target_os = "linux")]
    #[error("Failed to bind the network namespace handle {path}: {source}")]
    BindNetns {
        path: Utf8PathBuf,
        source: nix::Error,
    },

    #[cfg(target_os = "linux")]
    #[error("The network namespace thread panicked")]
    NetnsThread,

    #[cfg(target_os = "linux")]
    #[error(
        "A Runner executing sandboxed Jobs must run as root, but this one is running as uid {euid}. \
         Building the sandbox needs privileges that enabling KVM does not grant: mknod for the chroot's /dev/kvm, \
         chown to hand the guest images to the sandbox user, pivot_root, and setns to join a network namespace. \
         A world-readable /dev/kvm is enough to use KVM unprivileged but not to build the sandbox around it. \
         Run as root, or give up the sandbox: start `runner up` with --danger-allow-no-sandbox and assign it \
         only Specs with no Sandbox, or invoke `runner run` without --sandbox. Either way what is given up is \
         the microVM itself and not just its confinement, so the Job executes directly on the host."
    )]
    NotRoot { euid: u32 },

    #[cfg(target_os = "linux")]
    #[error("Failed to open the network namespace lock {path}: {source}")]
    OpenNetnsLock {
        path: Utf8PathBuf,
        source: std::io::Error,
    },

    #[cfg(target_os = "linux")]
    #[error("Failed to take the network namespace lock {path}: {source}")]
    NetnsLock {
        path: Utf8PathBuf,
        source: std::io::Error,
    },

    #[cfg(target_os = "linux")]
    #[error(
        "The network namespace handle {path} is not a namespace distinct from the runner's own"
    )]
    NetnsNotDistinct { path: Utf8PathBuf },

    #[cfg(target_os = "linux")]
    #[error(
        "The kernel narrowed the cgroup cpuset at {path}: asked for cpus {requested}, got {effective}. The benchmark would not have run on the cores it claims."
    )]
    CpusetNarrowed {
        path: Utf8PathBuf,
        requested: String,
        effective: String,
    },

    #[cfg(target_os = "linux")]
    #[error(
        "The cgroup cpuset at {path} could not be read as a cpu list: asked for '{requested}', read back '{effective}'. A set the runner cannot parse cannot be verified against the one it wrote, so whether the kernel honored the request is unknown."
    )]
    CpusetUnparseable {
        path: Utf8PathBuf,
        requested: String,
        effective: String,
    },

    #[cfg(target_os = "linux")]
    #[error(
        "{path} does not exist, so this kernel cannot kill a cgroup's processes. Sandboxed Jobs need Linux 5.14 or later: the runner ends each Job, and anything a runner left behind, through cgroup.kill. Upgrade the kernel, or run only Jobs with no sandbox."
    )]
    NoCgroupKill { path: Utf8PathBuf },

    #[cfg(target_os = "linux")]
    #[error(
        "Failed to kill the processes in the cgroup {path}: {source}. The kill is a write to its cgroup.kill, which needs Linux 5.14 or later."
    )]
    KillCgroup {
        path: Utf8PathBuf,
        source: std::io::Error,
    },

    #[cfg(target_os = "linux")]
    #[error(
        "The cgroup {path} still held a process {timeout_secs} s after its kill, so something on the benchmark cores will not die."
    )]
    CgroupNotEmptied {
        path: Utf8PathBuf,
        timeout_secs: u64,
    },

    #[cfg(target_os = "linux")]
    #[error("Failed to remove the cgroup {path}: {source}")]
    RemoveCgroup {
        path: Utf8PathBuf,
        source: std::io::Error,
    },

    #[cfg(target_os = "linux")]
    #[error("Failed to create jail chroot {path}: {source}")]
    CreateJail {
        path: Utf8PathBuf,
        source: std::io::Error,
    },

    #[cfg(target_os = "linux")]
    #[error("Failed to make {path} readable by the jailed VMM: {source}")]
    ChmodJail {
        path: Utf8PathBuf,
        source: std::io::Error,
    },

    #[cfg(target_os = "linux")]
    #[error("Failed to hand {path} to the jail uid and gid: {source}")]
    ChownJail {
        path: Utf8PathBuf,
        source: std::io::Error,
    },

    #[cfg(target_os = "linux")]
    #[error("Failed to open {path} for cgroup placement: {source}")]
    OpenCgroupProcs {
        path: Utf8PathBuf,
        source: std::io::Error,
    },

    #[cfg(target_os = "linux")]
    #[error("Failed to read cgroup file {path}: {source}")]
    ReadCgroup {
        path: Utf8PathBuf,
        source: std::io::Error,
    },
}

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("Unsupported platform: {0}")]
    UnsupportedPlatform(String),

    #[error("Failed to create temp directory: {0}")]
    TempDir(#[source] std::io::Error),

    #[error("Temp directory path is not UTF-8")]
    NonUtf8TempDir,

    #[error("OCI image has no CMD or ENTRYPOINT set")]
    MissingCommand,

    #[error("Binary not found: {name}. {hint}")]
    BinaryNotFound { name: String, hint: String },

    #[error("Failed to copy {src} to {dest}: {source}")]
    CopyFile {
        src: Utf8PathBuf,
        dest: Utf8PathBuf,
        source: std::io::Error,
    },

    #[error("Failed to make the staged binary {path} executable: {source}")]
    ChmodBinary {
        path: Utf8PathBuf,
        source: std::io::Error,
    },

    #[error("Failed to copy init binary from {src} into the image: {source}")]
    CopyInit {
        src: Utf8PathBuf,
        source: std::io::Error,
    },

    #[error("Failed to serialize config: {0}")]
    Serialize(#[source] serde_json::Error),

    #[error("{name} {value} out of range ({range})")]
    OutOfRange {
        name: &'static str,
        value: String,
        range: &'static str,
    },

    #[error("Invalid registry token: {0}")]
    InvalidToken(#[from] bencher_valid::ValidError),
}

#[derive(Debug, Error)]
pub enum ExecutionError {
    #[error("Benchmark timeout: {0}")]
    Timeout(String),

    #[error("Benchmark canceled: {0}")]
    Canceled(String),

    #[cfg(target_os = "linux")]
    #[error("Failed to flush the filesystem holding {path} to disk before the run: {source}")]
    Flush {
        path: Utf8PathBuf,
        source: std::io::Error,
    },
}
