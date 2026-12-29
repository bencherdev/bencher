use derive_more::Display;
#[cfg(feature = "schema")]
use schemars::JsonSchema;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::{ValidError, is_visible};

const MAX_LEN: usize = 255;

/// The directory of a setup, relative to the root of its repository.
///
/// It has `/` separators on every system, so a `\` is refused. No part is empty, `.`, or `..`,
/// and it is one line of visible text. It is at most 255 bytes.
#[typeshare::typeshare]
#[derive(Debug, Display, Clone, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(try_from = "String")]
#[cfg_attr(feature = "db", derive(diesel::FromSqlRow, diesel::AsExpression))]
#[cfg_attr(feature = "db", diesel(sql_type = diesel::sql_types::Text))]
pub struct SetupDirectory(String);

#[cfg(feature = "db")]
crate::typed_string!(SetupDirectory);

impl TryFrom<String> for SetupDirectory {
    type Error = ValidError;

    fn try_from(directory: String) -> Result<Self, Self::Error> {
        if is_valid_setup_directory(&directory) {
            Ok(Self(directory))
        } else {
            Err(ValidError::SetupDirectory(directory))
        }
    }
}

impl FromStr for SetupDirectory {
    type Err = ValidError;

    fn from_str(directory: &str) -> Result<Self, Self::Err> {
        Self::try_from(directory.to_owned())
    }
}

impl AsRef<str> for SetupDirectory {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl From<SetupDirectory> for String {
    fn from(directory: SetupDirectory) -> Self {
        directory.0
    }
}

fn is_valid_setup_directory(directory: &str) -> bool {
    directory.len() <= MAX_LEN
        && !directory.contains('\\')
        && is_visible(directory)
        && !directory
            .split('/')
            .any(|part| matches!(part, "" | "." | ".."))
}

#[cfg(test)]
mod tests {
    use super::{MAX_LEN, SetupDirectory};

    #[test]
    fn directory_stays_below_the_root() {
        for directory in [
            "services",
            "services/gateway",
            ".github/workflows",
            "crates/...",
            "my crate/caf\u{e9}",
            &"a".repeat(MAX_LEN),
        ] {
            assert_eq!(
                directory.parse::<SetupDirectory>().unwrap().as_ref(),
                directory
            );
        }
        for directory in [
            "",
            "/",
            "/services",
            "services/",
            "services//gateway",
            ".",
            "..",
            "./services",
            "services/../../etc",
            "services/..",
            "services\\gateway",
            "services\n",
            "services/\u{1b}[31m",
            "services/\u{85}",
            "services/\u{202e}yawetag",
            "services/gate\u{200b}way",
            &"a".repeat(MAX_LEN + 1),
        ] {
            directory.parse::<SetupDirectory>().unwrap_err();
        }
    }

    // Kills an error that prints the escape sequence of a hostile directory to a terminal.
    #[test]
    fn an_error_escapes_control_characters() {
        let error = "\u{1b}[31m".parse::<SetupDirectory>().unwrap_err();
        assert!(!error.to_string().contains('\u{1b}'), "{error}");
    }
}
