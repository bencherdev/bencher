use std::collections::HashMap;

use bencher_json::{Cpu, Disk, Memory, Sandbox};
use camino::Utf8PathBuf;
use serde::{Deserialize, Serialize};

use bencher_oci::{BlobStore, RegistryScheme};

use crate::cpu::CpuLayout;
use crate::log_level::SandboxLogLevel;

/// Configuration for a benchmark run.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Config {
    /// OCI image source - either a local path or registry reference.
    ///
    /// Examples:
    /// - `/path/to/oci-image` (local directory)
    /// - `ghcr.io/owner/benchmark:v1` (registry reference)
    /// - `docker.io/library/alpine:latest` (Docker Hub)
    pub oci_image: String,

    /// Path to the Linux kernel to boot.
    ///
    /// If not specified, the bundled kernel will be used.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kernel: Option<Utf8PathBuf>,

    /// JWT token for registry authentication.
    ///
    /// Required when pulling from authenticated registries.
    /// This short-lived runner OCI token is sent directly as a Bearer token.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<bencher_valid::Secret>,

    /// Number of vCPUs to allocate to the VM.
    #[serde(default = "default_vcpus")]
    pub vcpus: Cpu,

    /// Memory size in bytes.
    #[serde(default = "default_memory")]
    pub memory: Memory,

    /// Disk size in bytes.
    #[serde(default = "default_disk")]
    pub disk: Disk,

    /// Kernel command line arguments.
    #[serde(default = "default_kernel_cmdline")]
    pub kernel_cmdline: String,

    /// Timeout for benchmark execution in seconds.
    ///
    /// If the benchmark doesn't complete within this time, it will be killed.
    /// Defaults to 300 seconds (5 minutes).
    #[serde(default = "default_timeout_secs")]
    pub timeout_secs: u64,

    /// Paths to output files the benchmark will produce.
    ///
    /// If specified, the files will be read by the init process and left on
    /// the results drive using a length-prefixed binary protocol.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_paths: Option<Vec<Utf8PathBuf>>,

    /// Paths to artifacts the benchmark will produce, which the runner uploads.
    ///
    /// In a VM, the init process copies each to the artifacts drive.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub artifact_paths: Vec<Utf8PathBuf>,

    /// Whether to enable network access in the VM.
    #[serde(default)]
    pub network: bool,

    /// Optional entrypoint override for the container.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entrypoint: Option<Vec<String>>,

    /// Optional command override for the container.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cmd: Option<Vec<String>>,

    /// Optional environment variables for the container.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env: Option<HashMap<String, String>>,

    /// Track the build time of the benchmark command.
    #[serde(default)]
    pub build_time: bool,

    /// Track the file size of the output files instead of parsing their contents.
    #[serde(default)]
    pub file_size: bool,

    /// Whether the host counts the guest of each sandboxed run.
    #[serde(default)]
    pub counters: GuestCounters,

    /// Maximum size in bytes for collected stdout, stderr, and output files.
    ///
    /// This limit is enforced on both sides: the guest-side init process
    /// truncates each at this size, and the host sizes the results drive for
    /// it and refuses a record over it. Defaults to 25 MiB.
    #[serde(default = "default_max_output_size")]
    pub max_output_size: usize,

    /// Maximum number of output files to decode from the guest VM.
    ///
    /// If the guest sends more files than this limit, decoding will fail.
    /// Defaults to 255.
    #[serde(default = "default_max_file_count")]
    pub max_file_count: u32,

    /// Maximum content size in bytes for a single output file.
    ///
    /// If a file in the guest VM exceeds this size, decoding will fail.
    /// Defaults to 25 MiB.
    #[serde(default = "default_max_content_size")]
    pub max_content_size: u64,

    /// Maximum number of symlinks to follow during chroot-aware path
    /// resolution in non-sandboxed mode.
    ///
    /// This mirrors the Linux kernel's `MAXSYMLINKS` limit (40 since kernel
    /// 3.18) and prevents infinite loops when resolving paths that contain
    /// circular symlink chains. Only used by the local (non-sandboxed) runner.
    /// Defaults to 40.
    #[serde(default = "default_max_symlinks")]
    pub max_symlinks: u32,

    /// URL scheme for registry requests (HTTP or HTTPS).
    ///
    /// Defaults to HTTPS. Set to HTTP for local/insecure registries.
    /// This field is not serialized.
    #[serde(skip)]
    pub registry_scheme: RegistryScheme,

    /// CPU layout for isolating benchmark cores from housekeeping tasks.
    ///
    /// When set, the Firecracker process will be pinned to benchmark cores
    /// via cgroups cpuset. This field is not serialized.
    #[serde(skip)]
    pub cpu_layout: Option<CpuLayout>,

    /// Sandbox process log level (used by Firecracker; ignored in non-sandboxed mode). This field is not serialized.
    #[serde(skip)]
    pub sandbox_log_level: SandboxLogLevel,

    /// Sandbox mode for benchmark execution.
    ///
    /// When set to `Some(Sandbox::Firecracker)`, the benchmark runs inside a
    /// Firecracker microVM (Linux-only). When `None`, the benchmark runs
    /// directly on the host (non-sandboxed mode, any platform).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sandbox: Option<Sandbox>,

    /// The runner's persistent state directory, under which each sandboxed
    /// run's jail chroot is built.
    #[serde(skip, default = "default_state_dir")]
    pub state_dir: Utf8PathBuf,

    /// Where the image's config and layer blobs are kept across runs, or none
    /// to keep them only for the run, beside its manifests.
    #[serde(skip)]
    pub blob_store: Option<BlobStore>,

    #[serde(skip)]
    pub jail_user: crate::jail::JailUser,
}

/// Whether the host counts a VM's guest with its hardware counters.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GuestCounters {
    #[default]
    Off,
    On,
}

impl GuestCounters {
    /// On for a job that asks for a `profile`.
    #[must_use]
    pub const fn from_profile(profile: bool) -> Self {
        if profile { Self::On } else { Self::Off }
    }
}

fn default_vcpus() -> Cpu {
    Cpu::MIN
}

const DEFAULT_MEMORY: Memory = match Memory::from_mib(512) {
    Some(m) => m,
    None => panic!("default memory must be valid"),
};

const DEFAULT_DISK: Disk = match Disk::from_mib(1024) {
    Some(d) => d,
    None => panic!("default disk must be valid"),
};

fn default_memory() -> Memory {
    DEFAULT_MEMORY
}

fn default_disk() -> Disk {
    DEFAULT_DISK
}

/// Default guest kernel command line.
///
/// Shared determinism params on both architectures: `norandmaps` disables
/// guest ASLR (opt-out parity with the host `--aslr` flag via the
/// user-overridable `kernel_cmdline`), `nokaslr` disables guest KASLR
/// (every run boots a fresh VM, so KASLR is per-run variance unique to
/// the sandbox path), and `transparent_hugepage=never` makes guest memory
/// backing deterministic.
///
/// On x86, `reboot=k` resets through the i8042, which Firecracker ends as a
/// clean stop, so the controller stays and only its probing goes: the `i8042`
/// options are Firecracker's own defaults, and `dumbkbd` skips the keyboard
/// probe that otherwise holds every boot for about 0.45 s. aarch64 resets
/// through PSCI and needs `keep_bootcon` for console output during boot.
fn default_kernel_cmdline() -> String {
    #[cfg(target_arch = "aarch64")]
    {
        "keep_bootcon console=ttyS0 reboot=k panic=1 pci=off root=/dev/vda rw init=/init norandmaps nokaslr transparent_hugepage=never".to_owned()
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        "console=ttyS0 reboot=k panic=1 pci=off i8042.noaux i8042.nomux i8042.dumbkbd root=/dev/vda rw init=/init norandmaps nokaslr transparent_hugepage=never".to_owned()
    }
}

const fn default_timeout_secs() -> u64 {
    300 // 5 minutes
}

const fn default_max_output_size() -> usize {
    25 * 1024 * 1024 // 25 MiB
}

const fn default_max_file_count() -> u32 {
    255
}

const fn default_max_content_size() -> u64 {
    25 * 1024 * 1024 // 25 MiB
}

/// Matches the Linux kernel's `MAXSYMLINKS` (40 since kernel 3.18).
const fn default_max_symlinks() -> u32 {
    40
}

fn default_state_dir() -> Utf8PathBuf {
    Utf8PathBuf::from(crate::jail::DEFAULT_STATE_DIR)
}

impl Config {
    /// Create a new configuration with the bundled kernel.
    ///
    /// # Arguments
    ///
    /// * `oci_image` - Local path or registry reference (e.g., `ghcr.io/owner/bench:v1`)
    #[must_use]
    pub fn new<S: Into<String>>(oci_image: S) -> Self {
        Self {
            oci_image: oci_image.into(),
            kernel: None,
            token: None,
            vcpus: default_vcpus(),
            memory: default_memory(),
            disk: default_disk(),
            kernel_cmdline: default_kernel_cmdline(),
            timeout_secs: default_timeout_secs(),
            file_paths: None,
            artifact_paths: Vec::new(),
            network: false,
            entrypoint: None,
            cmd: None,
            env: None,
            build_time: false,
            file_size: false,
            counters: GuestCounters::default(),
            max_output_size: default_max_output_size(),
            max_file_count: default_max_file_count(),
            max_content_size: default_max_content_size(),
            max_symlinks: default_max_symlinks(),
            registry_scheme: RegistryScheme::default(),
            cpu_layout: None,
            sandbox_log_level: SandboxLogLevel::default(),
            sandbox: None,
            state_dir: default_state_dir(),
            blob_store: None,
            jail_user: crate::jail::JailUser::default(),
        }
    }

    /// Create a new configuration with a custom kernel.
    ///
    /// # Arguments
    ///
    /// * `oci_image` - Local path or registry reference (e.g., `ghcr.io/owner/bench:v1`)
    /// * `kernel` - Path to the Linux kernel
    #[must_use]
    pub fn with_kernel<S: Into<String>>(oci_image: S, kernel: Utf8PathBuf) -> Self {
        let mut config = Self::new(oci_image);
        config.kernel = Some(kernel);
        config
    }

    /// Set the sandbox mode for benchmark execution.
    #[must_use]
    pub fn with_sandbox(mut self, sandbox: Option<Sandbox>) -> Self {
        self.sandbox = sandbox;
        self
    }

    /// Set the JWT token for registry authentication.
    pub fn with_token<S: Into<String>>(
        mut self,
        token: S,
    ) -> Result<Self, crate::error::ConfigError> {
        self.token = Some(bencher_valid::Secret::try_from(token.into())?);
        Ok(self)
    }

    /// Set the number of vCPUs.
    #[must_use]
    pub fn with_vcpus(mut self, vcpus: Cpu) -> Self {
        self.vcpus = vcpus;
        self
    }

    /// Set the memory.
    #[must_use]
    pub fn with_memory(mut self, memory: Memory) -> Self {
        self.memory = memory;
        self
    }

    /// Set the disk size.
    #[must_use]
    pub fn with_disk(mut self, disk: Disk) -> Self {
        self.disk = disk;
        self
    }

    /// Set the kernel command line.
    #[must_use]
    pub fn with_kernel_cmdline<S: Into<String>>(mut self, cmdline: S) -> Self {
        self.kernel_cmdline = cmdline.into();
        self
    }

    /// Set the timeout in seconds.
    #[must_use]
    pub fn with_timeout_secs(mut self, timeout_secs: u64) -> Self {
        self.timeout_secs = timeout_secs;
        self
    }

    /// Set the output file paths (inside the guest VM).
    ///
    /// When set, the files will be read by the init process after the
    /// benchmark completes and left on the results drive using a
    /// length-prefixed binary protocol.
    #[must_use]
    pub fn with_file_paths(mut self, file_paths: Vec<Utf8PathBuf>) -> Self {
        self.file_paths = Some(file_paths);
        self
    }

    /// Set the output file paths from an Option.
    #[must_use]
    pub fn with_file_paths_opt(mut self, file_paths: Option<Vec<Utf8PathBuf>>) -> Self {
        self.file_paths = file_paths;
        self
    }

    /// Set the artifact paths (inside the guest VM).
    #[must_use]
    pub fn with_artifact_paths(mut self, artifact_paths: Vec<Utf8PathBuf>) -> Self {
        self.artifact_paths = artifact_paths;
        self
    }

    /// Enable or disable network access in the VM.
    #[must_use]
    pub fn with_network(mut self, network: bool) -> Self {
        self.network = network;
        self
    }

    /// Enable or disable build time tracking.
    #[must_use]
    pub fn with_build_time(mut self, build_time: bool) -> Self {
        self.build_time = build_time;
        self
    }

    /// Enable or disable file size tracking.
    #[must_use]
    pub fn with_file_size(mut self, file_size: bool) -> Self {
        self.file_size = file_size;
        self
    }

    /// Set whether the host counts the guest.
    #[must_use]
    pub fn with_counters(mut self, counters: GuestCounters) -> Self {
        self.counters = counters;
        self
    }

    /// Set the entrypoint override for the container.
    #[must_use]
    pub fn with_entrypoint(mut self, entrypoint: Vec<String>) -> Self {
        self.entrypoint = Some(entrypoint);
        self
    }

    /// Set the entrypoint override for the container from an Option.
    #[must_use]
    pub fn with_entrypoint_opt(mut self, entrypoint: Option<Vec<String>>) -> Self {
        self.entrypoint = entrypoint;
        self
    }

    /// Set the command override for the container.
    #[must_use]
    pub fn with_cmd(mut self, cmd: Vec<String>) -> Self {
        self.cmd = Some(cmd);
        self
    }

    /// Set the command override for the container from an Option.
    #[must_use]
    pub fn with_cmd_opt(mut self, cmd: Option<Vec<String>>) -> Self {
        self.cmd = cmd;
        self
    }

    /// Set the environment variables for the container.
    #[must_use]
    pub fn with_env(mut self, env: HashMap<String, String>) -> Self {
        self.env = Some(env);
        self
    }

    /// Set the environment variables for the container from an Option.
    #[must_use]
    pub fn with_env_opt(mut self, env: Option<HashMap<String, String>>) -> Self {
        self.env = env;
        self
    }

    /// Set the maximum output size in bytes for stdout/stderr collection.
    #[must_use]
    pub fn with_max_output_size(mut self, max_output_size: usize) -> Self {
        self.max_output_size = max_output_size;
        self
    }

    /// Set the maximum number of output files to decode.
    #[must_use]
    pub fn with_max_file_count(mut self, max_file_count: u32) -> Self {
        self.max_file_count = max_file_count;
        self
    }

    /// Set the maximum content size in bytes for a single output file.
    #[must_use]
    pub fn with_max_content_size(mut self, max_content_size: u64) -> Self {
        self.max_content_size = max_content_size;
        self
    }

    /// Set the maximum number of symlinks to follow during path resolution.
    #[must_use]
    pub fn with_max_symlinks(mut self, max_symlinks: u32) -> Self {
        self.max_symlinks = max_symlinks;
        self
    }

    /// Set the URL scheme for registry requests.
    #[must_use]
    pub fn with_registry_scheme(mut self, scheme: RegistryScheme) -> Self {
        self.registry_scheme = scheme;
        self
    }

    #[must_use]
    pub fn with_state_dir(mut self, state_dir: Utf8PathBuf) -> Self {
        self.state_dir = state_dir;
        self
    }

    #[must_use]
    pub fn with_jail_user(mut self, jail_user: crate::jail::JailUser) -> Self {
        self.jail_user = jail_user;
        self
    }

    /// Set the CPU layout for core isolation.
    ///
    /// When set, the Firecracker process will be pinned to benchmark cores
    /// via cgroups cpuset, isolating it from housekeeping tasks.
    #[must_use]
    pub fn with_cpu_layout(mut self, layout: CpuLayout) -> Self {
        self.cpu_layout = Some(layout);
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_new_defaults() {
        let config = Config::new("my-image:latest");
        assert_eq!(config.oci_image, "my-image:latest");
        assert_eq!(config.vcpus, Cpu::MIN);
        assert_eq!(config.memory, Memory::from_mib(512).unwrap());
        assert_eq!(config.disk, Disk::from_mib(1024).unwrap());
        assert_eq!(config.timeout_secs, 300);
        assert!(!config.network);
        assert!(config.kernel.is_none());
        assert!(config.token.is_none());
        assert!(config.file_paths.is_none());
        assert!(config.entrypoint.is_none());
        assert!(config.cmd.is_none());
        assert!(config.env.is_none());
        assert!(config.cpu_layout.is_none());
    }

    #[test]
    fn config_with_kernel() {
        let config = Config::with_kernel("img", Utf8PathBuf::from("/boot/vmlinux"));
        assert_eq!(config.kernel.unwrap().as_str(), "/boot/vmlinux");
    }

    #[test]
    fn config_builder_chain() {
        let env: HashMap<String, String> = [("RUST_LOG".to_owned(), "debug".to_owned())].into();
        let config = Config::new("img")
            .with_token("jwt-token")
            .unwrap()
            .with_vcpus(Cpu::try_from(4).unwrap())
            .with_memory(Memory::from_mib(2048).unwrap())
            .with_disk(Disk::from_mib(4096).unwrap())
            .with_timeout_secs(600)
            .with_file_paths(vec![Utf8PathBuf::from("/tmp/results.json")])
            .with_network(true)
            .with_entrypoint(vec!["/bin/sh".to_owned()])
            .with_cmd(vec!["-c".to_owned(), "echo hello".to_owned()])
            .with_env(env.clone());

        assert_eq!(config.token.unwrap().as_ref(), "jwt-token");
        assert_eq!(config.vcpus, Cpu::try_from(4).unwrap());
        assert_eq!(config.memory, Memory::from_mib(2048).unwrap());
        assert_eq!(config.disk, Disk::from_mib(4096).unwrap());
        assert_eq!(config.timeout_secs, 600);
        assert_eq!(
            config.file_paths.unwrap(),
            vec![Utf8PathBuf::from("/tmp/results.json")]
        );
        assert!(config.network);
        assert_eq!(config.entrypoint.unwrap(), vec!["/bin/sh"]);
        assert_eq!(config.cmd.unwrap(), vec!["-c", "echo hello"]);
        assert_eq!(config.env.unwrap(), env);
    }

    #[test]
    #[expect(
        clippy::cognitive_complexity,
        reason = "one assertion per field is the point: the exhaustive destructure and its assertions belong together"
    )]
    fn config_serde_round_trip() {
        let mut config = Config::new("ghcr.io/test/bench:v1")
            .with_vcpus(Cpu::try_from(2).unwrap())
            .with_memory(Memory::from_mib(1024).unwrap())
            .with_file_paths(vec![Utf8PathBuf::from("/output.json")])
            .with_artifact_paths(vec![Utf8PathBuf::from("/out/latency.hlog")])
            .with_registry_scheme(RegistryScheme::Http)
            .with_cpu_layout(CpuLayout {
                housekeeping: vec![0],
                benchmark: vec![1],
            })
            .with_state_dir(Utf8PathBuf::from("/mnt/disk/runner"))
            .with_jail_user(crate::jail::JailUser::new(1234, 1234).unwrap());
        config.sandbox_log_level = SandboxLogLevel::Debug;
        config.blob_store = Some(BlobStore::new(Utf8PathBuf::from("/mnt/disk/runner/blobs")));

        let json = serde_json::to_string(&config).unwrap();
        let parsed: Config = serde_json::from_str(&json).unwrap();

        // Destructured, so a new `Config` field does not compile until this test
        // pins whether it survives serde or arrives as its default.
        let Config {
            oci_image,
            kernel,
            token,
            vcpus,
            memory,
            disk,
            kernel_cmdline,
            timeout_secs,
            file_paths,
            artifact_paths,
            network,
            entrypoint,
            cmd,
            env,
            build_time,
            file_size,
            counters,
            max_output_size,
            max_file_count,
            max_content_size,
            max_symlinks,
            registry_scheme,
            cpu_layout,
            sandbox_log_level,
            sandbox,
            state_dir,
            blob_store,
            jail_user,
        } = parsed;

        assert_eq!(oci_image, "ghcr.io/test/bench:v1");
        assert_eq!(vcpus, Cpu::try_from(2).unwrap());
        assert_eq!(memory, Memory::from_mib(1024).unwrap());
        assert_eq!(file_paths.unwrap(), vec![Utf8PathBuf::from("/output.json")]);
        assert_eq!(artifact_paths, vec![Utf8PathBuf::from("/out/latency.hlog")]);
        assert_eq!(disk, Disk::from_mib(1024).unwrap());
        assert_eq!(kernel_cmdline, default_kernel_cmdline());
        assert_eq!(timeout_secs, default_timeout_secs());
        assert_eq!(max_output_size, default_max_output_size());
        assert_eq!(max_file_count, default_max_file_count());
        assert_eq!(max_content_size, default_max_content_size());
        assert_eq!(max_symlinks, default_max_symlinks());
        assert!(kernel.is_none());
        assert!(token.is_none());
        assert!(entrypoint.is_none());
        assert!(cmd.is_none());
        assert!(env.is_none());
        assert!(sandbox.is_none());
        assert!(!network);
        assert!(!build_time);
        assert!(!file_size);
        assert_eq!(counters, GuestCounters::Off);

        assert!(matches!(registry_scheme, RegistryScheme::Https));
        assert!(cpu_layout.is_none());
        assert!(matches!(sandbox_log_level, SandboxLogLevel::Warning));
        assert_eq!(state_dir, default_state_dir());
        assert!(blob_store.is_none());
        assert_eq!(jail_user, crate::jail::JailUser::default());

        // Optional None fields should not appear in JSON
        assert!(!json.contains("\"token\""));
        assert!(!json.contains("\"kernel\""));
    }

    #[test]
    fn config_deserialize_with_defaults() {
        let json = r#"{"oci_image": "test:latest"}"#;
        let config: Config = serde_json::from_str(json).unwrap();
        assert_eq!(config.oci_image, "test:latest");
        assert_eq!(config.vcpus, Cpu::MIN);
        assert_eq!(config.memory, Memory::from_mib(512).unwrap());
        assert_eq!(config.disk, Disk::from_mib(1024).unwrap());
        assert_eq!(config.timeout_secs, 300);
        assert!(!config.network);
    }

    #[test]
    fn config_opt_builders() {
        // Test *_opt builders with Some values
        let config = Config::new("img")
            .with_entrypoint_opt(Some(vec!["/bin/bash".to_owned()]))
            .with_cmd_opt(Some(vec!["test".to_owned()]))
            .with_env_opt(Some([("KEY".to_owned(), "value".to_owned())].into()));

        assert_eq!(config.entrypoint.unwrap(), vec!["/bin/bash"]);
        assert_eq!(config.cmd.unwrap(), vec!["test"]);
        assert_eq!(&config.env.unwrap()["KEY"], "value");

        // Test *_opt builders with None values
        let config = Config::new("img")
            .with_entrypoint_opt(None)
            .with_cmd_opt(None)
            .with_env_opt(None);

        assert!(config.entrypoint.is_none());
        assert!(config.cmd.is_none());
        assert!(config.env.is_none());
    }

    #[test]
    fn config_with_empty_token_errors() {
        Config::new("img").with_token("").unwrap_err();
    }

    #[test]
    fn default_kernel_cmdline_guest_determinism() {
        let config = Config::new("img");
        assert!(config.kernel_cmdline.contains("norandmaps"));
        assert!(config.kernel_cmdline.contains("nokaslr"));
        assert!(config.kernel_cmdline.contains("transparent_hugepage=never"));
        assert!(config.kernel_cmdline.contains("init=/init"));
    }

    #[test]
    fn kernel_cmdline_override_preserved() {
        let config = Config::new("img").with_kernel_cmdline("console=ttyS0 custom=1");
        assert_eq!(config.kernel_cmdline, "console=ttyS0 custom=1");
    }
}
