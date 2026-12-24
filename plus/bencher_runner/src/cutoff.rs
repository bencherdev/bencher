use std::sync::atomic::{AtomicBool, Ordering};

use crate::JobDeadline;
use crate::error::{ExecutionError, RunnerError};

/// When the preparation of a run ends: at its Job's deadline, or at a cancel.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Cutoff<'a> {
    cancel_flag: Option<&'a AtomicBool>,
    deadline: JobDeadline,
    timed_out: fn(String) -> RunnerError,
    canceled: fn() -> RunnerError,
}

impl<'a> Cutoff<'a> {
    /// For a run in a VM, with the errors of one that ends before its VM boots.
    #[cfg(target_os = "linux")]
    pub(crate) fn sandboxed(cancel_flag: Option<&'a AtomicBool>, deadline: JobDeadline) -> Self {
        use crate::firecracker::FirecrackerError;

        Self {
            cancel_flag,
            deadline,
            timed_out: |message| FirecrackerError::NoTimeToBoot(message).into(),
            canceled: || FirecrackerError::Cancelled.into(),
        }
    }

    /// For a run on the host, with the errors of one that ends as its command runs.
    pub(crate) fn local(cancel_flag: Option<&'a AtomicBool>, deadline: JobDeadline) -> Self {
        Self {
            cancel_flag,
            deadline,
            timed_out: |message| ExecutionError::Timeout(message).into(),
            canceled: || ExecutionError::Canceled("job was canceled".to_owned()).into(),
        }
    }

    /// Once true, true for good.
    pub(crate) fn is_reached(self) -> bool {
        self.is_out_of_time() || self.is_canceled()
    }

    /// The error of a step that the cutoff ended, or none before the cutoff. `done` says what the step
    /// had yet to do, as in "the image was unpacked".
    pub(crate) fn error(self, done: &str) -> Option<RunnerError> {
        if self.is_out_of_time() {
            Some((self.timed_out)(format!(
                "the timeout ran out before {done} (timeout {:?})",
                self.deadline.timeout()
            )))
        } else if self.is_canceled() {
            Some((self.canceled)())
        } else {
            None
        }
    }

    fn is_out_of_time(self) -> bool {
        self.deadline.remaining().is_zero()
    }

    fn is_canceled(self) -> bool {
        self.cancel_flag
            .is_some_and(|flag| flag.load(Ordering::SeqCst))
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    // Kills a cutoff that knows only one of its 2 ends, so a step runs on after the other.
    #[test]
    fn a_timeout_and_a_cancel_each_reach_the_cutoff() {
        for (canceled, timeout, error) in [
            (false, Duration::MAX, None),
            (
                true,
                Duration::MAX,
                Some("Execution error: Benchmark canceled: job was canceled"),
            ),
            (
                false,
                Duration::ZERO,
                Some(
                    "Execution error: Benchmark timeout: the timeout ran out before it ended (timeout 0ns)",
                ),
            ),
        ] {
            let flag = AtomicBool::new(canceled);
            let cutoff = Cutoff::local(Some(&flag), JobDeadline::start(timeout));

            let message = cutoff.error("it ended").map(|e| e.to_string());

            assert_eq!(cutoff.is_reached(), error.is_some(), "{error:?}");
            assert_eq!(message.as_deref(), error);
        }
    }
}
