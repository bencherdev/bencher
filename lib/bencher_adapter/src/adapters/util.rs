use std::{borrow::Cow, fmt, str::FromStr};

use bencher_json::BenchmarkName;
use nom::{
    IResult, Parser,
    branch::alt,
    bytes::complete::tag,
    character::complete::digit1,
    combinator::{map, map_res},
    error::ErrorKind as NomErrorKind,
    multi::fold_many1,
};
use ordered_float::OrderedFloat;
use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive as _;
use serde::{
    Deserialize, Deserializer,
    de::{self, Visitor},
};

use crate::AdapterError;

pub type NomError = nom::Err<nom::error::Error<String>>;

pub fn nom_error<T>(input: T) -> NomError
where
    T: Into<String>,
{
    nom::Err::Error(nom::error::make_error(input.into(), NomErrorKind::Tag))
}

pub fn latency_as_nanos<T>(time: T, units: Units) -> OrderedFloat<f64>
where
    T: Into<Time>,
{
    (time.into().as_f64() * units.as_nanos()).into()
}

pub fn throughput_as_secs<T>(time: T, units: Units) -> OrderedFloat<f64>
where
    T: Into<Time>,
{
    (time.into().as_f64() / units.as_secs()).into()
}

#[derive(Clone, Copy)]
pub enum Time {
    UInt64(u64),
    Float64(f64),
    Decimal(Decimal),
}

impl From<u64> for Time {
    fn from(int: u64) -> Self {
        Self::UInt64(int)
    }
}

impl From<f64> for Time {
    fn from(float: f64) -> Self {
        Self::Float64(float)
    }
}

impl From<OrderedFloat<f64>> for Time {
    fn from(float: OrderedFloat<f64>) -> Self {
        Self::Float64(float.into_inner())
    }
}

impl From<Decimal> for Time {
    fn from(decimal: Decimal) -> Self {
        Self::Decimal(decimal)
    }
}

impl Time {
    #[expect(
        clippy::cast_precision_loss,
        reason = "u64 time value cast to f64 for conversion"
    )]
    fn as_f64(&self) -> f64 {
        match self {
            Self::UInt64(int) => *int as f64,
            Self::Float64(float) => *float,
            Self::Decimal(decimal) => decimal.to_f64().unwrap_or_default(),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Units {
    Pico,
    Nano,
    Micro,
    Milli,
    Sec,
}

impl Units {
    pub fn as_nanos(self) -> f64 {
        match self {
            Self::Pico => 1.0 / 1_000.0,
            Self::Nano => 1.0,
            Self::Micro => 1_000.0,
            Self::Milli => 1_000_000.0,
            Self::Sec => 1_000_000_000.0,
        }
    }

    pub fn as_secs(self) -> f64 {
        match self {
            Self::Pico => 1.0 / 1_000_000_000_000.0,
            Self::Nano => 1.0 / 1_000_000_000.0,
            Self::Micro => 1.0 / 1_000_000.0,
            Self::Milli => 1.0 / 1_000.0,
            Self::Sec => 1.0,
        }
    }
}

pub fn parse_units(input: &str) -> IResult<&str, Units> {
    alt((
        map(tag("ps"), |_| Units::Pico),
        map(tag("ns"), |_| Units::Nano),
        map(tag("μs"), |_| Units::Micro),
        map(tag("µs"), |_| Units::Micro),
        map(tag("us"), |_| Units::Micro),
        map(tag("ms"), |_| Units::Milli),
        map(tag("s"), |_| Units::Sec),
    ))
    .parse(input)
}

impl FromStr for Units {
    type Err = AdapterError;

    fn from_str(units_str: &str) -> Result<Self, Self::Err> {
        #[expect(
            clippy::map_err_ignore,
            reason = "nom error replaced with domain-specific error"
        )]
        let (remainder, units) =
            parse_units(units_str).map_err(|_| Self::Err::BenchmarkUnits(units_str.into()))?;
        if remainder.is_empty() {
            Ok(units)
        } else {
            Err(AdapterError::BenchmarkUnits(units_str.into()))
        }
    }
}

impl<'de> Deserialize<'de> for Units {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        deserializer.deserialize_str(UnitsVisitor)
    }
}

struct UnitsVisitor;

impl Visitor<'_> for UnitsVisitor {
    type Value = Units;

    fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
        formatter.write_str("a standard unit abbreviation")
    }

    fn visit_str<E>(self, v: &str) -> Result<Self::Value, E>
    where
        E: de::Error,
    {
        v.parse().map_err(E::custom)
    }
}

pub fn parse_number_as_f64(input: &str) -> IResult<&str, f64> {
    // It is important to try to parse as a float first,
    // in order to avoid a false positive when parsing an integer.
    map_res(alt((parse_float, parse_int)), into_number).parse(input)
}

pub fn parse_u64(input: &str) -> IResult<&str, u64> {
    map_res(parse_int, into_number).parse(input)
}

pub fn parse_f64(input: &str) -> IResult<&str, f64> {
    map_res(parse_float, into_number).parse(input)
}

pub fn parse_int(input: &str) -> IResult<&str, Vec<&str>> {
    fold_many1(
        alt((digit1, tag(","))),
        Vec::new,
        |mut int_chars, int_char| {
            if int_char != "," {
                int_chars.push(int_char);
            }
            int_chars
        },
    )
    .parse(input)
}

pub fn parse_float(input: &str) -> IResult<&str, Vec<&str>> {
    fold_many1(
        alt((digit1, tag("."), tag(","))),
        Vec::new,
        |mut float_chars, float_char| {
            if float_char != "," {
                float_chars.push(float_char);
            }
            float_chars
        },
    )
    .parse(input)
}

pub fn into_number<T>(input: Vec<&str>) -> Result<T, nom::Err<nom::error::Error<&str>>>
where
    T: FromStr,
{
    let mut number = String::new();
    for digit in input {
        number.push_str(digit);
    }

    T::from_str(&number)
        .map_err(|_e| nom::Err::Error(nom::error::make_error("\0", NomErrorKind::Tag)))
}

pub fn parse_benchmark_name_chars(name_chars: &[char]) -> Result<BenchmarkName, NomError> {
    let name: String = name_chars.iter().collect();
    parse_benchmark_name(&name)
}

/// The shortest text that `tail` parses the rest of the input after, and what `tail` parses, where
/// `tail` must start with `space1`.
///
/// `space1` takes the rest of a run of spaces and tabs, so a `tail` that parses from inside a run
/// also parses from its start. `tail` is thus tried once for each run and not for each character,
/// which keeps the cost of a line linear in its length.
pub fn parse_until_spaced<'i, O, P>(
    mut tail: P,
) -> impl FnMut(&'i str) -> IResult<&'i str, (&'i str, O)>
where
    P: Parser<&'i str, Output = O, Error = nom::error::Error<&'i str>>,
{
    move |input| {
        let mut in_run = false;
        for (index, character) in input.char_indices() {
            let starts_run = !in_run && matches!(character, ' ' | '\t');
            in_run = matches!(character, ' ' | '\t');
            if starts_run
                && let Some((text, rest)) = input.split_at_checked(index)
                && let Ok((remainder, output)) = tail.parse(rest)
            {
                return Ok((remainder, (text, output)));
            }
        }
        Err(nom::Err::Error(nom::error::make_error(
            input,
            NomErrorKind::ManyTill,
        )))
    }
}

/// The benchmark name that `parts` make with `separator` between them, or `None` when it is not a
/// valid name.
///
/// It stops at the part that makes the name too long, so that a long part which many benchmarks
/// share is not copied for each of them.
pub fn join_benchmark_name<'a, I>(parts: I, separator: &str) -> Option<BenchmarkName>
where
    I: IntoIterator<Item = &'a str>,
{
    let mut name = String::new();
    for (index, part) in parts.into_iter().enumerate() {
        let separator = if index > 0 { separator } else { "" };
        if name.len() + separator.len() + part.len() > BenchmarkName::MAX_LEN {
            return None;
        }
        name.push_str(separator);
        name.push_str(part);
    }
    BenchmarkName::try_from(name).ok()
}

pub fn parse_benchmark_name(name: &str) -> Result<BenchmarkName, NomError> {
    if let Ok(benchmark_name) = name.parse() {
        Ok(benchmark_name)
    } else {
        Err(nom_error(name))
    }
}

/// The input without its ANSI escape codes, borrowed when it holds no control character but a
/// line feed, which stripping would keep as is.
pub fn without_ansi_escapes(input: &str) -> Cow<'_, str> {
    if input.contains(|c: char| c != '\n' && c.is_control()) {
        Cow::Owned(strip_ansi_escapes::strip_str(input))
    } else {
        Cow::Borrowed(input)
    }
}

#[cfg(test)]
mod test_without_ansi_escapes {
    use std::borrow::Cow;

    use pretty_assertions::assert_eq;

    use super::without_ansi_escapes;

    /// Kills a fast path that keeps a character the stripper drops, or that strips plain text.
    #[test]
    fn without_ansi_escapes_strips_as_the_stripper() {
        for input in [
            "",
            "bench::group::id\n  Instructions: 1\n",
            "fib x 3 ops/sec ±0.5%\n",
        ] {
            assert!(
                matches!(without_ansi_escapes(input), Cow::Borrowed(_)),
                "{input:?}"
            );
        }
        for input in [
            "",
            "bench::group::id\n  Instructions: 1\n",
            "fib x 3 ops/sec ±0.5% 1 µs\n",
            "tab\there\n",
            "carriage return\r\n",
            "delete\u{7f}\n",
            "next line\u{85}\n",
            "\u{1b}[1mbold\u{1b}[0m\n",
        ] {
            assert_eq!(
                without_ansi_escapes(input),
                strip_ansi_escapes::strip_str(input),
                "{input:?}"
            );
        }
    }
}

#[cfg(test)]
mod test_parse_until_spaced {
    use std::cell::Cell;

    use hegel::{Generator as _, TestCase, generators as gs};
    use nom::{
        IResult, Parser as _,
        branch::alt,
        bytes::complete::tag,
        character::complete::{anychar, space1},
        combinator::{eof, recognize},
        multi::many_till,
    };
    use pretty_assertions::assert_eq;

    use super::parse_until_spaced;

    /// A tail with a second run in it, and either an end of the line or none.
    fn tail(input: &str) -> IResult<&str, &str> {
        recognize((space1, tag("x"), space1, alt((tag("1"), tag("\u{e9}"))))).parse(input)
    }

    fn tail_to_end(input: &str) -> IResult<&str, &str> {
        recognize((tail, eof)).parse(input)
    }

    /// The combinator that tries its tail at each character, as the model.
    fn at_each_character<'i>(
        tail: fn(&'i str) -> IResult<&'i str, &'i str>,
        input: &'i str,
    ) -> Option<(&'i str, (String, &'i str))> {
        let (remainder, (text, output)) = many_till(anychar, tail).parse(input).ok()?;
        Some((remainder, (text.into_iter().collect(), output)))
    }

    #[hegel::test]
    #[hegel::explicit_test_case(line = String::new())]
    #[hegel::explicit_test_case(line = " x 1".to_owned())]
    #[hegel::explicit_test_case(line = "a\t x 1".to_owned())]
    #[hegel::explicit_test_case(line = "a  b \t x x \t1".to_owned())]
    #[hegel::explicit_test_case(line = "a\u{a0} x 1 x \u{e9}".to_owned())]
    fn property_parse_until_spaced_parses_as_a_try_at_each_character(tc: TestCase) {
        let line = tc.draw(line());
        for tail in [tail, tail_to_end] {
            assert_eq!(
                parse_until_spaced(tail)(&line)
                    .ok()
                    .map(|(remainder, (text, output))| (remainder, (text.to_owned(), output))),
                at_each_character(tail, &line),
                "{line:?}"
            );
        }
    }

    /// A short line over the parts of what the tails parse and other blanks.
    fn line() -> impl gs::PrintableGenerator<String> {
        gs::vecs(gs::sampled_from(vec![
            " ", " ", "\t", "x", "x", "1", "a", "\u{e9}", "\u{a0}", "x 1", " x ",
        ]))
        .max_size(12)
        .map(|parts| parts.concat())
    }

    /// How often the tail is tried on `line`, which it never parses.
    fn tries(line: &str) -> usize {
        let tries = Cell::new(0);
        parse_until_spaced(|input| {
            tries.set(tries.get() + 1);
            (space1, tag("x")).parse(input)
        })(line)
        .unwrap_err();
        tries.get()
    }

    /// Kills a try at each character of a run, and one at a character outside a run.
    #[test]
    fn parse_until_spaced_tries_once_for_each_run() {
        assert_eq!(tries(&"a".repeat(4_096)), 0);
        for run in [1, 4_096] {
            let run = " \t".repeat(run);
            assert_eq!(tries(&run), 1);
            assert_eq!(tries(&format!("a{run}b{run}c{run}")), 3);
        }
    }
}

#[cfg(test)]
mod test_join_benchmark_name {
    use bencher_json::BenchmarkName;
    use pretty_assertions::assert_eq;

    use super::join_benchmark_name;

    /// Kills a missing or a doubled separator, and a limit that is off by one or leaves the
    /// separators out.
    #[test]
    fn join_benchmark_name_joins_up_to_the_limit() {
        let join = |parts: &[&str]| {
            join_benchmark_name(parts.iter().copied(), " > ").map(|name| name.to_string())
        };
        assert_eq!(join(&["a"]), Some("a".to_owned()));
        assert_eq!(join(&["a", "", "b"]), Some("a >  > b".to_owned()));
        assert_eq!(join(&[]), None);
        assert_eq!(join(&[""]), None);

        let longest = "a".repeat(BenchmarkName::MAX_LEN - " > b".len());
        assert_eq!(join(&[&longest, "b"]), Some(format!("{longest} > b")));
        assert_eq!(join(&[&longest, "bc"]), None);
        assert_eq!(join(&[&longest, "b", ""]), None);
    }

    /// Kills a join that goes through every part before it checks the length.
    #[test]
    fn join_benchmark_name_stops_at_the_limit() {
        assert_eq!(join_benchmark_name(std::iter::repeat("a"), ""), None);
        assert_eq!(join_benchmark_name(std::iter::repeat(""), "/"), None);
    }
}
