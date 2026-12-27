use derive_more::Display;
#[cfg(feature = "schema")]
use schemars::JsonSchema;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::ValidError;

const MAX_LEN: usize = 32;

/// The coding agent that runs `bencher init`, by its slug, such as `claude-code`: 1 to 32
/// lowercase ASCII letters, digits, or `-`, starting with a letter.
#[typeshare::typeshare]
#[derive(Debug, Display, Clone, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(try_from = "String")]
#[cfg_attr(feature = "db", derive(diesel::FromSqlRow, diesel::AsExpression))]
#[cfg_attr(feature = "db", diesel(sql_type = diesel::sql_types::Text))]
pub struct SetupAgent(String);

#[cfg(feature = "db")]
crate::typed_string!(SetupAgent);

impl TryFrom<String> for SetupAgent {
    type Error = ValidError;

    fn try_from(agent: String) -> Result<Self, Self::Error> {
        if is_valid_setup_agent(&agent) {
            Ok(Self(agent))
        } else {
            Err(ValidError::SetupAgent(agent))
        }
    }
}

impl FromStr for SetupAgent {
    type Err = ValidError;

    fn from_str(agent: &str) -> Result<Self, Self::Err> {
        Self::try_from(agent.to_owned())
    }
}

impl AsRef<str> for SetupAgent {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl From<SetupAgent> for String {
    fn from(agent: SetupAgent) -> Self {
        agent.0
    }
}

fn is_valid_setup_agent(agent: &str) -> bool {
    agent.len() <= MAX_LEN
        && agent.starts_with(|c: char| c.is_ascii_lowercase())
        && agent
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}

#[cfg(test)]
mod tests {
    use super::{MAX_LEN, SetupAgent};

    #[test]
    fn agent_is_a_slug_that_starts_with_a_letter() {
        for agent in ["claude-code", "codex", "a", "a2", &"a".repeat(MAX_LEN)] {
            assert_eq!(agent.parse::<SetupAgent>().unwrap().as_ref(), agent);
        }
        for agent in [
            "",
            "Claude",
            "-claude",
            "2claude",
            "claude_code",
            "claude code",
            "claude-code@2.1",
            "claud\u{e9}",
            "claude\n",
            &"a".repeat(MAX_LEN + 1),
        ] {
            agent.parse::<SetupAgent>().unwrap_err();
        }
    }

    // Kills an error that prints the escape sequence of a hostile name to a terminal.
    #[test]
    fn an_error_escapes_control_characters() {
        let error = "\u{1b}[31m".parse::<SetupAgent>().unwrap_err();
        assert!(!error.to_string().contains('\u{1b}'), "{error}");
    }
}
