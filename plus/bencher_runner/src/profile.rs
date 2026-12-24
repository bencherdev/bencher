//! The profile that a profile VM leaves, or why it left none.

use camino::Utf8PathBuf;

use crate::artifact::FileRegion;
use crate::error::RunnerError;

/// The profile that a guest left.
#[derive(Debug)]
pub struct GuestProfile {
    pub pprof: FileRegion,
    /// How the command that was profiled ended, or why nothing tells. One that failed there may have
    /// stopped long before a measured one does.
    pub exit_code: Result<i32, NoProfile>,
}

/// Why a run has no profile. It never changes what the run's measured iterations found.
#[derive(Debug, thiserror::Error)]
pub enum NoProfile {
    #[error("only a sandboxed run has a profile")]
    NoSandbox,

    #[error("no iteration passed")]
    NoPass,

    /// The text of the timeout, which names the step that it ended.
    #[error("{0}")]
    NoTimeToBoot(String),

    #[error("the time ran out before the command ended")]
    OutOfTime,

    #[error("it was canceled")]
    Canceled,

    #[error("its VM failed: {0}")]
    Vm(#[source] Box<RunnerError>),

    #[error("the guest could not take it: {0}")]
    Guest(String),

    #[error("the guest stopped before it left one")]
    Nothing,

    #[error("failed to write it to {path}: {source}")]
    Write {
        path: Utf8PathBuf,
        source: std::io::Error,
    },

    #[cfg(target_os = "linux")]
    #[error("failed to read what the guest left: {0}")]
    Read(#[from] bencher_output_protocol::profile::ReadError),
}

impl From<RunnerError> for NoProfile {
    fn from(error: RunnerError) -> Self {
        #[cfg(target_os = "linux")]
        {
            use crate::firecracker::FirecrackerError;

            if let RunnerError::Firecracker(FirecrackerError::NoTimeToBoot(message)) = error {
                return Self::NoTimeToBoot(message);
            }
            if matches!(
                error,
                RunnerError::Firecracker(FirecrackerError::Timeout(_))
            ) {
                return Self::OutOfTime;
            }
            if matches!(error, RunnerError::Firecracker(FirecrackerError::Cancelled)) {
                return Self::Canceled;
            }
        }
        Self::Vm(Box::new(error))
    }
}
