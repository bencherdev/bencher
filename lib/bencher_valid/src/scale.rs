use std::{collections::HashMap, fmt, ops::BitOr, str::FromStr};

use ordered_float::OrderedFloat;
#[cfg(feature = "schema")]
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{
    ResourceName,
    units::{
        BITS_PER_SECOND, BYTES, BYTES_PER_SECOND, CHARACTERS_PER_SECOND, CYCLES_PER_SECOND,
        NANOSECONDS, OPERATIONS_PER_SECOND, SECONDS,
    },
};

/// The factor of the measure's own units, which no step takes.
pub(crate) const OWN_FACTOR: OrderedFloat<f64> = OrderedFloat(1.0);

/// The units a measure's values print in besides its own, as steps in the order of their factors.
/// With no steps, a value prints in the measure's own units alone.
#[typeshare::typeshare]
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(try_from = "Vec<ScaleStep>")]
#[cfg_attr(feature = "db", derive(diesel::FromSqlRow, diesel::AsExpression))]
#[cfg_attr(feature = "db", diesel(sql_type = diesel::sql_types::Text))]
pub struct Scale(#[cfg_attr(feature = "schema", schemars(length(max = 8)))] Vec<ScaleStep>);

/// A step of a scale, which a value prints in from 1 of its units.
#[typeshare::typeshare]
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct ScaleStep {
    /// How many of the measure's own units make 1 of the step's.
    /// Must be above 0, not 1, and listed once.
    pub factor: OrderedFloat<f64>,
    /// The units of the step, whose symbol is what is in the parentheses, else the whole text.
    /// Maximum length is 64 characters.
    pub units: ResourceName,
}

#[derive(Debug, thiserror::Error)]
pub enum ScaleError {
    #[error("Failed to parse scale: {0}")]
    Json(serde_json::Error),
    #[error("A scale has at most {max} steps, found {0}", max = Scale::MAX_STEPS)]
    Steps(usize),
    #[error("Invalid scale factor: {0}. It must be above 0 and not 1.")]
    Factor(f64),
    #[error("Two steps of the scale have the same factor: {0}")]
    SameFactor(f64),
    #[error("Two units of the scale print with the same symbol: {0} and {1}")]
    SameSymbol(ResourceName, ResourceName),
}

#[cfg(feature = "db")]
crate::typed_string!(Scale);

impl TryFrom<Vec<ScaleStep>> for Scale {
    type Error = ScaleError;

    fn try_from(mut steps: Vec<ScaleStep>) -> Result<Self, Self::Error> {
        if steps.len() > Self::MAX_STEPS {
            return Err(ScaleError::Steps(steps.len()));
        }
        steps.sort_by_key(|step| step.factor);
        let mut last = None;
        let mut symbols = HashMap::new();
        for ScaleStep { factor, units } in &steps {
            if !factor.is_finite() || factor.0 <= 0.0 || *factor == OWN_FACTOR {
                return Err(ScaleError::Factor(factor.0));
            }
            if last.replace(factor) == Some(factor) {
                return Err(ScaleError::SameFactor(factor.0));
            }
            if let Some(same) = symbols.insert(short_symbol(units), units) {
                return Err(ScaleError::SameSymbol(same.clone(), units.clone()));
            }
        }
        Ok(Self(steps))
    }
}

impl From<Scale> for Vec<ScaleStep> {
    fn from(scale: Scale) -> Self {
        scale.0
    }
}

impl FromStr for Scale {
    type Err = ScaleError;

    fn from_str(scale: &str) -> Result<Self, Self::Err> {
        serde_json::from_str(scale).map_err(ScaleError::Json)
    }
}

impl fmt::Display for Scale {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&serde_json::to_string(self).map_err(|_err| fmt::Error)?)
    }
}

impl Scale {
    pub const MAX_STEPS: usize = 8;

    /// The default scale of a measure in `units`, by their exact text, with no steps for units
    /// that have none.
    pub fn for_units(units: &ResourceName) -> Self {
        Self(
            default_steps(units.as_ref())
                .iter()
                .filter_map(|(factor, units)| {
                    Some(ScaleStep {
                        factor: OrderedFloat(*factor),
                        units: units.parse().ok()?,
                    })
                })
                .collect(),
        )
    }

    /// Refuse a step that prints with the same symbol as the measure's own `units`.
    pub fn check(&self, units: &ResourceName) -> Result<(), ScaleError> {
        let symbol = short_symbol(units);
        match self
            .0
            .iter()
            .find(|step| short_symbol(&step.units) == symbol)
        {
            Some(step) => Err(ScaleError::SameSymbol(units.clone(), step.units.clone())),
            None => Ok(()),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The step that every value of `extent` prints in, or `None` for the measure's own units.
    /// One under 1 takes the largest of them, and any other the smallest.
    pub(crate) fn step_of(&self, Extent { min, size }: Extent) -> Option<&ScaleStep> {
        self.step(if size < 1.0 { size } else { min.max(1.0) })
    }

    /// The largest step that `size` holds at least 1 of, else the smallest, or `None` for the
    /// measure's own units, which are the step at 1 and the one that 0 prints in.
    fn step(&self, size: f64) -> Option<&ScaleStep> {
        let reached = self.0.iter().rfind(|step| step.factor.0 <= size);
        if size == 0.0 {
            None
        } else if size < 1.0 {
            reached.or_else(|| self.0.first().filter(|step| step.factor.0 < 1.0))
        } else {
            reached.filter(|step| step.factor.0 > 1.0)
        }
    }
}

/// The smallest of the values that print in one step, and the size of the largest.
#[derive(Debug, Clone, Copy)]
pub struct Extent {
    min: f64,
    size: f64,
}

impl Extent {
    /// The extent of `value` and every other one that prints beside it.
    pub fn new<T>(value: f64, others: T) -> Self
    where
        T: IntoIterator<Item = f64>,
    {
        others
            .into_iter()
            .map(Self::from)
            .fold(value.into(), BitOr::bitor)
    }

    pub(crate) fn min(self) -> f64 {
        self.min
    }
}

impl From<f64> for Extent {
    fn from(value: f64) -> Self {
        Self {
            min: value,
            size: value.abs(),
        }
    }
}

impl BitOr for Extent {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self {
        Self {
            min: self.min.min(rhs.min),
            size: self.size.max(rhs.size),
        }
    }
}

/// The symbol of `units`: what is in their parentheses, else the whole text.
pub(crate) fn symbol(units: &str) -> &str {
    in_parentheses(units)
        .map(str::trim)
        .filter(|symbol| !symbol.is_empty())
        .unwrap_or(units)
}

/// The text in the first parentheses of `units`, if they have any.
pub(crate) fn in_parentheses(units: &str) -> Option<&str> {
    let (_, delimited) = units.split_once('(')?;
    let (text, _) = delimited.split_once(')')?;
    Some(text)
}

/// The most characters of a symbol that always print.
const SHORT_SYMBOL: usize = 5;

/// The symbol as it prints where it has no room, so that two that differ here never print the
/// same.
fn short_symbol(units: &ResourceName) -> String {
    let symbol = symbol(units.as_ref());
    if symbol.chars().count() > SHORT_SYMBOL {
        symbol.chars().take(SHORT_SYMBOL - 1).chain(['…']).collect()
    } else {
        symbol.to_owned()
    }
}

fn default_steps(units: &str) -> &'static [(f64, &'static str)] {
    match units {
        NANOSECONDS => &[
            (1e3, "microseconds (µs)"),
            (1e6, "milliseconds (ms)"),
            (1e9, SECONDS),
            (60e9, "minutes (m)"),
            (3_600e9, "hours (h)"),
        ],
        SECONDS => &[
            (1e-9, NANOSECONDS),
            (1e-6, "microseconds (µs)"),
            (1e-3, "milliseconds (ms)"),
            (60.0, "minutes (m)"),
            (3_600.0, "hours (h)"),
        ],
        BYTES => &[
            (1e3, "kilobytes (KB)"),
            (1e6, "megabytes (MB)"),
            (1e9, "gigabytes (GB)"),
            (1e12, "terabytes (TB)"),
            (1e15, "petabytes (PB)"),
        ],
        BYTES_PER_SECOND => &[
            (1e3, "kilobytes / second (KB/s)"),
            (1e6, "megabytes / second (MB/s)"),
            (1e9, "gigabytes / second (GB/s)"),
            (1e12, "terabytes / second (TB/s)"),
            (1e15, "petabytes / second (PB/s)"),
        ],
        BITS_PER_SECOND => &[
            (1e3, "kilobits / second (Kb/s)"),
            (1e6, "megabits / second (Mb/s)"),
            (1e9, "gigabits / second (Gb/s)"),
            (1e12, "terabits / second (Tb/s)"),
        ],
        OPERATIONS_PER_SECOND => &[
            (1e3, "thousand operations / second (Kops/s)"),
            (1e6, "million operations / second (Mops/s)"),
            (1e9, "billion operations / second (Gops/s)"),
        ],
        CHARACTERS_PER_SECOND => &[
            (1e3, "thousand characters / second (Kchar/s)"),
            (1e6, "million characters / second (Mchar/s)"),
            (1e9, "billion characters / second (Gchar/s)"),
        ],
        CYCLES_PER_SECOND => &[
            (1e3, "kilohertz (kHz)"),
            (1e6, "megahertz (MHz)"),
            (1e9, "gigahertz (GHz)"),
        ],
        _ => &[],
    }
}

#[cfg(test)]
mod tests {
    use ordered_float::OrderedFloat;
    use pretty_assertions::assert_eq;
    use serde::Deserialize;

    use super::{Extent, OWN_FACTOR, Scale, ScaleError, ScaleStep};
    use crate::{ResourceName, Units};

    /// The vectors that this crate and the console both run.
    #[derive(Deserialize)]
    struct Vectors {
        defaults: Vec<DefaultScale>,
        steps: Vec<StepChoice>,
    }

    #[derive(Deserialize)]
    struct DefaultScale {
        units: ResourceName,
        scale: Scale,
    }

    #[derive(Deserialize)]
    struct StepChoice {
        name: String,
        units: ResourceName,
        scale: Scale,
        sizes: Vec<SizeStep>,
    }

    #[derive(Deserialize)]
    struct SizeStep {
        size: f64,
        factor: OrderedFloat<f64>,
    }

    fn vectors() -> Vectors {
        serde_json::from_str(include_str!("scale.json")).unwrap()
    }

    fn scale(steps: &[(f64, &str)]) -> Result<Scale, ScaleError> {
        steps
            .iter()
            .map(|(factor, units)| step(*factor, units))
            .collect::<Vec<_>>()
            .try_into()
    }

    fn step(factor: f64, units: &str) -> ScaleStep {
        ScaleStep {
            factor: OrderedFloat(factor),
            units: units.parse().unwrap(),
        }
    }

    // Kills a default step whose factor or units drift from the console's, a default that a
    // measure in its units would refuse, and a default guessed for units near one that has it.
    #[test]
    fn each_default_scale_is_the_vectors() {
        for DefaultScale { units, scale } in vectors().defaults {
            assert_eq!(Scale::for_units(&units), scale, "{units}");
            scale.check(&units).unwrap();
        }
    }

    // Kills a step taken before 1 of it or after, one past the last, an own unit that never
    // prints, and a 0 that prints in the smallest step.
    #[test]
    fn each_size_takes_the_step_of_the_vectors() {
        for StepChoice {
            name,
            units,
            scale,
            sizes,
        } in vectors().steps
        {
            scale.check(&units).unwrap();
            for SizeStep { size, factor } in sizes {
                assert_eq!(
                    scale.step(size).map_or(OWN_FACTOR, |step| step.factor),
                    factor,
                    "{name}: {size}"
                );
            }
        }
    }

    // Kills a column of seconds in nanoseconds for a limit at or under 0, one in a step that
    // its largest value has under 1 of, and one whose sign picks its step under 1.
    #[test]
    fn a_column_takes_a_step_under_1_only_when_all_of_it_is_under_1() {
        let seconds = "seconds (s)".parse().unwrap();
        let scale = Scale::for_units(&seconds);
        for (values, symbol) in [
            (&[0.003][..], "ms"),
            (&[0.003, 0.0], "ms"),
            (&[-0.003, 0.000_004], "ms"),
            (&[-0.000_003, -0.000_004], "µs"),
            (&[0.000_004, 0.5], "ms"),
            (&[0.0], "s"),
            (&[0.0, 0.0], "s"),
            (&[0.003, 1.0], "s"),
            (&[0.003, 100.0], "s"),
            (&[5.0, -0.1], "s"),
            (&[-0.5, -1.0], "s"),
            (&[-7_200.0, -3_600.0], "s"),
            (&[61.0, 7_200.0], "m"),
            (&[7_200.0, 61.0], "m"),
        ] {
            let (first, rest) = values.split_first().unwrap();
            let extent = Extent::new(*first, rest.iter().copied());
            let units = Units::new(extent, &seconds, &scale);
            assert_eq!(units.scale_units_symbol(), symbol, "{values:?}");
        }
    }

    // Kills a symbol dropped from a step or from units beside steps, and a scale of no steps
    // that prints other than in powers of ten.
    #[test]
    fn units_with_no_parentheses_print_whole_beside_steps() {
        let units: ResourceName = "ops/sec".parse().unwrap();
        let steps = scale(&[(1e3, "Kops/sec"), (1e6, "millions ()")]).unwrap();
        let none = scale(&[]).unwrap();
        for (size, scale, units_text, symbol) in [
            (5.0, &steps, "ops/sec", "ops/sec"),
            (5e3, &steps, "Kops/sec", "Kops/sec"),
            (5e6, &steps, "millions ()", "millions ()"),
            (5.0, &none, "ops/sec", ""),
            (5e3, &none, "ops/sec x 1e3", "x 1e3"),
        ] {
            let printed = Units::new(size.into(), &units, scale);
            assert_eq!(
                (printed.scale_units(), printed.scale_units_symbol()),
                (units_text, symbol),
                "{size}"
            );
        }
    }

    // Kills a limit that is off by one or missing, and steps kept in the order they were sent.
    #[test]
    fn a_scale_is_refused_past_its_limits_and_put_in_order() {
        let eight = [
            (8.0, "h"),
            (7.0, "g"),
            (6.0, "f"),
            (5.0, "e"),
            (4.0, "d"),
            (3.0, "c"),
            (2.0, "b"),
            (0.5, "a"),
        ];
        assert_eq!(
            scale(&eight).unwrap().to_string(),
            r#"[{"factor":0.5,"units":"a"},{"factor":2.0,"units":"b"},{"factor":3.0,"units":"c"},{"factor":4.0,"units":"d"},{"factor":5.0,"units":"e"},{"factor":6.0,"units":"f"},{"factor":7.0,"units":"g"},{"factor":8.0,"units":"h"}]"#
        );
        let nine = [&eight[..], &[(9.0, "i")]].concat();
        assert!(matches!(scale(&nine), Err(ScaleError::Steps(9))));
        for factor in [0.0, -0.0, -5.0, 1.0] {
            assert!(
                matches!(scale(&[(factor, "KB")]), Err(ScaleError::Factor(_))),
                "{factor}"
            );
        }
        assert!(matches!(
            scale(&[(5.0, "a"), (7.0, "b"), (5.0, "c")]),
            Err(ScaleError::SameFactor(5.0))
        ));
        for json in [
            r#"[{"factor": 1e999, "units": "KB"}]"#,
            r#"[{"factor": 1000, "units": ""}]"#,
            r#"[{"factor": 1000}]"#,
            r#"[{"factor": null, "units": "KB"}]"#,
            r#"{"factor": 1000, "units": "KB"}"#,
            "null",
        ] {
            json.parse::<Scale>().unwrap_err();
        }
    }

    // Kills two units that print the same, whole or cut to 5 characters, and a scale refused for
    // symbols that differ within them.
    #[test]
    fn no_two_units_print_the_same_symbol() {
        for (first, second, same) in [
            ("megabytes (MB)", "mebibytes (MB)", true),
            ("megabytes (MB)", "MB", true),
            ("megabytes (MB)", "megabytes ( MB )", true),
            ("megabytes (MB)", "megabits (Mb)", false),
            ("instructions", "instances", true),
            ("instructions", "inst…", true),
            ("Kchar/s", "Kchars", true),
            ("Kchar/s", "Mchar/s", false),
            ("abcde", "abcdef", false),
            ("abcde", "abcdf", false),
        ] {
            let pair = scale(&[(10.0, first), (100.0, second)]);
            assert_eq!(
                matches!(pair, Err(ScaleError::SameSymbol(_, _))),
                same,
                "{first} and {second}"
            );
            let own = scale(&[(10.0, second)])
                .unwrap()
                .check(&first.parse().unwrap());
            assert_eq!(own.is_err(), same, "{second} of {first}");
        }
    }
}
