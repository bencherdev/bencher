//! The coding agent that runs `bencher init`, by the environment that it gives its commands.

use bencher_json::SetupAgent;

/// The variable that is not an agent's own. Its value starts with the agent's name.
const AI_AGENT: &str = "AI_AGENT";
/// The variables of the agents that do not set [`AI_AGENT`].
const AGENTS: [(&str, &str); 6] = [
    ("CLAUDECODE", "claude-code"),
    ("CODEX_SANDBOX", "codex"),
    ("CODEX_CI", "codex"),
    ("CODEX_THREAD_ID", "codex"),
    ("CURSOR_AGENT", "cursor"),
    ("GEMINI_CLI", "gemini-cli"),
];

/// The agent's name alone, without its version, its model, or its session. `var` gives a variable
/// of the environment.
pub fn agent<F>(var: F) -> Option<SetupAgent>
where
    F: Fn(&str) -> Option<String>,
{
    named(&var(AI_AGENT).unwrap_or_default()).or_else(|| {
        AGENTS
            .iter()
            .find(|(variable, _)| var(variable).is_some_and(|value| !value.is_empty()))
            .and_then(|(_, name)| name.parse().ok())
    })
}

/// The name in a value such as `claude-code_2-1-354_agent`.
fn named(value: &str) -> Option<SetupAgent> {
    let name = value.split(['_', '@']).next()?;
    name.to_ascii_lowercase().parse().ok()
}

#[cfg(test)]
mod tests {
    use super::agent;

    fn named(environment: &[(&str, &str)]) -> Option<String> {
        agent(|name| {
            environment
                .iter()
                .find(|(variable, _)| *variable == name)
                .map(|(_, value)| (*value).to_owned())
        })
        .map(String::from)
    }

    #[test]
    fn each_agent_has_its_variable() {
        for (variable, name) in [
            ("CLAUDECODE", "claude-code"),
            ("CODEX_SANDBOX", "codex"),
            ("CODEX_CI", "codex"),
            ("CODEX_THREAD_ID", "codex"),
            ("CURSOR_AGENT", "cursor"),
            ("GEMINI_CLI", "gemini-cli"),
        ] {
            assert_eq!(named(&[(variable, "1")]).as_deref(), Some(name));
            assert_eq!(named(&[(variable, "")]), None, "{variable}");
        }
        assert_eq!(named(&[]), None);
    }

    // Kills a version, a model, or a session that goes to the server.
    #[test]
    fn ai_agent_gives_only_a_name() {
        for (value, name) in [
            ("claude-code_2-1-354_agent", "claude-code"),
            ("Goose@1.2.3", "goose"),
            ("cursor", "cursor"),
        ] {
            assert_eq!(named(&[("AI_AGENT", value)]).as_deref(), Some(name));
        }
        // It comes before the variable of an agent, unless it has no name
        assert_eq!(
            named(&[("AI_AGENT", "goose_1"), ("CLAUDECODE", "1")]).as_deref(),
            Some("goose")
        );
        for value in ["", "_1", "2.1", "my agent"] {
            assert_eq!(named(&[("AI_AGENT", value)]), None, "{value}");
            assert_eq!(
                named(&[("AI_AGENT", value), ("CLAUDECODE", "1")]).as_deref(),
                Some("claude-code"),
                "{value}"
            );
        }
    }
}
