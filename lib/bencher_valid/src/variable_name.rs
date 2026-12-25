use derive_more::Display;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::ValidError;

/// The name of a variable in an [`Expression`](crate::Expression): `[a-z_][a-z0-9_]*`.
#[derive(Debug, Display, Clone, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
#[serde(try_from = "String")]
pub struct VariableName(String);

impl VariableName {
    pub const MAX_LEN: usize = 32;

    /// Whether `word` is spelled like a variable name, however long it is.
    pub(crate) fn is_spelling(word: &str) -> bool {
        word.starts_with(|c: char| c.is_ascii_lowercase() || c == '_')
            && word
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
    }

    /// How a formula spells `text`: with a `_` for every character that a name cannot hold in its
    /// place. Text that is too long for a name is spelled in full, which no name matches.
    pub fn spelling(text: &str) -> String {
        text.chars()
            .enumerate()
            .map(|(place, c)| {
                if c.is_ascii_lowercase() || (place > 0 && c.is_ascii_digit()) {
                    c
                } else {
                    '_'
                }
            })
            .collect()
    }
}

impl TryFrom<String> for VariableName {
    type Error = ValidError;

    fn try_from(name: String) -> Result<Self, Self::Error> {
        if name.len() <= Self::MAX_LEN && Self::is_spelling(&name) {
            Ok(Self(name))
        } else {
            Err(ValidError::VariableName(name))
        }
    }
}

impl FromStr for VariableName {
    type Err = ValidError;

    fn from_str(name: &str) -> Result<Self, Self::Err> {
        Self::try_from(name.to_owned())
    }
}

impl AsRef<str> for VariableName {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl From<VariableName> for String {
    fn from(name: VariableName) -> Self {
        name.0
    }
}

#[cfg(test)]
mod tests {
    use hegel::{TestCase, generators as gs};
    use pretty_assertions::assert_eq;

    use super::VariableName;

    #[test]
    fn a_spelling_has_an_underscore_for_what_a_name_cannot_hold() {
        for (text, spelling) in [
            ("latency", "latency"),
            ("input_bytes", "input_bytes"),
            ("build-time", "build_time"),
            ("Input Bytes", "_nput__ytes"),
            ("99th", "_9th"),
            ("p99", "p99"),
            ("d\u{e9}bit", "d_bit"),
        ] {
            assert_eq!(VariableName::spelling(text), spelling);
        }
    }

    /// Names, names around the longest, near misses, and any text at all.
    fn candidate() -> impl gs::PrintableGenerator<String> {
        hegel::one_of!(
            gs::from_regex("[a-z_][a-z0-9_]*"),
            gs::from_regex("[a-z_][a-z0-9_]{30,32}"),
            gs::text().alphabet("az09_AZ -.\u{e9}\u{663}"),
            gs::text(),
        )
    }

    #[hegel::test]
    #[hegel::explicit_test_case(name = "input_bytes".to_owned())]
    #[hegel::explicit_test_case(name = "_".to_owned())]
    #[hegel::explicit_test_case(name = "p99".to_owned())]
    #[hegel::explicit_test_case(name = "a".repeat(32))]
    #[hegel::explicit_test_case(name = "a".repeat(33))]
    #[hegel::explicit_test_case(name = "".to_owned())]
    #[hegel::explicit_test_case(name = "99th".to_owned())]
    #[hegel::explicit_test_case(name = "Latency".to_owned())]
    #[hegel::explicit_test_case(name = "inputBytes".to_owned())]
    #[hegel::explicit_test_case(name = "file-size".to_owned())]
    fn property_accepts_exactly_the_name_grammar(tc: TestCase) {
        let name = tc.draw(candidate());
        let valid = matches!(name.chars().next(), Some('a'..='z' | '_'))
            && name
                .chars()
                .all(|c| matches!(c, 'a'..='z' | '0'..='9' | '_'))
            && name.len() <= 32;
        let json = serde_json::to_string(&name).unwrap();
        let parsed = serde_json::from_str::<VariableName>(&json);
        assert_eq!(parsed.is_ok(), valid, "{name}");
        if let Ok(parsed) = parsed {
            assert_eq!(serde_json::to_string(&parsed).unwrap(), json);
        }
    }
}
