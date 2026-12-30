use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::cutoff::Cutoff;
use crate::error::RunnerError;

/// How often a step's caller looks at its cutoff.
const POLL: Duration = Duration::from_millis(20);

/// How long a step has to end by itself once its cutoff is reached, before its
/// caller goes on without it.
const GRACE: Duration = Duration::from_millis(100);

/// The threads of steps that did not end at their cutoff.
///
/// Such a step waits in the kernel for the disk to write what it was given,
/// which neither a flag nor a signal ends, so its caller does not wait for it.
/// The runner does between 2 Jobs, so none of that runs beside a benchmark, and
/// no Job waits in its own time for what another one left.
#[derive(Debug, Default)]
pub(crate) struct Leftovers {
    /// Waited for when the runner exits, or the files that they hold would stay
    /// for good.
    holding: Vec<JoinHandle<()>>,
    /// Not waited for when the runner exits, since they hold no files and the
    /// kernel ends them with the process.
    bare: Vec<JoinHandle<()>>,
    /// Keeps each removal from its files for as long as a test holds it.
    #[cfg(test)]
    gate: Arc<std::sync::Mutex<()>>,
}

impl Leftovers {
    /// Runs `step` on a thread of its own, and waits for it until the cutoff,
    /// which sets the flag that `step` gets. `done` is as in [`Cutoff::error`].
    ///
    /// A step that writes into a [`WorkDir`](crate::work_dir::WorkDir) holds a
    /// share of it, or makes it, so a step that is left removes the files itself
    /// once it ends, and no removal runs beside it.
    pub(crate) fn run_until<F, T>(
        &mut self,
        cutoff: Cutoff<'_>,
        done: &str,
        step: F,
    ) -> Result<T, RunnerError>
    where
        F: FnOnce(&AtomicBool) -> Result<T, RunnerError> + Send + 'static,
        T: Send + 'static,
    {
        match cutoff.error(done) {
            Some(error) => Err(error),
            None => run_until(cutoff, done, &mut self.holding, step),
        }
    }

    /// [`Self::run_until`] for a step that holds no files, so that no exit of the
    /// runner waits for it.
    #[cfg(target_os = "linux")]
    pub(crate) fn run_bare_until<F>(
        &mut self,
        cutoff: Cutoff<'_>,
        done: &str,
        step: F,
    ) -> Result<(), RunnerError>
    where
        F: FnOnce(&AtomicBool) -> Result<(), RunnerError> + Send + 'static,
    {
        match cutoff.error(done) {
            Some(error) => Err(error),
            None => run_until(cutoff, done, &mut self.bare, step),
        }
    }

    /// Drops `files`, which removes them once no step holds a share of them, and
    /// waits for that until the cutoff.
    pub(crate) fn discard<T>(&mut self, cutoff: Cutoff<'_>, files: T)
    where
        T: Send + 'static,
    {
        #[cfg(test)]
        let gate = Arc::clone(&self.gate);
        let removed = run_until(
            cutoff,
            "the run's files were removed",
            &mut self.holding,
            move |_| {
                #[cfg(test)]
                drop(gate.lock());
                drop(files);
                Ok(())
            },
        );
        // The run has its own result, whenever its files are gone.
        drop(removed);
    }

    /// Waits for what earlier runs left, unless it `is_stopped` first, and returns
    /// whether all of it is gone.
    pub(crate) fn settle<S>(&mut self, is_stopped: S) -> bool
    where
        S: Fn() -> bool,
    {
        while !self.are_gone() {
            if is_stopped() {
                return false;
            }
            std::thread::sleep(POLL);
        }
        true
    }

    pub(crate) fn are_gone(&mut self) -> bool {
        self.bare.retain(|thread| !thread.is_finished());
        !self.hold_files() && self.bare.is_empty()
    }

    pub(crate) fn hold_files(&mut self) -> bool {
        self.holding.retain(|thread| !thread.is_finished());
        !self.holding.is_empty()
    }
}

impl Drop for Leftovers {
    fn drop(&mut self) {
        for thread in self.holding.drain(..) {
            drop(thread.join());
        }
    }
}

fn run_until<F, T>(
    cutoff: Cutoff<'_>,
    done: &str,
    left: &mut Vec<JoinHandle<()>>,
    step: F,
) -> Result<T, RunnerError>
where
    F: FnOnce(&AtomicBool) -> Result<T, RunnerError> + Send + 'static,
    T: Send + 'static,
{
    let should_stop = Arc::new(AtomicBool::new(false));
    // With no room in the channel, a result that comes too late is dropped by the
    // thread that has it, and the files in it with it.
    let (sender, result) = mpsc::sync_channel(0);
    let thread = std::thread::spawn({
        let should_stop = Arc::clone(&should_stop);
        move || drop(sender.send(step(&should_stop)))
    });
    loop {
        match result.recv_timeout(POLL) {
            Ok(result) => {
                drop(thread.join());
                return result.map_err(|error| cutoff.error(done).unwrap_or(error));
            },
            Err(RecvTimeoutError::Timeout) => {},
            Err(RecvTimeoutError::Disconnected) => match thread.join() {
                Ok(()) => return Err(std::io::Error::other("a step had no result").into()),
                Err(panic) => std::panic::resume_unwind(panic),
            },
        }
        // The cutoff is the run's error, whatever this step's own is.
        if let Some(error) = cutoff.error(done) {
            should_stop.store(true, Ordering::SeqCst);
            drop(result);
            let told = Instant::now();
            while !thread.is_finished() {
                if told.elapsed() >= GRACE {
                    left.push(thread);
                    break;
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            return Err(error);
        }
    }
}

#[cfg(test)]
#[cfg(target_os = "linux")]
pub(crate) mod tests {
    use std::sync::mpsc::SyncSender;

    use super::*;
    use crate::JobDeadline;
    use crate::firecracker::FirecrackerError;
    use crate::work_dir::WorkDir;

    const DONE: &str = "the disk was built";

    impl Leftovers {
        /// What keeps each removal from its files while it is locked.
        pub(crate) fn gate(&self) -> Arc<std::sync::Mutex<()>> {
            Arc::clone(&self.gate)
        }
    }

    /// Leaves a step that holds no files, and ends once the sender is dropped.
    pub(crate) fn leave_bare_step(leftovers: &mut Leftovers) -> SyncSender<()> {
        let (release, released) = mpsc::sync_channel(0);
        let soon = Cutoff::sandboxed(None, JobDeadline::start(Duration::from_millis(50)));
        leftovers
            .run_bare_until(soon, DONE, move |_| {
                _ = released.recv();
                Ok(())
            })
            .unwrap_err();
        release
    }

    /// Leaves files that go once the sender is dropped, which sets the flag.
    pub(crate) fn leave_files(leftovers: &mut Leftovers) -> (SyncSender<()>, Arc<AtomicBool>) {
        struct Files(mpsc::Receiver<()>, Arc<AtomicBool>);
        impl Drop for Files {
            fn drop(&mut self) {
                _ = self.0.recv();
                self.1.store(true, Ordering::SeqCst);
            }
        }
        let (release, released) = mpsc::sync_channel(0);
        let gone = Arc::new(AtomicBool::new(false));
        let over = Cutoff::sandboxed(None, JobDeadline::start(Duration::ZERO));
        leftovers.discard(over, Files(released, Arc::clone(&gone)));
        (release, gone)
    }

    // Kills a caller that waits for a step that no flag ends, a step that is never told to stop, one
    // that nothing waits for, which then runs beside the next benchmark, and a wait for it that a stop
    // of the runner does not end.
    #[test]
    fn a_step_stuck_past_its_cutoff_is_left_for_the_next_to_wait_for() {
        for holds_files in [true, false] {
            let mut leftovers = Leftovers::default();
            let (release, released) = mpsc::sync_channel::<()>(0);
            let (told, was_told) = mpsc::sync_channel(1);
            let cutoff = Cutoff::sandboxed(None, JobDeadline::start(Duration::from_millis(50)));
            let step = move |should_stop: &AtomicBool| {
                while !should_stop.load(Ordering::SeqCst) {
                    std::thread::sleep(Duration::from_millis(1));
                }
                told.send(()).unwrap();
                _ = released.recv();
                Ok(())
            };

            let result = if holds_files {
                leftovers.run_until(cutoff, DONE, step)
            } else {
                leftovers.run_bare_until(cutoff, DONE, step)
            };

            let Err(RunnerError::Firecracker(FirecrackerError::NoTimeToBoot(message))) = result
            else {
                panic!("a step out of time fails with the timeout, got: {result:?}");
            };
            assert_eq!(
                message,
                "the timeout ran out before the disk was built (timeout 50ms)"
            );
            was_told.recv().unwrap();
            assert!(
                !leftovers.settle(|| true),
                "not waited for, holds files: {holds_files}"
            );
            drop(release);
            assert!(leftovers.settle(|| false), "no stop ended the wait");
            assert!(leftovers.are_gone());
        }
    }

    // Kills a caller that does not wait for a step that ends as soon as it is told to, or that tells it
    // only once its grace is over, and so removes the files that it still works on.
    #[test]
    fn a_step_that_ends_when_told_to_is_not_left() {
        /// A machine that stalls makes a few of them outlast their grace, not half of them.
        const STEPS: usize = 10;

        let left = (0..STEPS)
            .filter(|_| {
                let mut leftovers = Leftovers::default();
                let cutoff = Cutoff::sandboxed(None, JobDeadline::start(Duration::from_millis(10)));
                leftovers
                    .run_until(cutoff, DONE, |should_stop| {
                        while !should_stop.load(Ordering::SeqCst) {
                            std::thread::sleep(Duration::from_millis(1));
                        }
                        Ok(())
                    })
                    .unwrap_err();
                let left = !leftovers.are_gone();

                let started = Instant::now();
                assert!(
                    leftovers.settle(|| started.elapsed() > Duration::from_secs(30)),
                    "it was never told to end"
                );
                left
            })
            .count();

        assert!(left * 2 < STEPS, "{left} of {STEPS} steps were left");
    }

    // Kills a removal that a run's caller waits for past the cutoff, a runner that exits before a
    // removal is done, which leaves the files for good, and one whose exit waits for a step that
    // holds no files, also after a wait for it that was cut short.
    #[test]
    fn a_runner_that_exits_waits_for_its_files_alone() {
        let mut leftovers = Leftovers::default();
        let _never = leave_bare_step(&mut leftovers);
        let (release, gone) = leave_files(&mut leftovers);
        assert!(!leftovers.settle(|| true));

        assert!(!gone.load(Ordering::SeqCst));
        drop(release);
        drop(leftovers);
        assert!(gone.load(Ordering::SeqCst));
    }

    // Kills a removal that runs beside a step that still writes into the files, which leaves what the
    // step writes last for good, and a runner that is ready or exits before such a step has ended, also
    // when only the step knows of its files.
    #[test]
    fn the_files_of_a_step_that_is_left_go_once_it_ends() {
        let parent = tempfile::tempdir().unwrap();
        let count = || std::fs::read_dir(parent.path()).unwrap().count();
        for is_made_by_step in [false, true] {
            let mut leftovers = Leftovers::default();
            let (release, released) = mpsc::sync_channel::<()>(0);
            let path = parent.path().to_owned();
            let make = move || WorkDir::create_in(&crate::log::discard(), &path).unwrap();
            let dir = (!is_made_by_step).then(&make);
            let share = dir.clone();
            let (writes, begun) = mpsc::sync_channel(1);
            // Only now, since no step begins once the time is up, and the directory may take longer.
            let soon = Cutoff::sandboxed(None, JobDeadline::start(Duration::from_millis(50)));

            let left = leftovers.run_until(soon, DONE, move |_| {
                let dir = share.unwrap_or_else(make);
                writes.send(()).unwrap();
                _ = released.recv();
                std::fs::write(dir.path().join("last"), "")?;
                Ok(dir)
            });
            left.unwrap_err();
            begun.recv().unwrap();
            leftovers.discard(soon, dir);

            assert_eq!(count(), 1, "removed beside the step");
            assert!(!leftovers.settle(|| true), "ready beside the step");
            drop(release);
            drop(leftovers);
            assert_eq!(count(), 0, "made by the step: {is_made_by_step}");
        }
    }

    // Kills a cancel that ends no step, and an error of a step that the cancel ended, such as that of
    // a process that got the runner's own signal, reported as the step's.
    #[test]
    fn a_step_that_fails_after_a_cancel_was_canceled() {
        let canceled = Arc::new(AtomicBool::new(false));
        let cutoff = Cutoff::sandboxed(Some(&canceled), JobDeadline::start(Duration::MAX));
        let cancel = Arc::clone(&canceled);

        let result = Leftovers::default().run_until(cutoff, DONE, move |_| -> Result<(), _> {
            cancel.store(true, Ordering::SeqCst);
            Err(std::io::Error::from_raw_os_error(libc::ENOSPC).into())
        });

        assert!(
            matches!(
                result,
                Err(RunnerError::Firecracker(FirecrackerError::Cancelled))
            ),
            "{result:?}"
        );
    }

    // Kills a step that begins after the cutoff, such as a disk that is built for no VM.
    #[test]
    fn no_step_begins_after_the_cutoff() {
        let over = Cutoff::sandboxed(None, JobDeadline::start(Duration::ZERO));

        let result =
            Leftovers::default().run_until(over, DONE, |_| -> Result<(), _> { panic!("it began") });

        assert!(
            matches!(
                result,
                Err(RunnerError::Firecracker(FirecrackerError::NoTimeToBoot(_)))
            ),
            "{result:?}"
        );
    }

    // Kills a step's own error lost, and a step whose end is only seen at the next look, which makes
    // every run wait for it.
    #[test]
    fn a_step_in_time_gives_its_own_result_at_once() {
        /// Enough that a wait for the next look after each far outlasts them, on a slow machine too.
        const STEPS: u32 = 1000;
        let mut leftovers = Leftovers::default();
        let cutoff = Cutoff::sandboxed(None, JobDeadline::start(Duration::MAX));

        let failed = leftovers.run_until(cutoff, DONE, |_| -> Result<(), _> {
            Err(std::io::Error::from_raw_os_error(libc::ENOSPC).into())
        });
        let started = Instant::now();
        for _ in 0..STEPS {
            leftovers.run_until(cutoff, DONE, |_| Ok(())).unwrap();
        }
        let took = started.elapsed();

        assert!(matches!(failed, Err(RunnerError::Io(_))), "{failed:?}");
        assert!(took < POLL * STEPS / 2, "{STEPS} steps took {took:?}");
        assert!(leftovers.are_gone());
    }
}
