use std::time::{Duration, Instant};

/// A Job's timeout, which every iteration and every VM it boots draws from.
///
/// Kept as a start and a length rather than an `Instant`, which overflows on
/// the largest timeouts `runner run` accepts.
#[derive(Debug, Clone, Copy)]
pub struct JobDeadline {
    start: Instant,
    timeout: Duration,
}

impl JobDeadline {
    /// Starts the clock now.
    pub fn start(timeout: Duration) -> Self {
        Self {
            start: Instant::now(),
            timeout,
        }
    }

    /// A deadline whose whole `timeout` has just passed.
    #[cfg(test)]
    pub(crate) fn passed(timeout: Duration) -> Self {
        Self {
            start: Instant::now().checked_sub(timeout).unwrap(),
            timeout,
        }
    }

    pub fn started_at(&self) -> Instant {
        self.start
    }

    pub fn timeout(&self) -> Duration {
        self.timeout
    }

    /// Zero once the timeout has passed.
    pub fn remaining(&self) -> Duration {
        self.timeout.saturating_sub(self.start.elapsed())
    }

    /// The same start, `allowance` later.
    #[must_use]
    pub fn extended_by(&self, allowance: Duration) -> Self {
        Self {
            start: self.start,
            timeout: self.timeout.saturating_add(allowance),
        }
    }
}

/// What a test reads back from a timeout message.
#[cfg(test)]
pub(crate) mod timeout_message {
    use std::ops::RangeInclusive;
    use std::time::Duration;

    /// Asserts that `message` names a time in `left`, from the time left once
    /// the wait had begun to the time left just before it.
    pub(crate) fn assert_names_the_time_left(message: &str, left: RangeInclusive<Duration>) {
        // The rounding of a time under a second to one decimal place.
        let rounding = Duration::from_millis(1);
        assert!(
            time_named(message)
                .is_some_and(|had| had + rounding >= *left.start()
                    && had <= *left.end() + rounding),
            "expected a time in {left:?}, got: {message}"
        );
    }

    /// The time that `message` names, as `{:.1?}` prints it, just before "it
    /// had".
    pub(crate) fn time_named(message: &str) -> Option<Duration> {
        let (named, _) = message.split_once(" it had")?;
        let (_, named) = named.rsplit_once(' ')?;
        debug_duration(named)
    }

    fn debug_duration(named: &str) -> Option<Duration> {
        [("ns", 1e-9), ("µs", 1e-6), ("ms", 1e-3), ("s", 1.0)]
            .into_iter()
            .find_map(|(unit, secs)| {
                let value: f64 = named.strip_suffix(unit)?.parse().ok()?;
                Some(Duration::from_secs_f64(value * secs))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_extended_deadline_keeps_its_start() {
        // Kills an extension that restarts the clock, which gives a VM booted
        // late in its Job the whole allowance past the Job's timeout and more.
        let deadline = JobDeadline::start(Duration::from_millis(300));
        std::thread::sleep(Duration::from_millis(200));

        let remaining = deadline.extended_by(Duration::from_secs(1)).remaining();

        assert!(
            remaining <= Duration::from_millis(1100),
            "remaining {remaining:?}"
        );
    }

    #[test]
    fn the_largest_timeout_extends_without_overflow() {
        // Kills an addition that panics or wraps for `runner run`'s largest timeouts.
        let deadline = JobDeadline::start(Duration::MAX).extended_by(Duration::from_secs(5));

        assert_eq!(deadline.timeout(), Duration::MAX);
    }
}
