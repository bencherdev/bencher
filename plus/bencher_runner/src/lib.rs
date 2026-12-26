//! Bencher Runner - Orchestrates benchmark execution.
//!
//! This crate provides the main runner logic for executing benchmarks
//! either in isolated Firecracker microVMs (sandboxed) or directly
//! on the host system (non-sandboxed). It coordinates:
//!
//! - OCI image pulling and unpacking
//! - Firecracker microVM lifecycle (sandboxed mode)
//! - Direct host execution (non-sandboxed mode)
//! - Result collection from the results drive (sandboxed) or stdout/stderr
//!   (non-sandboxed)

#[cfg(feature = "plus")]
mod artifact;
#[cfg(feature = "plus")]
mod checksum;
#[cfg(feature = "plus")]
mod config;
#[cfg(all(feature = "plus", target_os = "linux"))]
mod counter;
#[cfg(feature = "plus")]
pub mod cpu;
#[cfg(feature = "plus")]
mod cutoff;
#[cfg(feature = "plus")]
mod deadline;
#[cfg(feature = "plus")]
mod error;
#[cfg(all(feature = "plus", target_os = "linux"))]
pub mod firecracker;
#[cfg(all(feature = "plus", target_os = "linux"))]
pub mod firecracker_bin;
#[cfg(all(feature = "plus", target_os = "linux"))]
mod flush;
#[cfg(feature = "plus")]
mod host;
#[cfg(all(feature = "plus", target_os = "linux"))]
pub mod init;
#[cfg(feature = "plus")]
pub mod jail;
#[cfg(all(feature = "plus", target_os = "linux"))]
pub mod jailer_bin;
#[cfg(all(feature = "plus", target_os = "linux"))]
mod job_lock;
#[cfg(all(feature = "plus", target_os = "linux"))]
pub mod kernel;
#[cfg(all(feature = "plus", target_os = "linux"))]
mod leftovers;
#[cfg(feature = "plus")]
mod local;
#[cfg(feature = "plus")]
mod local_isolation;
#[cfg(all(feature = "plus", test))]
mod log;
#[cfg(feature = "plus")]
mod log_level;
pub mod maintenance;
#[cfg(feature = "plus")]
pub mod metrics;
#[cfg(feature = "plus")]
mod profile;
#[cfg(all(feature = "plus", target_os = "linux"))]
pub mod profiler;
#[cfg(feature = "plus")]
mod run;
#[cfg(all(feature = "plus", target_os = "linux"))]
mod runner_lock;
#[cfg(feature = "plus")]
mod signal;
#[cfg(feature = "plus")]
pub mod tuning;
#[cfg(feature = "plus")]
pub mod units;
#[cfg(feature = "plus")]
pub mod up;
#[cfg(all(feature = "plus", target_os = "linux"))]
mod vm;
#[cfg(feature = "plus")]
mod work_dir;

#[cfg(feature = "plus")]
pub use bencher_json::{Cpu, Disk, Memory};
#[cfg(feature = "plus")]
pub use config::{Config, GuestCounters};
#[cfg(feature = "plus")]
pub use deadline::JobDeadline;
#[cfg(all(feature = "plus", target_os = "linux"))]
pub use error::LockError;
#[cfg(feature = "plus")]
pub use error::{ConfigError, ExecutionError, JailError, RunnerError};
#[cfg(feature = "plus")]
pub use jail::{
    DEFAULT_JAIL_GID, DEFAULT_JAIL_UID, DEFAULT_STATE_DIR, HostPreparation, JailUser,
    check_absolute_state_dir,
};
#[cfg(feature = "plus")]
pub use log_level::SandboxLogLevel;
#[cfg(feature = "plus")]
pub use profile::{GuestProfile, NoProfile};
#[cfg(feature = "plus")]
pub use run::{RunArgs, RunOutput, resolve_oci_image, run_with_args};
#[cfg(feature = "plus")]
pub use tuning::{ParseThpModeError, PerfEventParanoid, Swappiness, ThpMode, TuningConfig};
