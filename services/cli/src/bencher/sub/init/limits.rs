//! How long each part of a run can take. An agent's shell stops a long command and drops what it
//! printed, so no call to a server goes on past these limits.

use tokio::time::{Duration, Instant};

/// How long a run waits that is in no terminal, since an agent's shell stops a long command.
const DEFAULT_WAIT: Duration = Duration::from_secs(100);
/// How long a run with a short wait still has to start a request.
const START: Duration = Duration::from_secs(15);
/// How long a run goes on past its wait to finish a setup whose code came in time.
const FINISH: Duration = Duration::from_secs(15);
/// How long a run asks at most before it ends, for what it then says.
const LAST_WORDS: Duration = Duration::from_secs(5);

/// The limits of 1 run. A run that waits until the setup is closed has none.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    started: Instant,
    wait: Option<Duration>,
}

impl Limits {
    pub fn new(started: Instant, wait: Option<Duration>, is_terminal: bool) -> Self {
        let default = (!is_terminal).then_some(DEFAULT_WAIT);
        Self {
            started,
            wait: wait.or(default),
        }
    }

    /// Whether the run opens the page and returns.
    pub fn is_brief(&self) -> bool {
        self.wait == Some(Duration::ZERO)
    }

    /// When the run stops to wait.
    pub fn wait(&self) -> Option<Instant> {
        self.wait.map(|wait| self.started + wait)
    }

    pub fn is_over(&self) -> bool {
        self.wait().is_some_and(|wait| Instant::now() >= wait)
    }

    /// When a request has to be there.
    pub fn start(&self) -> Option<Instant> {
        self.wait().map(|wait| wait.max(self.started + START))
    }

    /// When the run has ended in every case.
    pub fn finish(&self) -> Option<Instant> {
        self.start().map(|start| start + FINISH)
    }

    /// When a call has to be answered that the run can do without.
    pub fn call(&self) -> Instant {
        let call = Instant::now() + LAST_WORDS;
        self.finish().map_or(call, |finish| call.min(finish))
    }
}

#[cfg(test)]
mod tests {
    use tokio::time::{Duration, Instant, advance};

    use super::Limits;

    fn seconds(started: Instant, end: Option<Instant>) -> Option<u64> {
        end.map(|end| (end - started).as_secs())
    }

    // Kills a run that an agent's shell stops, one in a terminal that stops by itself, and one with
    // a short wait that has no time to begin.
    #[tokio::test(start_paused = true)]
    async fn a_run_has_its_limits() {
        let started = Instant::now();
        for (wait, is_terminal, [end, start, finish]) in [
            (None, true, [None; 3]),
            (None, false, [Some(100), Some(100), Some(115)]),
            (Some(5400), true, [Some(5400), Some(5400), Some(5415)]),
            (Some(20), false, [Some(20), Some(20), Some(35)]),
            (Some(0), true, [Some(0), Some(15), Some(30)]),
        ] {
            let limits = Limits::new(started, wait.map(Duration::from_secs), is_terminal);
            assert_eq!(seconds(started, limits.wait()), end);
            assert_eq!(seconds(started, limits.start()), start);
            assert_eq!(seconds(started, limits.finish()), finish);
            assert_eq!(limits.is_brief(), wait == Some(0));
            assert_eq!(limits.is_over(), wait == Some(0));
        }
    }

    // Kills a last call that keeps the run past its end.
    #[tokio::test(start_paused = true)]
    async fn the_last_calls_end_with_the_run() {
        let started = Instant::now();
        let limits = Limits::new(started, None, false);
        for (now, call, is_over) in [(0, 5, false), (100, 105, true), (112, 115, true)] {
            advance(started + Duration::from_secs(now) - Instant::now()).await;
            assert_eq!(seconds(started, Some(limits.call())), Some(call));
            assert_eq!(limits.is_over(), is_over);
        }
        let limits = Limits::new(started, None, true);
        assert_eq!(limits.call() - Instant::now(), Duration::from_secs(5));
    }
}
