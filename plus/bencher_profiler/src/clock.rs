use std::time::{Duration, Instant};

/// How much work goes between 2 looks at the time.
const WORK: u32 = 1024;

/// Tells a reader when its time is up, cheaply enough to ask for each symbol.
#[derive(Debug, Clone)]
pub(crate) struct Clock {
    deadline: Instant,
    left: u32,
    is_up: bool,
}

impl Clock {
    pub(crate) fn new(limit: Duration) -> Self {
        Self {
            deadline: Instant::now() + limit,
            left: 0,
            is_up: false,
        }
    }

    /// A clock whose time is up once it was asked `asks` times.
    #[cfg(test)]
    pub(crate) fn up_after(asks: u32) -> Self {
        Self {
            left: asks,
            ..Self::new(Duration::ZERO)
        }
    }

    /// How often it was asked since it first said that the time was up.
    #[cfg(all(test, target_arch = "x86_64"))]
    pub(crate) fn asked_since_up(&self) -> u32 {
        assert!(self.is_up, "the time was never up");
        WORK - self.left
    }

    /// Whether the time is up, asked before each small piece of work.
    pub(crate) fn is_up(&mut self) -> bool {
        if self.left == 0 {
            self.left = WORK;
            self.is_up |= Instant::now() >= self.deadline;
        }
        self.left -= 1;
        self.is_up
    }
}
