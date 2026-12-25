use ordered_float::OrderedFloat;
#[cfg(feature = "wasm")]
use wasm_bindgen::prelude::wasm_bindgen;

use crate::{
    ResourceName,
    scale::{Extent, OWN_FACTOR, Scale, in_parentheses, symbol},
};

pub const NANOSECONDS: &str = "nanoseconds (ns)";
pub const SECONDS: &str = "seconds (s)";
pub const BYTES: &str = "bytes (B)";
pub const BYTES_PER_SECOND: &str = "bytes / second (B/s)";
pub const BITS_PER_SECOND: &str = "bits / second (b/s)";
pub const OPERATIONS_PER_SECOND: &str = "operations / second (ops/s)";
pub const CHARACTERS_PER_SECOND: &str = "characters / second (char/s)";
pub const CYCLES_PER_SECOND: &str = "cycles / second (Hz)";
pub const PERCENTAGE: &str = "percentage (%)";
pub const DECIBELS: &str = "decibels (dB)";

/// The units of every built-in measure, each once, in the order the measures are looked up.
pub const BUILT_IN_UNITS: &[&str] = &[
    NANOSECONDS,
    OPERATIONS_PER_SECOND,
    BYTES_PER_SECOND,
    "cycles",
    "allocations",
    "faults",
    BYTES,
    "references",
    "misses",
    "collects / 1000 operations",
    "collects",
    "operations",
    CHARACTERS_PER_SECOND,
    CYCLES_PER_SECOND,
    "deallocations",
    "grows",
    "shrinks",
    "branches",
    "instructions",
    PERCENTAGE,
    "switches",
    "errors",
    BITS_PER_SECOND,
    "retransmits",
    "packets",
    "blocks",
    "renders",
    "collections",
    SECONDS,
    "accesses",
    DECIBELS,
    "requests",
    "checks",
    "iterations",
    "iterations / second (iterations/s)",
    "timeouts",
    "responses",
    "connections",
    "layout shift score",
    "elements",
    "hits",
    "reads/writes",
    "events",
    "reads",
    "writes",
    "misses (reads)",
    "misses (writes)",
    "misses (%)",
    "hits (%)",
    "syscalls",
    "msec/usec/nsec",
    "nsec",
    "temporal locality count",
    "spatial loss count",
    "units",
    "lifetimes",
    "contexts",
    "suppressed errors",
    "suppressed contexts",
    "threads",
    "objects",
    "retains",
    "releases",
];

/// The units of every built-in measure, a line each.
#[cfg(feature = "wasm")]
#[wasm_bindgen]
pub fn built_in_units() -> String {
    BUILT_IN_UNITS.join("\n")
}

/// The powers of ten that values with no scale print in, largest first.
const POWERS: [(f64, &str); 5] = [
    (1e15, "x 1e15"),
    (1e12, "x 1e12"),
    (1e9, "x 1e9"),
    (1e6, "x 1e6"),
    (1e3, "x 1e3"),
];

/// The units that values which print together do so in.
#[derive(Debug, Clone)]
pub struct Units {
    factor: OrderedFloat<f64>,
    text: String,
    symbol: String,
}

impl Units {
    /// The units that every value of `extent` prints in, for a measure in `units` with `scale`.
    pub fn new(extent: Extent, units: &ResourceName, scale: &Scale) -> Self {
        let units = units.as_ref();
        if scale.is_empty() {
            return Self::power_of_ten(extent.min(), units);
        }
        let (factor, units) = scale.step_of(extent).map_or((OWN_FACTOR, units), |step| {
            (step.factor, step.units.as_ref())
        });
        Self {
            factor,
            text: units.to_owned(),
            symbol: symbol(units).to_owned(),
        }
    }

    /// The largest power of ten that `min` reaches. Units with nothing in parentheses have no
    /// symbol.
    fn power_of_ten(min: f64, units: &str) -> Self {
        let symbol = in_parentheses(units);
        if let Some((factor, power)) = POWERS.into_iter().find(|(factor, _)| *factor <= min) {
            Self {
                factor: OrderedFloat(factor),
                text: format!("{units} {power}"),
                symbol: symbol
                    .map_or_else(|| power.to_owned(), |symbol| format!("{symbol} {power}")),
            }
        } else {
            Self {
                factor: OWN_FACTOR,
                text: units.to_owned(),
                symbol: symbol.unwrap_or_default().to_owned(),
            }
        }
    }

    pub fn scale_factor(&self) -> OrderedFloat<f64> {
        self.factor
    }

    pub fn scale_units(&self) -> &str {
        &self.text
    }

    pub fn scale_units_symbol(&self) -> &str {
        &self.symbol
    }

    pub fn format_float(number: f64) -> String {
        Self::format_number(number, false)
    }

    pub fn format_number(number: f64, trim_decimal: bool) -> String {
        format_number(number, trim_decimal)
    }

    /// `number` to `decimals` places, its whole part grouped by thousands. A negative number
    /// that rounds to zero prints as zero.
    pub fn format_decimals(number: f64, decimals: usize) -> String {
        let formatted = format_decimals(number, decimals, false);
        if let Some(unsigned) = formatted.strip_prefix('-')
            && unsigned.bytes().all(|byte| matches!(byte, b'0' | b'.'))
        {
            unsigned.to_owned()
        } else {
            formatted
        }
    }
}

enum Position {
    Whole(usize),
    Point,
    Decimal,
}

fn format_number(number: f64, trim_decimal: bool) -> String {
    format_decimals(number, 2, trim_decimal)
}

fn format_decimals(number: f64, decimals: usize, trim_decimal: bool) -> String {
    let mut number_str = String::new();
    // With no decimals the first character is the ones digit, as if just past the point.
    let mut position = if decimals == 0 {
        Position::Point
    } else {
        Position::Decimal
    };
    for c in format!("{:.decimals$}", number.abs()).chars().rev() {
        match position {
            Position::Whole(place) => {
                if place % 3 == 0 {
                    number_str.push(',');
                }
                position = Position::Whole(place + 1);
            },
            Position::Point => {
                position = Position::Whole(1);
            },
            Position::Decimal => {
                if c == '.' {
                    position = Position::Point;
                }
            },
        }
        number_str.push(c);
    }
    if number < 0.0 {
        number_str.push('-');
    }
    if trim_decimal && number_str.starts_with("00.") {
        number_str
            .chars()
            .collect::<Vec<_>>()
            .into_iter()
            .skip(3)
            .rev()
            .collect()
    } else {
        number_str.chars().rev().collect()
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::Units;

    // The whole part groups by thousands at any number of decimals, none included, and a
    // negative number keeps its sign unless it rounds to zero.
    #[test]
    fn format_decimals_groups_the_whole_part() {
        for (number, decimals, formatted) in [
            (1_234_567.891, 0, "1,234,568"),
            (999.6, 0, "1,000"),
            (12.0, 0, "12"),
            (1_234.5, 4, "1,234.5000"),
            (-1_234_567.000_42, 5, "-1,234,567.00042"),
            (0.004_2, 4, "0.0042"),
            (-0.004_2, 3, "-0.004"),
            (-0.004_2, 2, "0.00"),
            (-0.4, 0, "0"),
        ] {
            assert_eq!(
                Units::format_decimals(number, decimals),
                formatted,
                "{number} to {decimals}"
            );
        }
    }
}
