use std::{cmp::Ordering, collections::BTreeMap, fmt, str::FromStr};

use bencher_valid::{ParameterKey as ValidParameterKey, ParameterValue};
use ordered_float::OrderedFloat;
#[cfg(feature = "schema")]
use schemars::JsonSchema;
use serde::{Deserialize, Deserializer, Serialize, Serializer, de, ser::SerializeMap as _};

mod filter;
#[cfg(feature = "db")]
pub mod jsonb;

pub use filter::{MAX_FILTER_SETS, ParameterFilter, ParameterFilterInput, ParameterFilters};

/// The most keys one parameter set may carry as input, anchored to the number of
/// metrics one measure may carry.
///
/// Only [`ParameterSetInput`] enforces it, never a read: a client reads what a
/// server with a higher cap stored, so a client that refused past its own cap
/// would break the day the cap rose. Lowering it would refuse the next report of
/// a variant already stored.
pub const MAX_PARAMETER_KEYS: usize = 16;

/// A benchmark parameter set: the permutation of inputs that a benchmark ran with.
///
/// The canonical form is [RFC 8785][jcs] (JSON Canonicalization Scheme):
/// object keys sorted by UTF-16 code unit, ECMAScript number formatting,
/// and no insignificant whitespace.
/// Canonicalization happens here, before the write,
/// so the database's `UNIQUE(benchmark_id, parameters)` constraint
/// is the enforcement point for canonical equality.
///
/// [jcs]: https://www.rfc-editor.org/rfc/rfc8785
#[derive(Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(feature = "db", derive(diesel::FromSqlRow, diesel::AsExpression))]
#[cfg_attr(feature = "db", diesel(sql_type = diesel::sql_types::Jsonb))]
pub struct ParameterSet(
    /// In the order of its keys, each of them once. A report holds a set for each variant, so a set
    /// takes only the memory of its entries.
    Box<[(ParameterKey, ParameterScalar)]>,
);

impl ParameterSet {
    /// The RFC 8785 (JCS) canonical serialization of this parameter set.
    pub fn canonical(&self) -> String {
        let mut canonical = String::from("{");
        for (index, (key, value)) in self.0.iter().enumerate() {
            if index > 0 {
                canonical.push(',');
            }
            write_json_string(key.as_ref(), &mut canonical);
            canonical.push(':');
            match value {
                ParameterScalar::Bool(boolean) => {
                    canonical.push_str(if *boolean { "true" } else { "false" });
                },
                ParameterScalar::Number(number) => {
                    canonical.push_str(ryu_js::Buffer::new().format(number.into_inner()));
                },
                ParameterScalar::String(string) => {
                    write_json_string(string.as_ref(), &mut canonical);
                },
            }
        }
        canonical.push('}');
        canonical
    }

    /// Each key with its value, as `key=value`, in key order, and an empty string as `key=""`.
    pub fn tags(&self) -> impl Iterator<Item = String> + '_ {
        self.0.iter().map(|(key, value)| {
            let value = match value {
                ParameterScalar::Bool(boolean) => boolean.to_string(),
                ParameterScalar::Number(number) => {
                    ryu_js::Buffer::new().format(number.into_inner()).to_owned()
                },
                ParameterScalar::String(string) => {
                    let string: &str = string.as_ref();
                    if string.is_empty() {
                        r#""""#.to_owned()
                    } else {
                        string.to_owned()
                    }
                },
            };
            format!("{}={value}", key.as_ref())
        })
    }

    /// Every key of the set.
    pub fn keys(&self) -> impl Iterator<Item = &ValidParameterKey> {
        self.0.iter().map(|(key, _)| &key.0)
    }

    /// The value at `key` when it is a number, and a string of digits is not one.
    pub fn number(&self, key: &ValidParameterKey) -> Option<f64> {
        self.0.iter().find_map(|(name, value)| {
            if let ParameterScalar::Number(number) = value
                && name.0 == *key
            {
                Some(number.into_inner())
            } else {
                None
            }
        })
    }

    /// Whether this is the empty parameter set.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The first key of this set that only Bencher writes, if any.
    pub fn reserved_key(&self) -> Option<&str> {
        self.keys().find(|key| key.is_reserved()).map(AsRef::as_ref)
    }

    /// A set of string values that only Bencher writes, which may hold reserved keys.
    #[cfg(feature = "plus")]
    pub(crate) fn reserved<const N: usize>(entries: [(&str, &str); N]) -> Self {
        entries
            .into_iter()
            .filter_map(|(key, value)| {
                Some((
                    ParameterKey(key.parse().ok()?),
                    ParameterScalar::String(value.parse().ok()?),
                ))
            })
            .collect::<BTreeMap<_, _>>()
            .into()
    }

    /// Whether every key of this set is in `superset` with an identical value.
    ///
    /// This is what a parameters filter element matches on. Values compare
    /// canonically, so `16`, `16.0`, and `1.6e1` are one number and one match.
    pub fn is_subset_of(&self, superset: &Self) -> bool {
        self.0.iter().all(|entry| superset.0.contains(entry))
    }

    /// The `SQLite` JSONB encoding of the canonical form.
    ///
    /// Byte identical to what `SQLite`'s own `jsonb()` produces over
    /// [`Self::canonical`], which is what lets a set written here collide with a
    /// set minted in SQL on `UNIQUE(benchmark_id, parameters)`.
    #[cfg(feature = "db")]
    pub fn to_jsonb(&self) -> Result<Vec<u8>, jsonb::JsonbError> {
        let mut object = jsonb::Object::default();
        for (key, value) in &self.0 {
            match value {
                ParameterScalar::Bool(boolean) => object.insert_bool(key.as_ref(), *boolean)?,
                ParameterScalar::Number(number) => object.insert_number(
                    key.as_ref(),
                    ryu_js::Buffer::new().format(number.into_inner()),
                )?,
                ParameterScalar::String(string) => {
                    object.insert_string(key.as_ref(), string.as_ref())?;
                },
            }
        }
        object.into_blob()
    }
}

impl From<BTreeMap<ParameterKey, ParameterScalar>> for ParameterSet {
    fn from(entries: BTreeMap<ParameterKey, ParameterScalar>) -> Self {
        Self(entries.into_iter().collect())
    }
}

impl fmt::Display for ParameterSet {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.canonical())
    }
}

impl FromStr for ParameterSet {
    type Err = ParametersError;

    fn from_str(parameters: &str) -> Result<Self, Self::Err> {
        serde_json::from_str(parameters).map_err(ParametersError::Json)
    }
}

impl Serialize for ParameterSet {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let mut map = serializer.serialize_map(Some(self.0.len()))?;
        for (key, value) in &self.0 {
            map.serialize_entry(key, value)?;
        }
        map.end()
    }
}

impl<'de> Deserialize<'de> for ParameterSet {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        BTreeMap::deserialize(deserializer).map(Self::from)
    }
}

/// An object whose every value is a JSON scalar: string, number, or bool.
///
/// Written out by hand because the serialized form is a map with a custom key
/// order and a hand written value enum, neither of which derives.
#[cfg(feature = "schema")]
impl JsonSchema for ParameterSet {
    fn schema_name() -> String {
        "ParameterSet".to_owned()
    }

    fn json_schema(generator: &mut schemars::r#gen::SchemaGenerator) -> schemars::schema::Schema {
        parameter_set_schema(generator, None)
    }
}

/// A parameter set as input, which refuses more than [`MAX_PARAMETER_KEYS`] keys.
#[derive(Debug, Clone)]
pub struct ParameterSetInput(ParameterSet);

impl ParameterSetInput {
    /// Run parameters cannot set Bencher's keys, but a threshold can filter on them.
    pub fn reserved_key(&self) -> Option<&str> {
        self.0.reserved_key()
    }

    /// Add the run's parameters to a variant. Reject shared keys even when the values
    /// agree, since adding `{"size":1}` to both `{}` and `{"size":1}` would merge their histories.
    pub fn add_to(&self, variant: ParameterSet) -> Result<ParameterSet, ParametersError> {
        let Self(run) = self;
        if variant.is_empty() {
            return Ok(run.clone());
        }
        let mut entries = BTreeMap::from_iter(variant.0);
        for (key, value) in &run.0 {
            if entries.insert(key.clone(), value.clone()).is_some() {
                return Err(ParametersError::Duplicate(key.0.clone()));
            }
        }
        if entries.len() > MAX_PARAMETER_KEYS {
            return Err(ParametersError::TooMany(entries.len()));
        }
        Ok(entries.into())
    }
}

impl From<ParameterSetInput> for ParameterSet {
    fn from(input: ParameterSetInput) -> Self {
        input.0
    }
}

impl FromStr for ParameterSetInput {
    type Err = ParametersError;

    fn from_str(parameters: &str) -> Result<Self, Self::Err> {
        serde_json::from_str(parameters).map_err(ParametersError::Json)
    }
}

impl Serialize for ParameterSetInput {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        self.0.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for ParameterSetInput {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        // The map has already collapsed duplicate keys by the time it is counted,
        // so the cap bounds distinct keys and a key spelled twice still counts once.
        let parameters = ParameterSet::deserialize(deserializer)?;
        if parameters.0.len() > MAX_PARAMETER_KEYS {
            return Err(de::Error::custom(format!(
                "Parameters may carry at most {MAX_PARAMETER_KEYS} keys, found {}",
                parameters.0.len()
            )));
        }
        Ok(Self(parameters))
    }
}

#[cfg(feature = "schema")]
impl JsonSchema for ParameterSetInput {
    fn schema_name() -> String {
        "ParameterSetInput".to_owned()
    }

    fn json_schema(generator: &mut schemars::r#gen::SchemaGenerator) -> schemars::schema::Schema {
        parameter_set_schema(generator, u32::try_from(MAX_PARAMETER_KEYS).ok())
    }
}

#[cfg(feature = "schema")]
fn parameter_set_schema(
    generator: &mut schemars::r#gen::SchemaGenerator,
    max_properties: Option<u32>,
) -> schemars::schema::Schema {
    use schemars::schema::{
        InstanceType, ObjectValidation, SchemaObject, StringValidation, SubschemaValidation,
    };

    // A string value is length bound, and may be empty, so the schema says so
    // rather than leaving a generated client to find out. The non-empty bound on a
    // key is `propertyNames`, which OpenAPI 3.0 has no keyword for.
    let string = SchemaObject {
        instance_type: Some(InstanceType::String.into()),
        string: Some(Box::new(StringValidation {
            max_length: u32::try_from(ParameterValue::MAX_LEN).ok(),
            ..Default::default()
        })),
        ..Default::default()
    };

    let scalar = SchemaObject {
        subschemas: Some(Box::new(SubschemaValidation {
            any_of: Some(vec![
                string.into(),
                f64::json_schema(generator),
                bool::json_schema(generator),
            ]),
            ..Default::default()
        })),
        ..Default::default()
    };

    SchemaObject {
        instance_type: Some(InstanceType::Object.into()),
        object: Some(Box::new(ObjectValidation {
            max_properties,
            additional_properties: Some(Box::new(scalar.into())),
            ..Default::default()
        })),
        ..Default::default()
    }
    .into()
}

#[derive(Debug, thiserror::Error)]
pub enum ParametersError {
    #[error("Failed to parse benchmark parameters: {0}")]
    Json(serde_json::Error),
    #[error("The run and a benchmark variant both specify the parameter `{}`.", .0.as_ref().escape_debug())]
    Duplicate(ValidParameterKey),
    #[error(
        "The run and a benchmark variant together have {0} parameters, exceeding the limit of {MAX_PARAMETER_KEYS}."
    )]
    TooMany(usize),
}

/// A parameter set key, ordered by UTF-16 code unit as RFC 8785 requires.
///
/// That order is not the code point order: a supplementary plane character
/// (U+10000 and above) leads with a surrogate in U+D800..U+DBFF, so it sorts
/// before every character in U+E000..U+FFFF.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct ParameterKey(ValidParameterKey);

impl AsRef<str> for ParameterKey {
    fn as_ref(&self) -> &str {
        self.0.as_ref()
    }
}

impl Ord for ParameterKey {
    fn cmp(&self, other: &Self) -> Ordering {
        self.as_ref()
            .encode_utf16()
            .cmp(other.as_ref().encode_utf16())
    }
}

impl PartialOrd for ParameterKey {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Serialize for ParameterKey {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(self.as_ref())
    }
}

impl<'de> Deserialize<'de> for ParameterKey {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        ValidParameterKey::deserialize(deserializer).map(Self)
    }
}

/// A parameter set value: a JSON scalar.
///
/// Null, arrays, and objects are rejected. Numbers are ECMAScript doubles,
/// so `16`, `16.0`, and `1.6e1` are one value with one canonical spelling.
///
/// Only the string arm carries a bound. A number and a boolean each have one
/// canonical spelling that is inherently short.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum ParameterScalar {
    Bool(bool),
    Number(OrderedFloat<f64>),
    String(ParameterValue),
}

impl Serialize for ParameterScalar {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        match self {
            Self::Bool(boolean) => serializer.serialize_bool(*boolean),
            // Round trip through the canonical spelling so an integral value
            // goes out as `16` and not `16.0`.
            Self::Number(number) => {
                let canonical = ryu_js::Buffer::new().format(number.into_inner()).to_owned();
                serde_json::from_str::<serde_json::Number>(&canonical)
                    .map_err(serde::ser::Error::custom)?
                    .serialize(serializer)
            },
            Self::String(string) => serializer.serialize_str(string.as_ref()),
        }
    }
}

impl<'de> Deserialize<'de> for ParameterScalar {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        deserializer.deserialize_any(ParameterScalarVisitor)
    }
}

struct ParameterScalarVisitor;

impl ParameterScalarVisitor {
    fn number<E>(number: &serde_json::Number) -> Result<ParameterScalar, E>
    where
        E: de::Error,
    {
        // Deferred to `serde_json` so the integer to double conversion that
        // RFC 8785 specifies happens in one place.
        number
            .as_f64()
            .filter(|number| number.is_finite())
            .map(|number| ParameterScalar::Number(OrderedFloat(number)))
            .ok_or_else(|| E::custom(format!("Parameter value ({number}) is not a finite number")))
    }
}

impl de::Visitor<'_> for ParameterScalarVisitor {
    type Value = ParameterScalar;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a JSON scalar parameter value (string, number, or boolean)")
    }

    fn visit_bool<E>(self, v: bool) -> Result<Self::Value, E>
    where
        E: de::Error,
    {
        Ok(ParameterScalar::Bool(v))
    }

    fn visit_i64<E>(self, v: i64) -> Result<Self::Value, E>
    where
        E: de::Error,
    {
        Self::number(&serde_json::Number::from(v))
    }

    fn visit_u64<E>(self, v: u64) -> Result<Self::Value, E>
    where
        E: de::Error,
    {
        Self::number(&serde_json::Number::from(v))
    }

    fn visit_f64<E>(self, v: f64) -> Result<Self::Value, E>
    where
        E: de::Error,
    {
        serde_json::Number::from_f64(v).map_or_else(
            || {
                Err(E::custom(format!(
                    "Parameter value ({v}) is not a finite number"
                )))
            },
            |number| Self::number(&number),
        )
    }

    fn visit_str<E>(self, v: &str) -> Result<Self::Value, E>
    where
        E: de::Error,
    {
        self.visit_string(v.to_owned())
    }

    fn visit_string<E>(self, v: String) -> Result<Self::Value, E>
    where
        E: de::Error,
    {
        ParameterValue::try_from(v)
            .map(ParameterScalar::String)
            .map_err(E::custom)
    }
}

/// Append the RFC 8785 escaping of a JSON string, which is the escaping
/// ECMAScript `JSON.stringify` performs: the seven short escapes, `\u00xx` in
/// lowercase hex for the remaining control characters, and everything else literal.
fn write_json_string(string: &str, canonical: &mut String) {
    canonical.push('"');
    write_json_string_body(string, canonical);
    canonical.push('"');
}

/// Append the body of an RFC 8785 escaped JSON string, without its quotes.
fn write_json_string_body(string: &str, canonical: &mut String) {
    for character in string.chars() {
        match character {
            '"' => canonical.push_str("\\\""),
            '\\' => canonical.push_str("\\\\"),
            '\u{8}' => canonical.push_str("\\b"),
            '\u{9}' => canonical.push_str("\\t"),
            '\u{a}' => canonical.push_str("\\n"),
            '\u{c}' => canonical.push_str("\\f"),
            '\u{d}' => canonical.push_str("\\r"),
            control if control < '\u{20}' => {
                let control = u32::from(control);
                canonical.push_str("\\u00");
                canonical.push(hex_digit(control >> 4));
                canonical.push(hex_digit(control & 0xf));
            },
            character => canonical.push(character),
        }
    }
}

fn hex_digit(nibble: u32) -> char {
    char::from_digit(nibble, 16).unwrap_or('0')
}

#[cfg(test)]
mod tests {
    use std::{collections::BTreeMap, fmt::Write as _};

    use bencher_valid::{ParameterKey as ValidParameterKey, ParameterValue};
    use hegel::{Generator as _, TestCase, generators as gs};
    use ordered_float::OrderedFloat;

    use super::{
        MAX_PARAMETER_KEYS, ParameterKey, ParameterScalar, ParameterSet, ParameterSetInput,
        ParametersError,
    };

    fn parse(parameters: &str) -> ParameterSet {
        parameters
            .parse::<ParameterSet>()
            .expect("Failed to parse parameters")
    }

    fn canonical(parameters: &str) -> String {
        parse(parameters).canonical()
    }

    // Kills a check that reads only the first key, or that reads values, which would let a
    // reserved key through behind a key that sorts before it.
    #[test]
    fn a_reserved_key_is_found_wherever_it_sorts() {
        assert_eq!(
            parse(r#"{"a": "bencher.source", "z": 1, "bencher.ring": "user"}"#).reserved_key(),
            Some("bencher.ring")
        );
        assert_eq!(
            parse(r#"{"a": "bencher.source", "bencher": true}"#).reserved_key(),
            None
        );
    }

    // Kills a refusal in the key type itself, which would fail a stored set as it is read.
    #[test]
    fn a_reserved_key_reads() {
        for key in ["bencher.source", "BENCHER.source", "bencher\u{200b}.source"] {
            let parameters = parse(&serde_json::json!({ key: "runner" }).to_string());
            assert_eq!(parameters.reserved_key(), Some(key));
        }
    }

    // A tag reads the way a row shows it: a string without its quotes and a
    // number in its canonical spelling.
    #[test]
    fn tags_spell_each_value_bare() {
        let tags = parse(r#"{"simd": "avx2", "size": 16.0, "warm": true, "ratio": 0.5}"#)
            .tags()
            .collect::<Vec<_>>();
        assert_eq!(tags, vec!["ratio=0.5", "simd=avx2", "size=16", "warm=true"]);
    }

    #[test]
    fn only_a_number_reads_as_one() {
        let parameters = parse(r#"{"size": 16.5, "text": "16", "warm": true}"#);
        let number = |key: &str| parameters.number(&key.parse().unwrap());
        assert_eq!(number("size"), Some(16.5));
        for key in ["text", "warm", "Size", "missing"] {
            assert_eq!(number(key), None, "{key}");
        }
    }

    /// A one key parameter set holding an exact `f64`, built without a parsing
    /// step so a bit pattern reaches the canonicalizer unchanged.
    fn number(value: f64) -> ParameterSet {
        ParameterSet::from(BTreeMap::from([(
            ParameterKey("n".parse().expect("Failed to parse parameter key")),
            ParameterScalar::Number(OrderedFloat(value)),
        )]))
    }

    #[test]
    fn canonical_key_order_is_utf16_code_units() {
        // RFC 8785 section 3.2.3. The emoji is U+1F600, which sorts *before*
        // U+FB33 by UTF-16 code unit (its lead surrogate is U+D83D) and *after*
        // it by code point. A UTF-8 or code point sort silently gets this wrong.
        //
        // The low end of the range is U+0001 rather than a carriage return: a key
        // is trimmed and non-empty, so a key that is only whitespace is rejected.
        // U+0001 is a control character that is not whitespace, so it still pins
        // both the ordering floor and the `\u00xx` escape.
        let parameters = canonical(
            r#"{
                "\u20ac": "Euro Sign",
                "\u0001": "Start Of Heading",
                "\ufb33": "Hebrew Letter Dalet With Dagesh",
                "1": "One",
                "\ud83d\ude00": "Emoji: Grinning Face",
                "\u0080": "Control",
                "\u00f6": "Latin Small Letter O With Diaeresis"
            }"#,
        );
        assert_eq!(
            parameters,
            concat!(
                r#"{"\u0001":"Start Of Heading","1":"One","#,
                "\"\u{80}\":\"Control\",",
                "\"\u{f6}\":\"Latin Small Letter O With Diaeresis\",",
                "\"\u{20ac}\":\"Euro Sign\",",
                "\"\u{1f600}\":\"Emoji: Grinning Face\",",
                "\"\u{fb33}\":\"Hebrew Letter Dalet With Dagesh\"}"
            )
        );
    }

    #[test]
    fn canonical_string_escapes() {
        // The seven short escapes are preserved.
        assert_eq!(
            canonical(r#"{"a": "\b\t\n\f\r\"\\"}"#),
            r#"{"a":"\b\t\n\f\r\"\\"}"#
        );
        // Control characters without a short escape use lowercase hex.
        assert_eq!(
            canonical(r#"{"a": "\u001F\u0000"}"#),
            r#"{"a":"\u001f\u0000"}"#
        );
        // Everything else is literal, including the solidus and DEL.
        assert_eq!(canonical(r#"{"a": "/\u007f"}"#), "{\"a\":\"/\u{7f}\"}");
    }

    // RFC 8785 appendix B: ECMAScript `Number::toString` formatting.
    #[test]
    fn canonical_number_formatting() {
        for (parameters, expected) in [
            (r#"{"n": 0}"#, r#"{"n":0}"#),
            (r#"{"n": -0.0}"#, r#"{"n":0}"#),
            (r#"{"n": 5e-324}"#, r#"{"n":5e-324}"#),
            (r#"{"n": -5e-324}"#, r#"{"n":-5e-324}"#),
            (
                r#"{"n": 1.7976931348623157e308}"#,
                r#"{"n":1.7976931348623157e+308}"#,
            ),
            (
                r#"{"n": -1.7976931348623157e308}"#,
                r#"{"n":-1.7976931348623157e+308}"#,
            ),
            (r#"{"n": 9007199254740992}"#, r#"{"n":9007199254740992}"#),
            (r#"{"n": -9007199254740992}"#, r#"{"n":-9007199254740992}"#),
            (
                r#"{"n": 295147905179352825856}"#,
                r#"{"n":295147905179352830000}"#,
            ),
            (r#"{"n": 1e21}"#, r#"{"n":1e+21}"#),
            (r#"{"n": 1e23}"#, r#"{"n":1e+23}"#),
            (r#"{"n": 0.000001}"#, r#"{"n":0.000001}"#),
            (
                r#"{"n": 9.999999999999997e-7}"#,
                r#"{"n":9.999999999999997e-7}"#,
            ),
            (r#"{"n": 333333333.3333333}"#, r#"{"n":333333333.3333333}"#),
            (r#"{"n": 1}"#, r#"{"n":1}"#),
            (r#"{"n": -1.5}"#, r#"{"n":-1.5}"#),
            (r#"{"n": 100}"#, r#"{"n":100}"#),
        ] {
            assert_eq!(canonical(parameters), expected, "for {parameters}");
        }
    }

    // RFC 8785 appendix B: every IEEE 754 value and its ECMAScript
    // `Number::toString` serialization, keyed by bit pattern so the table is read
    // exactly as the RFC states it, with no parsing step in between.
    #[test]
    fn canonical_number_conformance() {
        for (bits, expected) in [
            (0x0000_0000_0000_0000u64, "0"),
            (0x8000_0000_0000_0000u64, "0"),
            (0x0000_0000_0000_0001u64, "5e-324"),
            (0x8000_0000_0000_0001u64, "-5e-324"),
            (0x7fef_ffff_ffff_ffffu64, "1.7976931348623157e+308"),
            (0xffef_ffff_ffff_ffffu64, "-1.7976931348623157e+308"),
            (0x4340_0000_0000_0000u64, "9007199254740992"),
            (0xc340_0000_0000_0000u64, "-9007199254740992"),
            (0x4430_0000_0000_0000u64, "295147905179352830000"),
            (0x44b5_2d02_c7e1_4af5u64, "9.999999999999997e+22"),
            (0x44b5_2d02_c7e1_4af6u64, "1e+23"),
            (0x44b5_2d02_c7e1_4af7u64, "1.0000000000000001e+23"),
            (0x444b_1ae4_d6e2_ef4eu64, "999999999999999700000"),
            (0x444b_1ae4_d6e2_ef4fu64, "999999999999999900000"),
            (0x444b_1ae4_d6e2_ef50u64, "1e+21"),
            (0x3eb0_c6f7_a0b5_ed8cu64, "9.999999999999997e-7"),
            (0x3eb0_c6f7_a0b5_ed8du64, "0.000001"),
            (0x41b3_de43_5555_5553u64, "333333333.3333332"),
            (0x41b3_de43_5555_5554u64, "333333333.33333325"),
            (0x41b3_de43_5555_5555u64, "333333333.3333333"),
            (0x41b3_de43_5555_5556u64, "333333333.3333334"),
            (0x41b3_de43_5555_5557u64, "333333333.33333343"),
            (0xbecb_f647_612f_3696u64, "-0.0000033333333333333333"),
            // Round to even, where the shortest round trip digits are a tie.
            (0x4314_3ff3_c1cb_0959u64, "1424953923781206.2"),
        ] {
            assert_eq!(
                number(f64::from_bits(bits)).canonical(),
                format!(r#"{{"n":{expected}}}"#),
                "for {bits:016x}"
            );
        }
    }

    #[test]
    fn rejects_non_scalar_values() {
        for parameters in [
            r#"{"a": null}"#,
            r#"{"a": []}"#,
            r#"{"a": [1, 2]}"#,
            r#"{"a": {}}"#,
            r#"{"a": {"b": 1}}"#,
        ] {
            assert!(
                parameters.parse::<ParameterSet>().is_err(),
                "expected {parameters} to be rejected"
            );
        }
    }

    #[test]
    fn rejects_non_object_payloads() {
        for parameters in ["null", "[]", "1", r#""a""#, "true"] {
            assert!(
                parameters.parse::<ParameterSet>().is_err(),
                "expected {parameters} to be rejected"
            );
        }
    }

    /// A 64 byte key or string value, the longest either may be.
    const LEN_64_STR: &str = "0123456789012345678901234567890123456789012345678901234567890123";
    /// One byte past the longest.
    const LEN_65_STR: &str = "01234567890123456789012345678901234567890123456789012345678901234";

    /// A parameter set literal with `count` distinct keys.
    fn keys(count: usize) -> String {
        let entries = (0..count)
            .map(|index| format!(r#""k{index}": {index}"#))
            .collect::<Vec<_>>()
            .join(",");
        format!("{{{entries}}}")
    }

    // Kills a read that enforces the cap, which breaks every client compiled with a
    // lower cap the day a server raises it.
    #[test]
    fn reads_past_the_key_cap() {
        let parameters = parse(&keys(MAX_PARAMETER_KEYS * 2));
        assert_eq!(parameters.tags().count(), MAX_PARAMETER_KEYS * 2);
    }

    // Kills an input that drops the cap or is off by one.
    #[test]
    fn input_rejects_more_than_the_key_cap() {
        keys(MAX_PARAMETER_KEYS)
            .parse::<ParameterSetInput>()
            .expect("Failed to parse a parameter set at the cap");
        assert!(
            keys(MAX_PARAMETER_KEYS + 1)
                .parse::<ParameterSetInput>()
                .is_err(),
            "expected a key past the cap to be rejected"
        );
    }

    #[test]
    fn run_parameters_count_towards_the_variant_limit() {
        let run = r#"{"boost":true}"#.parse::<ParameterSetInput>().unwrap();
        let variant = parse(&keys(MAX_PARAMETER_KEYS - 1));
        let combined = run.add_to(variant.clone()).unwrap();
        assert!(variant.is_subset_of(&combined));
        assert!(parse(r#"{"boost":true}"#).is_subset_of(&combined));
        assert!(matches!(
            run.add_to(parse(&keys(MAX_PARAMETER_KEYS))),
            Err(ParametersError::TooMany(count)) if count == MAX_PARAMETER_KEYS + 1
        ));
        assert!(matches!(
            run.add_to(parse(r#"{"boost":true}"#)),
            Err(ParametersError::Duplicate(key)) if key.as_ref() == "boost"
        ));
        // A repeated key at the limit still counts once.
        let repeated = r#"{"k0":1}"#.parse::<ParameterSetInput>().unwrap();
        assert!(matches!(
            repeated.add_to(parse(&keys(MAX_PARAMETER_KEYS))),
            Err(ParametersError::Duplicate(key)) if key.as_ref() == "k0"
        ));
    }

    // The cap counts keys, not entries. Duplicates collapse to last wins before the
    // count, so a key spelled past the cap is one key and never trips the cap.
    #[test]
    fn duplicate_keys_do_not_count_against_the_cap() {
        let spellings = format!(
            "{{{}}}",
            (0..=MAX_PARAMETER_KEYS)
                .map(|index| format!(r#""a": {index}"#))
                .collect::<Vec<_>>()
                .join(",")
        );
        let input = spellings
            .parse::<ParameterSetInput>()
            .expect("Failed to parse one key spelled past the cap");
        assert_eq!(
            ParameterSet::from(input).canonical(),
            format!(r#"{{"a":{MAX_PARAMETER_KEYS}}}"#)
        );

        // Distinct keys at the cap stay that many distinct keys however often they repeat.
        let doubled = format!(
            "{{{}}}",
            (0..2)
                .flat_map(|_| {
                    (0..MAX_PARAMETER_KEYS).map(|index| format!(r#""k{index}": {index}"#))
                })
                .collect::<Vec<_>>()
                .join(",")
        );
        doubled
            .parse::<ParameterSetInput>()
            .expect("Failed to parse duplicated keys at the cap");
    }

    // Keys that differ only in case are two keys, so they count as two.
    #[test]
    fn case_distinct_keys_count_separately() {
        assert_eq!(canonical(r#"{"A": 1, "a": 2}"#), r#"{"A":1,"a":2}"#);
    }

    #[test]
    fn rejects_long_keys() {
        format!(r#"{{"{LEN_64_STR}": 1}}"#)
            .parse::<ParameterSet>()
            .expect("Failed to parse a 64 byte key");
        assert!(
            format!(r#"{{"{LEN_65_STR}": 1}}"#)
                .parse::<ParameterSet>()
                .is_err(),
            "expected a 65 byte key to be rejected"
        );
    }

    #[test]
    fn rejects_long_string_values() {
        format!(r#"{{"a": "{LEN_64_STR}"}}"#)
            .parse::<ParameterSet>()
            .expect("Failed to parse a 64 byte string value");
        assert!(
            format!(r#"{{"a": "{LEN_65_STR}"}}"#)
                .parse::<ParameterSet>()
                .is_err(),
            "expected a 65 byte string value to be rejected"
        );
    }

    #[test]
    fn rejects_empty_or_untrimmed_keys() {
        for key in ["", " ", "\\r", "\\n", "\\t", " a", "a "] {
            let parameters = format!(r#"{{"{key}": 1}}"#);
            assert!(
                parameters.parse::<ParameterSet>().is_err(),
                "expected {parameters} to be rejected"
            );
        }
    }

    #[test]
    fn rejects_untrimmed_string_values() {
        for value in [" ", "\\r", "\\n", "\\t", " a", "a "] {
            let parameters = format!(r#"{{"a": "{value}"}}"#);
            assert!(
                parameters.parse::<ParameterSet>().is_err(),
                "expected {parameters} to be rejected"
            );
        }
    }

    // An empty string is a value of its own, where unset is no key at all, so its
    // tag shows the quotes a bare value would leave out.
    #[test]
    fn accepts_an_empty_string_value() {
        let parameters = parse(r#"{"a": ""}"#);
        assert_eq!(parameters.canonical(), r#"{"a":""}"#);
        assert_eq!(parameters.tags().collect::<Vec<_>>(), vec![r#"a="""#]);
    }

    // Numbers and booleans are untouched: their canonical spellings are inherently
    // short, so a length rule would only ever be a rule about nothing.
    #[test]
    fn numbers_and_booleans_are_not_length_bound() {
        assert_eq!(
            canonical(r#"{"a": 1.7976931348623157e308}"#),
            r#"{"a":1.7976931348623157e+308}"#
        );
        assert_eq!(
            canonical(r#"{"a": true, "b": false}"#),
            r#"{"a":true,"b":false}"#
        );
    }

    #[test]
    fn subset_match_is_number_spelling_blind() {
        let variant = parse(r#"{"n": 16}"#);
        for filter in [r#"{"n": 16}"#, r#"{"n": 16.0}"#, r#"{"n": 1.6e1}"#] {
            assert!(
                parse(filter).is_subset_of(&variant),
                "expected {filter} to match {{\"n\":16}}"
            );
        }
        assert!(!parse(r#"{"n": 16.5}"#).is_subset_of(&variant));
    }

    /// Characters that sort, escape, or trim differently from plain ASCII.
    const AWKWARD: &str = "aA1 \"\\/\u{1}\u{1f}\u{7f}\u{80}\u{20ac}\u{fb33}\u{1f600}";

    fn text() -> impl gs::PrintableGenerator<String> {
        hegel::one_of!(
            gs::text().max_size(8),
            gs::text().alphabet(AWKWARD).max_size(8)
        )
    }

    fn key() -> impl gs::PrintableGenerator<ParameterKey> {
        text()
            .filter(|key| key.parse::<ValidParameterKey>().is_ok())
            .map(|key| ParameterKey(key.parse().unwrap()))
    }

    fn scalar() -> impl gs::PrintableGenerator<ParameterScalar> {
        let finite = |number: &f64| number.is_finite();
        hegel::one_of!(
            gs::booleans().map(ParameterScalar::Bool),
            gs::floats::<f64>()
                .allow_nan(false)
                .allow_infinity(false)
                .map(|number| ParameterScalar::Number(OrderedFloat(number))),
            gs::integers::<u64>()
                .map(f64::from_bits)
                .filter(finite)
                .map(|number| ParameterScalar::Number(OrderedFloat(number))),
            gs::integers::<i32>()
                .map(|number| ParameterScalar::Number(OrderedFloat(number.into()))),
            text()
                .filter(|value| value.parse::<ParameterValue>().is_ok())
                .map(|value| ParameterScalar::String(value.parse().unwrap())),
        )
    }

    pub(super) fn set() -> impl gs::PrintableGenerator<ParameterSet> {
        gs::vecs(hegel::tuples!(key(), scalar()))
            .max_size(MAX_PARAMETER_KEYS)
            .map(set_of)
    }

    fn set_of(entries: Vec<(ParameterKey, ParameterScalar)>) -> ParameterSet {
        entries.into_iter().collect::<BTreeMap<_, _>>().into()
    }

    /// A set over four keys and six values, so draws share keys and values often.
    pub(super) fn small_set() -> impl gs::PrintableGenerator<ParameterSet> {
        gs::vecs(small_entry()).map(set_of)
    }

    fn small_entry() -> impl gs::PrintableGenerator<(ParameterKey, ParameterScalar)> {
        hegel::tuples!(
            gs::sampled_from(vec!["a", "b", "c", "d"])
                .map(|key| ParameterKey(key.parse().unwrap())),
            gs::sampled_from(vec!["true", "false", "1", "2", r#""1""#, r#""true""#])
                .map(|value| serde_json::from_str(value).unwrap()),
        )
    }

    /// One JSON spelling of `set`: keys in any order, any whitespace, any number
    /// spelling, escaped or literal characters, and a duplicate key ahead of the
    /// one that wins.
    pub(super) fn spell(tc: &TestCase, set: &ParameterSet) -> String {
        let entries = tc.draw_named("order", gs::permutations(set.0.iter().collect::<Vec<_>>()));
        let mut json = String::from("{");
        for (index, (key, value)) in entries.into_iter().enumerate() {
            if index > 0 {
                json.push(',');
            }
            if tc.draw_named("duplicate", gs::booleans()) {
                let duplicate = tc.draw_named("duplicate_value", scalar());
                write!(
                    json,
                    "{}:{},",
                    spell_string(tc, key.as_ref()),
                    spell_scalar(tc, &duplicate)
                )
                .unwrap();
            }
            let space = || tc.draw_named("space", gs::text().alphabet(" \t\n\r").max_size(2));
            write!(
                json,
                "{}{}{}:{}{}{}",
                space(),
                spell_string(tc, key.as_ref()),
                space(),
                space(),
                spell_scalar(tc, value),
                space()
            )
            .unwrap();
        }
        json.push('}');
        json
    }

    fn spell_scalar(tc: &TestCase, scalar: &ParameterScalar) -> String {
        match scalar {
            ParameterScalar::Bool(boolean) => boolean.to_string(),
            ParameterScalar::Number(number) => {
                let number = number.into_inner();
                let spellings = vec![
                    ryu_js::Buffer::new().format(number).to_owned(),
                    number.to_string(),
                    format!("{number:e}"),
                    format!("{number:E}"),
                ];
                tc.draw_named("number", gs::sampled_from(spellings))
            },
            ParameterScalar::String(string) => spell_string(tc, string.as_ref()),
        }
    }

    fn spell_string(tc: &TestCase, string: &str) -> String {
        let mut spelled = String::from('"');
        for character in string.chars() {
            if matches!(character, '"' | '\\' | '\u{0}'..='\u{1f}')
                || tc.draw_named("escape", gs::booleans())
            {
                for unit in character.encode_utf16(&mut [0; 2]) {
                    write!(spelled, "\\u{unit:04X}").unwrap();
                }
            } else {
                spelled.push(character);
            }
        }
        spelled.push('"');
        spelled
    }

    // The canonical form has to survive a write and a read: a parameter set read
    // back out of the database is parsed, and re-canonicalizing it must land on
    // the same bytes or `UNIQUE(benchmark_id, parameters)` stops holding.
    #[hegel::test]
    fn property_canonical_survives_a_round_trip(tc: TestCase) {
        let set = tc.draw(set());
        let canonical = set.canonical();
        assert!(!canonical.contains(|c| c < '\u{20}'), "{canonical}");
        assert_eq!(set.is_empty(), canonical == "{}", "{canonical}");

        assert_eq!(set.to_string(), canonical);
        let parsed = canonical.parse::<ParameterSet>().unwrap();
        assert_eq!(parsed, set);
        assert_eq!(parsed.canonical(), canonical);
        let serialized = serde_json::to_string(&set).unwrap();
        assert_eq!(serialized.parse::<ParameterSet>().unwrap(), set);
        #[cfg(feature = "db")]
        assert_eq!(
            super::jsonb::to_json(&set.to_jsonb().unwrap()).unwrap(),
            canonical
        );
    }

    // A duplicate key is last wins, which is what parsing into a map does and what
    // every JSON parser a harness is likely to use already does. That is the decided
    // behavior, not an accident: it is the least bad of the options, the easiest to
    // explain, and it just works. A duplicate is never an error.
    #[hegel::test]
    fn property_canonical_is_one_spelling_of_many(tc: TestCase) {
        let set = tc.draw(set());
        let spelled = spell(&tc, &set);
        assert_eq!(
            spelled.parse::<ParameterSet>().unwrap().canonical(),
            set.canonical()
        );
    }

    #[hegel::test]
    fn property_subset_is_some_of_the_entries(tc: TestCase) {
        let superset = tc.draw(small_set());
        let mut entries = tc.draw(gs::subsequences(superset.0.to_vec()));
        let subset = set_of(entries.clone());
        assert!(subset.is_subset_of(&superset), "{subset} is in {superset}");

        let entry = tc.draw(small_entry());
        tc.assume(!superset.0.contains(&entry));
        entries.push(entry);
        let more = set_of(entries);
        assert!(!more.is_subset_of(&superset), "{more} is not in {superset}");
    }
}

/// The JSONB encoding is `SQLite`'s, so these impls are too.
///
/// Every other backend spells `Jsonb` differently, and a generic impl would be
/// claiming an encoding it does not have.
#[cfg(feature = "db")]
mod db {
    use super::{ParameterSet, jsonb};

    impl diesel::serialize::ToSql<diesel::sql_types::Jsonb, diesel::sqlite::Sqlite> for ParameterSet {
        fn to_sql<'b>(
            &'b self,
            out: &mut diesel::serialize::Output<'b, '_, diesel::sqlite::Sqlite>,
        ) -> diesel::serialize::Result {
            out.set_value(self.to_jsonb()?);
            Ok(diesel::serialize::IsNull::No)
        }
    }

    impl diesel::deserialize::FromSql<diesel::sql_types::Jsonb, diesel::sqlite::Sqlite>
        for ParameterSet
    {
        fn from_sql(
            mut bytes: diesel::sqlite::SqliteValue<'_, '_, '_>,
        ) -> diesel::deserialize::Result<Self> {
            Ok(jsonb::to_json(bytes.read_blob())?.parse()?)
        }
    }
}
