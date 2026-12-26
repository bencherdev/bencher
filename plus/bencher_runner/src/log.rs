use std::sync::{Arc, Mutex, PoisonError};

pub fn discard() -> slog::Logger {
    slog::Logger::root(slog::Discard, slog::o!())
}

/// Keeps the message and the fields of every record.
#[derive(Clone, Default)]
pub struct Messages(Arc<Mutex<Vec<(String, Fields)>>>);

#[derive(Default)]
struct Fields(Vec<(String, String)>);

impl slog::Serializer for Fields {
    fn emit_arguments(&mut self, key: slog::Key, val: &std::fmt::Arguments<'_>) -> slog::Result {
        self.0.push((key.to_string(), val.to_string()));
        Ok(())
    }
}

impl Messages {
    pub fn logger(&self) -> slog::Logger {
        slog::Logger::root(self.clone(), slog::o!())
    }

    pub fn contains(&self, msg: &str) -> bool {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .any(|(kept, _)| kept == msg)
    }

    /// The field `key` of the first record of `msg`.
    pub fn field(&self, msg: &str, key: &str) -> Option<String> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .find(|(kept, _)| kept == msg)
            .and_then(|(_, fields)| fields.0.iter().find(|(kept, _)| kept == key))
            .map(|(_, value)| value.clone())
    }

    pub fn count(&self, msg: &str) -> usize {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .filter(|(kept, _)| kept == msg)
            .count()
    }
}

impl slog::Drain for Messages {
    type Ok = ();
    type Err = slog::Never;

    fn log(
        &self,
        record: &slog::Record<'_>,
        _values: &slog::OwnedKVList,
    ) -> Result<(), slog::Never> {
        let mut fields = Fields::default();
        // Only a formatter fails, and this one does not.
        drop(slog::KV::serialize(&record.kv(), record, &mut fields));
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((record.msg().to_string(), fields));
        Ok(())
    }
}
