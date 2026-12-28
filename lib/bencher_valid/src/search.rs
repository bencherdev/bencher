#[cfg(feature = "schema")]
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{BenchmarkName, ValidError};

/// The text that a name, slug, or UUID in a list holds, of at most 1,024 bytes.
/// Every character means itself, and the case of an ASCII letter does not matter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(try_from = "String")]
pub struct Search(
    #[cfg_attr(feature = "schema", schemars(length(max = "Search::MAX_LEN")))] String,
);

impl Search {
    /// The most bytes of a search, as many as the longest name in any list, a benchmark's.
    pub const MAX_LEN: usize = BenchmarkName::MAX_LEN;
}

impl TryFrom<String> for Search {
    type Error = ValidError;

    fn try_from(search: String) -> Result<Self, Self::Error> {
        if search.len() <= Self::MAX_LEN {
            Ok(Self(search))
        } else {
            Err(ValidError::Search(search.len()))
        }
    }
}

impl AsRef<str> for Search {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

#[cfg(test)]
mod tests {
    use super::Search;

    // Fails if a search of as many bytes as the longest name is refused, if one of a byte more is
    // taken, as a count of characters takes it, or if the refusal does not name the limit.
    #[test]
    fn a_search_holds_as_many_bytes_as_the_longest_name() {
        for longest in ["a".repeat(1024), "\u{e9}".repeat(512), String::new()] {
            assert_eq!(Search::try_from(longest.clone()).unwrap().as_ref(), longest);
        }
        for longer in ["a".repeat(1025), "\u{e9}".repeat(513)] {
            let error = Search::try_from(longer).unwrap_err().to_string();
            assert!(error.contains("at most 1024 bytes"), "{error}");
        }
    }
}
