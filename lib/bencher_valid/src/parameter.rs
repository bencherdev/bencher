use derive_more::Display;
use icu_normalizer::ComposingNormalizerBorrowed;
use icu_properties::{
    CodePointMapData, CodePointSetData,
    props::{DefaultIgnorableCodePoint, GeneralCategory},
};
#[cfg(feature = "schema")]
use schemars::JsonSchema;
use std::str::FromStr;
#[cfg(feature = "wasm")]
use wasm_bindgen::prelude::wasm_bindgen;

use serde::{Deserialize, Serialize};

use crate::{ValidError, is_valid_len};

/// The key of one benchmark parameter.
///
/// A key names an input the benchmark ran with, so it is a name like every other
/// name: non-empty, trimmed, and no longer than [`Self::MAX_LEN`].
///
/// Ordering is deliberately absent. Parameters are canonicalized under
/// [RFC 8785][jcs], which orders keys by UTF-16 code unit, and that is not the
/// order a derived `Ord` gives. The canonicalizer owns the comparison.
///
/// [jcs]: https://www.rfc-editor.org/rfc/rfc8785
#[derive(Debug, Display, Clone, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(try_from = "String")]
pub struct ParameterKey(String);

impl ParameterKey {
    pub const MAX_LEN: usize = crate::MAX_LEN;
    /// Keys that start with this are Bencher's own: a client cannot write one.
    pub const RESERVED_PREFIX: &'static str = "bencher.";

    /// Whether the key starts with [`Self::RESERVED_PREFIX`], or reads as if it did, so a client
    /// may not write it. A stored key still reads.
    pub fn is_reserved(&self) -> bool {
        is_reserved_parameter_key(&self.0)
    }
}

impl TryFrom<String> for ParameterKey {
    type Error = ValidError;

    fn try_from(parameter_key: String) -> Result<Self, Self::Error> {
        if is_valid_parameter_key(&parameter_key) {
            Ok(Self(parameter_key))
        } else {
            Err(ValidError::ParameterKey(parameter_key))
        }
    }
}

impl FromStr for ParameterKey {
    type Err = ValidError;

    fn from_str(parameter_key: &str) -> Result<Self, Self::Err> {
        Self::try_from(parameter_key.to_owned())
    }
}

impl AsRef<str> for ParameterKey {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl From<ParameterKey> for String {
    fn from(parameter_key: ParameterKey) -> Self {
        parameter_key.0
    }
}

#[cfg_attr(feature = "wasm", wasm_bindgen)]
pub fn is_valid_parameter_key(parameter_key: &str) -> bool {
    is_valid_len(parameter_key)
}

/// Whether the key starts with the reserved prefix, in any ASCII case, once NFKC folds its
/// compatibility forms and every character that does not show is removed, with the whitespace that
/// only such a character kept from the start of the key.
///
/// A letter of another script that looks like an ASCII one is another letter here, so only the
/// exact key, and never how it reads, says that Bencher wrote a line.
fn is_reserved_parameter_key(parameter_key: &str) -> bool {
    let normalized = ComposingNormalizerBorrowed::new_nfkc().normalize(parameter_key);
    let mut shown = normalized
        .chars()
        .filter(|&character| !is_hidden(character))
        .skip_while(|character| character.is_whitespace());
    ParameterKey::RESERVED_PREFIX.chars().all(|reserved| {
        shown
            .next()
            .is_some_and(|character| character.eq_ignore_ascii_case(&reserved))
    })
}

/// Whether the character does not show by itself, as a zero width space, a variation selector, or a
/// control character. NFKC gives each one only others like it, so removing them before it would
/// find no more keys.
fn is_hidden(character: char) -> bool {
    matches!(
        CodePointMapData::<GeneralCategory>::new().get(character),
        GeneralCategory::Control | GeneralCategory::Format
    ) || CodePointSetData::new::<DefaultIgnorableCodePoint>().contains(character)
}

/// The string value of one benchmark parameter.
///
/// Unlike a key, a value may be empty: a variable set to the empty string is not
/// one left unset. Only the string form is bound. A number or a boolean has one
/// canonical spelling that is inherently short, so a length rule over either would
/// be a rule about nothing.
#[derive(Debug, Display, Clone, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(try_from = "String")]
pub struct ParameterValue(String);

impl ParameterValue {
    pub const MAX_LEN: usize = crate::MAX_LEN;
}

impl TryFrom<String> for ParameterValue {
    type Error = ValidError;

    fn try_from(parameter_value: String) -> Result<Self, Self::Error> {
        if is_valid_parameter_value(&parameter_value) {
            Ok(Self(parameter_value))
        } else {
            Err(ValidError::ParameterValue(parameter_value))
        }
    }
}

impl FromStr for ParameterValue {
    type Err = ValidError;

    fn from_str(parameter_value: &str) -> Result<Self, Self::Err> {
        Self::try_from(parameter_value.to_owned())
    }
}

impl AsRef<str> for ParameterValue {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl From<ParameterValue> for String {
    fn from(parameter_value: ParameterValue) -> Self {
        parameter_value.0
    }
}

#[cfg_attr(feature = "wasm", wasm_bindgen)]
pub fn is_valid_parameter_value(parameter_value: &str) -> bool {
    parameter_value.is_empty() || is_valid_len(parameter_value)
}

#[cfg(test)]
mod tests {
    use crate::tests::{LEN_0_STR, LEN_64_STR, LEN_65_STR};

    use super::{
        ParameterKey, ParameterValue, is_hidden, is_valid_parameter_key, is_valid_parameter_value,
    };
    use icu_properties::{
        CodePointMapData, CodePointSetData,
        props::{DefaultIgnorableCodePoint, GeneralCategory},
    };
    use pretty_assertions::assert_eq;

    fn is_reserved(key: &str) -> bool {
        key.parse::<ParameterKey>().unwrap().is_reserved()
    }

    // Kills a match on the exact bytes, which stores a key that reads as Bencher's own, and a
    // reservation of the bare word or of a key that only contains it, which refuses keys a
    // client already writes.
    #[test]
    fn a_key_that_reads_as_bencher_dot_is_reserved() {
        for key in [
            "bencher.source",
            "bencher.",
            "bencher.x.y",
            "Bencher.source",
            "BENCHER.RING",
            "bencher\u{2024}source",
            "bencher\u{ff0e}source",
            "\u{ff22}encher.source",
            "bencher\u{2025}source",
            "\u{200b}\u{ff22}en\u{ad}cher\u{fe0f}\u{ff0e}source",
            "\u{200b} bencher.source",
            "\u{200b}\tbencher.source",
            "\u{feff}\u{a0}bencher.source",
            "\u{200b} \u{200b} bencher.source",
            "\u{1}bencher.source",
            "bencher\u{1}.source",
            "ben\tcher.source",
            "bencher\u{85}.source",
        ] {
            assert!(is_reserved(key), "{key:?}");
        }
        for key in [
            "bencher",
            "bencher_source",
            "my.bencher.source",
            "benchers.source",
            "b\u{e9}ncher.source",
            "b\u{435}ncher.source",
            "\u{65e5}\u{672c}\u{8a9e}",
            "\u{200b} my bencher.source",
            "ben cher.source",
        ] {
            assert!(!is_reserved(key), "{key:?}");
        }
    }

    // Kills a rule that knows only some of the characters that do not show, or only some of the
    // places one can hide in, and one that a character's compatibility form gets past.
    #[test]
    fn a_reserved_key_reads_as_one_through_any_character_that_does_not_show() {
        let categories = CodePointMapData::<GeneralCategory>::new();
        let ignorable = CodePointSetData::new::<DefaultIgnorableCodePoint>();
        let hidden = |c: &char| {
            matches!(
                categories.get(*c),
                GeneralCategory::Control | GeneralCategory::Format
            ) || ignorable.contains(*c)
        };
        let key = "bencher.source";
        for character in ('\0'..=char::MAX).filter(hidden) {
            // No key starts with whitespace, which some control characters are.
            for at in usize::from(character.is_whitespace())..key.len() {
                let mut hiding = key.to_owned();
                hiding.insert(at, character);
                assert!(is_reserved(&hiding), "{hiding:?}");
            }
        }
    }

    // Kills a removal after NFKC alone on a Unicode version where a hidden character's compatibility
    // form shows, which would leave a letter in the key that nobody typed.
    #[test]
    fn no_hidden_character_has_a_compatibility_form_that_shows() {
        let nfkc = icu_normalizer::ComposingNormalizerBorrowed::new_nfkc();
        for character in ('\0'..=char::MAX).filter(|&character| is_hidden(character)) {
            let folded = nfkc
                .normalize(character.encode_utf8(&mut [0; 4]))
                .into_owned();
            assert!(folded.chars().all(is_hidden), "{character:?}: {folded:?}");
        }
    }

    // Kills a refusal of every key that holds a character that does not show, which some scripts
    // and emoji need.
    #[test]
    fn a_key_that_reads_as_no_reserved_one_keeps_its_hidden_characters() {
        for key in [
            "\u{1f469}\u{200d}\u{1f4bb}",
            "\u{645}\u{6cc}\u{200c}\u{62e}\u{648}\u{627}\u{647}\u{645}",
            "\u{2764}\u{fe0f}",
            "size\u{200d}_mb",
            "my.\u{200b}bencher.source",
            "bencher\u{200b}_source",
        ] {
            assert!(!is_reserved(key), "{key:?}");
        }
    }

    #[test]
    fn is_valid_parameter_key_true() {
        for value in ["size_mb", "op", "fsync", "threads", "1", LEN_64_STR] {
            assert_eq!(true, is_valid_parameter_key(value), "{value}");
        }
    }

    #[test]
    fn is_valid_parameter_key_false() {
        for value in [LEN_0_STR, LEN_65_STR, " ", "\r", " lead", "trail "] {
            assert_eq!(false, is_valid_parameter_key(value), "{value}");
        }
    }

    #[test]
    fn is_valid_parameter_value_true() {
        for value in [LEN_0_STR, "read", "write", "sequential", LEN_64_STR] {
            assert_eq!(true, is_valid_parameter_value(value), "{value}");
        }
    }

    #[test]
    fn is_valid_parameter_value_false() {
        for value in [LEN_65_STR, " ", "\r", " lead", "trail "] {
            assert_eq!(false, is_valid_parameter_value(value), "{value}");
        }
    }

    #[test]
    fn parameter_key_serde_roundtrip() {
        let parameter_key: ParameterKey = serde_json::from_str("\"size_mb\"").unwrap();
        assert_eq!(parameter_key.as_ref(), "size_mb");
        let json = serde_json::to_string(&parameter_key).unwrap();
        assert_eq!(json, "\"size_mb\"");

        serde_json::from_str::<ParameterKey>("\"\"").unwrap_err();
    }

    #[test]
    fn parameter_value_serde_roundtrip() {
        let parameter_value: ParameterValue = serde_json::from_str("\"read\"").unwrap();
        assert_eq!(parameter_value.as_ref(), "read");
        let json = serde_json::to_string(&parameter_value).unwrap();
        assert_eq!(json, "\"read\"");

        let empty: ParameterValue = serde_json::from_str("\"\"").unwrap();
        assert_eq!(empty.as_ref(), "");
    }
}
