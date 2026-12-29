use std::sync::{Arc, Mutex, PoisonError};

use slog::{Drain, Logger, Never, OwnedKVList, Record};

/// Keeps the message of every line that is logged.
#[derive(Clone, Default)]
pub struct Lines(Arc<Mutex<Vec<String>>>);

impl Lines {
    pub fn logger(&self) -> Logger {
        Logger::root(self.clone(), slog::o!())
    }

    pub fn messages(&self) -> Vec<String> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

impl Drain for Lines {
    type Ok = ();
    type Err = Never;

    fn log(&self, record: &Record<'_>, _values: &OwnedKVList) -> Result<(), Never> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(record.msg().to_string());
        Ok(())
    }
}
