use crate::ChangepointError;

/// The work of an analysis, which its caller can stop before each step.
pub struct Work<'a> {
    stop: &'a mut dyn FnMut(u64) -> bool,
}

/// Why an analysis ended with no result.
#[derive(Debug)]
pub enum Halt {
    Stopped,
    Failed(ChangepointError),
}

impl From<ChangepointError> for Halt {
    fn from(error: ChangepointError) -> Self {
        Self::Failed(error)
    }
}

impl<'a> Work<'a> {
    pub fn new(stop: &'a mut dyn FnMut(u64) -> bool) -> Self {
        Self { stop }
    }

    /// Ask for a step of this much work.
    pub fn step(&mut self, work: usize) -> Result<(), Halt> {
        if (self.stop)(u64::try_from(work).unwrap_or(u64::MAX)) {
            Err(Halt::Stopped)
        } else {
            Ok(())
        }
    }
}
