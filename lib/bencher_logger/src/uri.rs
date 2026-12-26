use std::fmt;

use slog::{Drain, FlushError, KV, Key, Level, Logger, OwnedKVList, Record, Serializer};

/// The key that Dropshot logs a request's URI under, on every line of the request.
const URI: &str = "uri";

/// `log`, with only the path of each request's URI: any query can hold a secret, as the one that
/// turns an alert digest off does.
pub fn without_queries(log: Logger) -> Logger {
    Logger::root(WithoutQueries(log), slog::o!())
}

struct WithoutQueries<D>(D);

impl<D> Drain for WithoutQueries<D>
where
    D: Drain,
{
    type Ok = D::Ok;
    type Err = D::Err;

    fn log(&self, record: &Record<'_>, values: &OwnedKVList) -> Result<D::Ok, D::Err> {
        let values = slog::o!(PathValues(values.clone()));
        self.0.log(record, &values.into())
    }

    fn is_enabled(&self, level: Level) -> bool {
        self.0.is_enabled(level)
    }

    fn flush(&self) -> Result<(), FlushError> {
        self.0.flush()
    }
}

/// A logger's values, with only the path of a URI.
struct PathValues(OwnedKVList);

impl KV for PathValues {
    fn serialize(&self, record: &Record<'_>, serializer: &mut dyn Serializer) -> slog::Result {
        self.0.serialize(record, &mut PathSerializer(serializer))
    }
}

struct PathSerializer<'a>(&'a mut dyn Serializer);

/// Hands each value on as its own type, which the trait's default would make text.
macro_rules! hand_on {
    ($($emit:ident($($value:ident: $type:ty)?),)*) => {
        $(fn $emit(&mut self, key: Key, $($value: $type)?) -> slog::Result {
            self.0.$emit(key, $($value)?)
        })*
    };
}

impl Serializer for PathSerializer<'_> {
    fn emit_str(&mut self, key: Key, val: &str) -> slog::Result {
        let name: &str = key.as_ref();
        let val = match val.split_once('?') {
            Some((path, _query)) if name == URI => path,
            _ => val,
        };
        self.0.emit_str(key, val)
    }

    hand_on! {
        emit_usize(val: usize),
        emit_isize(val: isize),
        emit_bool(val: bool),
        emit_char(val: char),
        emit_u8(val: u8),
        emit_i8(val: i8),
        emit_u16(val: u16),
        emit_i16(val: i16),
        emit_u32(val: u32),
        emit_i32(val: i32),
        emit_f32(val: f32),
        emit_u64(val: u64),
        emit_i64(val: i64),
        emit_f64(val: f64),
        emit_u128(val: u128),
        emit_i128(val: i128),
        emit_unit(),
        emit_none(),
        emit_arguments(val: &fmt::Arguments<'_>),
    }
}
