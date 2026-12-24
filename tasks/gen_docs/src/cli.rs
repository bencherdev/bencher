//! The CLI's command tree as JSON, for its reference docs.

use bencher_cli::CliBencher;
use bencher_json::{BENCHER_API_URL_STR, PROD_BENCHER_API_URL_STR};
use clap::{Arg, ArgAction, Command, CommandFactory as _};
use serde::Serialize;

/// Where the command tree is checked in, from the workspace root.
pub const CLI_JSON_PATH: &str = "services/cli/cli.json";

/// The heading of the flags that reach the API server, which are the same on every command.
pub const BACKEND_HEADING: &str = "Backend";

#[derive(Debug, Serialize)]
pub struct JsonCliReference {
    /// Each flag under the backend heading, written once for every command that takes it.
    pub backend: Vec<JsonCliArg>,
    /// Each group of backend flags, written once for every command that takes its flags.
    pub backend_groups: Vec<JsonCliGroup>,
    pub command: JsonCliCommand,
}

#[derive(Debug, Serialize)]
pub struct JsonCliCommand {
    /// Each name from `bencher` down to this command.
    pub path: Vec<String>,
    pub usage: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub about: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub long_about: Option<String>,
    /// Every argument the command shows, besides its backend flags.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<JsonCliArg>,
    /// The id of each backend flag the command takes, in its order.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub backend: Vec<String>,
    /// The groups of arguments, besides the backend flags' groups, whose members exclude each
    /// other or one of which is required.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub groups: Vec<JsonCliGroup>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub subcommands: Vec<Self>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct JsonCliGroup {
    pub id: String,
    pub args: Vec<String>,
    /// Whether more than one of the group's arguments may be given.
    pub multiple: bool,
    /// Whether one of the group's arguments must be given.
    pub required: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct JsonCliArg {
    pub id: String,
    /// The long flag without its dashes, or `None` for a positional argument.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub long: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub short: Option<char>,
    /// The group the help shows the argument under, or `None` for the default group.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub heading: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub value_names: Vec<String>,
    #[serde(skip_serializing_if = "is_false")]
    pub takes_value: bool,
    #[serde(skip_serializing_if = "is_false")]
    pub repeatable: bool,
    #[serde(skip_serializing_if = "is_false")]
    pub required: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub env: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub default_values: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub possible_values: Vec<JsonCliValue>,
    /// The id of each shown argument this one cannot be given with.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub conflicts_with: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub help: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub long_help: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct JsonCliValue {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub help: Option<String>,
}

#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde passes a reference"
)]
fn is_false(value: &bool) -> bool {
    !value
}

/// Every command the CLI shows, from `bencher` down, with every argument it shows.
pub fn cli_reference() -> anyhow::Result<JsonCliReference> {
    let mut bencher = CliBencher::command();
    bencher.build();
    let mut backend = Vec::new();
    let mut backend_groups = Vec::new();
    let command = json_command(&bencher, Vec::new(), &mut backend, &mut backend_groups)?;
    Ok(JsonCliReference {
        backend,
        backend_groups,
        command,
    })
}

/// The checked-in form of [`cli_reference`].
pub fn cli_json() -> anyhow::Result<String> {
    Ok(crate::pretty(&cli_reference()?)?)
}

/// A default as a released CLI shows it: a debug build points `--host` at a local API server.
fn released_default(value: String) -> String {
    if value == BENCHER_API_URL_STR {
        PROD_BENCHER_API_URL_STR.to_owned()
    } else {
        value
    }
}

fn json_command(
    command: &Command,
    mut path: Vec<String>,
    backend: &mut Vec<JsonCliArg>,
    backend_groups: &mut Vec<JsonCliGroup>,
) -> anyhow::Result<JsonCliCommand> {
    path.push(command.get_name().to_owned());
    let usage = command.clone().render_usage().to_string();
    let usage = usage.strip_prefix("Usage: ").unwrap_or(&usage).to_owned();
    let mut args = Vec::new();
    let mut backend_ids = Vec::new();
    for arg in command
        .get_arguments()
        .filter(|arg| shown_arg(arg))
        .map(|arg| json_arg(command, arg))
    {
        if arg.heading.as_deref() != Some(BACKEND_HEADING) {
            args.push(arg);
            continue;
        }
        if let Some(known) = backend.iter().find(|known| known.id == arg.id) {
            anyhow::ensure!(
                *known == arg,
                "`--{id}` under {BACKEND_HEADING} differs on `{path}`",
                id = arg.id,
                path = path.join(" ")
            );
        } else {
            backend.push(arg.clone());
        }
        backend_ids.push(arg.id);
    }
    let subcommands = command
        .get_subcommands()
        .filter(|subcommand| !subcommand.is_hide_set() && subcommand.get_name() != "help")
        .map(|subcommand| json_command(subcommand, path.clone(), backend, backend_groups))
        .collect::<anyhow::Result<_>>()?;
    let mut groups = Vec::new();
    for group in json_groups(command) {
        if !group.args.iter().all(|id| backend_ids.contains(id)) {
            groups.push(group);
            continue;
        }
        if let Some(known) = backend_groups.iter().find(|known| known.id == group.id) {
            anyhow::ensure!(
                *known == group,
                "the `{id}` group differs on `{path}`",
                id = group.id,
                path = path.join(" ")
            );
        } else {
            backend_groups.push(group);
        }
    }
    Ok(JsonCliCommand {
        usage,
        about: command.get_about().map(ToString::to_string),
        long_about: command.get_long_about().map(ToString::to_string),
        groups,
        args,
        backend: backend_ids,
        subcommands,
        path,
    })
}

/// An argument the help lists, besides `--help` and `--version`.
fn shown_arg(arg: &Arg) -> bool {
    !arg.is_hide_set()
        && !matches!(
            arg.get_action(),
            ArgAction::Help | ArgAction::HelpShort | ArgAction::HelpLong | ArgAction::Version
        )
}

/// The groups that constrain the arguments: those the derive makes for each flattened struct
/// allow every member and require none, so they constrain nothing and are left out.
fn json_groups(command: &Command) -> Vec<JsonCliGroup> {
    command
        .get_groups()
        .map(|group| {
            let mut group = group.clone();
            JsonCliGroup {
                id: group.get_id().to_string(),
                args: group.get_args().map(ToString::to_string).collect(),
                multiple: group.is_multiple(),
                required: group.is_required_set(),
            }
        })
        .filter(|group| !group.multiple || group.required)
        .collect()
}

fn json_arg(command: &Command, arg: &Arg) -> JsonCliArg {
    let takes_value = arg.get_action().takes_values();
    // An on or off flag is off unless it is given, which is no default to show.
    let is_flag = matches!(
        arg.get_action(),
        ArgAction::SetTrue | ArgAction::SetFalse | ArgAction::Count
    );
    JsonCliArg {
        id: arg.get_id().to_string(),
        long: arg.get_long().map(ToOwned::to_owned),
        short: arg.get_short(),
        heading: arg.get_help_heading().map(ToOwned::to_owned),
        value_names: if takes_value {
            arg.get_value_names().map_or_else(
                || vec![arg.get_id().as_str().to_uppercase()],
                |names| names.iter().map(ToString::to_string).collect(),
            )
        } else {
            Vec::new()
        },
        takes_value,
        repeatable: matches!(arg.get_action(), ArgAction::Append | ArgAction::Count)
            || arg
                .get_num_args()
                .is_some_and(|range| range.max_values() > 1),
        required: arg.is_required_set(),
        env: arg.get_env().map(|env| env.to_string_lossy().into_owned()),
        default_values: if is_flag {
            Vec::new()
        } else {
            arg.get_default_values()
                .iter()
                .map(|value| released_default(value.to_string_lossy().into_owned()))
                .collect()
        },
        possible_values: if takes_value {
            arg.get_possible_values()
                .into_iter()
                .filter(|value| !value.is_hide_set())
                .map(|value| JsonCliValue {
                    name: value.get_name().to_owned(),
                    help: value.get_help().map(ToString::to_string),
                })
                .collect()
        } else {
            Vec::new()
        },
        conflicts_with: command
            .get_arg_conflicts_with(arg)
            .into_iter()
            .filter(|conflict| shown_arg(conflict))
            .map(|conflict| conflict.get_id().to_string())
            .collect(),
        help: arg.get_help().map(ToString::to_string),
        long_help: arg.get_long_help().map(ToString::to_string),
    }
}

#[cfg(all(test, feature = "plus"))]
mod tests {
    use super::{
        BACKEND_HEADING, CLI_JSON_PATH, JsonCliArg, JsonCliCommand, cli_json, cli_reference,
    };

    fn command<'a>(root: &'a JsonCliCommand, path: &[&str]) -> Option<&'a JsonCliCommand> {
        path.iter().try_fold(root, |command, name| {
            command
                .subcommands
                .iter()
                .find(|subcommand| subcommand.path.last().is_some_and(|last| last == name))
        })
    }

    fn arg<'a>(args: &'a [JsonCliArg], long: &str) -> Option<&'a JsonCliArg> {
        args.iter().find(|arg| arg.long.as_deref() == Some(long))
    }

    fn every_command(command: &JsonCliCommand) -> Vec<&JsonCliCommand> {
        std::iter::once(command)
            .chain(command.subcommands.iter().flat_map(every_command))
            .collect()
    }

    // Kills a stale checked-in file: a new, renamed, or reworded flag lands with its JSON.
    #[test]
    fn cli_json_is_current() {
        let path = format!("{}/../../{CLI_JSON_PATH}", env!("CARGO_MANIFEST_DIR"));
        let checked_in = std::fs::read_to_string(&path).unwrap_or_default();
        assert!(
            checked_in == cli_json().unwrap(),
            "{CLI_JSON_PATH} is stale: run `cargo gen-docs cli`"
        );
    }

    // Kills a run that loses an environment variable, a default, a value name, a heading, a
    // short flag, a value's help, a conflict, or a group, that shows an on or off flag's
    // default, or that shows a hidden flag or `--help`.
    #[test]
    fn cli_reference_carries_each_run_flag() {
        let reference = cli_reference().unwrap();
        let run = command(&reference.command, &["run"]).unwrap();
        assert_eq!(run.path, ["bencher", "run"]);
        assert!(run.usage.starts_with("bencher run "), "{}", run.usage);
        assert_eq!(run.about.as_deref(), Some("Run benchmarks"));

        let adapter = arg(&run.args, "adapter").unwrap();
        assert_eq!(adapter.default_values, ["magic"]);
        assert_eq!(adapter.env.as_deref(), Some("BENCHER_ADAPTER"));
        assert!(
            adapter
                .possible_values
                .iter()
                .any(|value| value.name == "rust_criterion")
        );

        let threshold_metric = arg(&run.args, "threshold-metric").unwrap();
        assert_eq!(threshold_metric.heading.as_deref(), Some("Thresholds"));
        assert_eq!(threshold_metric.value_names, ["THRESHOLD_METRIC"]);
        assert!(threshold_metric.repeatable);
        assert!(
            threshold_metric
                .long_help
                .as_deref()
                .is_some_and(|help| help.contains("Refused at BMF version 0")),
            "{:?}",
            threshold_metric.long_help
        );

        let error_on_alert = arg(&run.args, "error-on-alert").unwrap();
        assert!(!error_on_alert.takes_value && error_on_alert.value_names.is_empty());
        assert_eq!(error_on_alert.default_values, Vec::<String>::new());
        assert!(
            arg(&run.args, "job")
                .unwrap()
                .conflicts_with
                .contains(&"branch".to_owned())
        );
        assert!(run.groups.iter().any(|group| group.id == "remote_job"
            && group.args == ["image", "job"]
            && !group.multiple));
        assert!(
            run.groups
                .iter()
                .all(|group| !group.multiple || group.required),
            "a derive's own group is listed"
        );
        assert_eq!(arg(&run.args, "quiet").unwrap().short, Some('q'));
        assert!(
            arg(&run.args, "format")
                .unwrap()
                .possible_values
                .iter()
                .any(|value| value.name == "json" && value.help.as_deref() == Some("JSON"))
        );

        let command_arg = run.args.iter().find(|arg| arg.id == "command").unwrap();
        assert_eq!(command_arg.long, None);
        assert_eq!(command_arg.env.as_deref(), Some("BENCHER_CMD"));

        for hidden in [
            "deprecated",
            "ci_callback_token",
            "profile",
            "help",
            "version",
        ] {
            assert!(
                run.args.iter().all(|arg| arg.id != hidden),
                "`{hidden}` is shown"
            );
        }
    }

    // Kills a debug build's local `--host`, a backend flag left on a command, and a command that
    // loses which backend flags it takes.
    #[test]
    fn cli_reference_writes_the_backend_once() {
        let reference = cli_reference().unwrap();
        let host = arg(&reference.backend, "host").unwrap();
        assert_eq!(host.env.as_deref(), Some("BENCHER_HOST"));
        assert_eq!(host.default_values, ["https://api.bencher.dev"]);
        assert_eq!(host.value_names, ["URL"]);
        assert_eq!(host.heading.as_deref(), Some(BACKEND_HEADING));
        assert!(host.takes_value && !host.repeatable && !host.required);

        let run = command(&reference.command, &["run"]).unwrap();
        assert_eq!(
            run.backend,
            [
                "host",
                "token",
                "key",
                "insecure_host",
                "native_tls",
                "timeout",
                "attempts",
                "retry_after",
                "max_retry_after",
                "strict"
            ]
        );
        assert!(
            run.args
                .iter()
                .all(|arg| arg.heading.as_deref() != Some(BACKEND_HEADING))
        );
        // `--token` and `--key` exclude each other through their group, written once.
        assert!(
            reference
                .backend_groups
                .iter()
                .any(|group| group.id == "bencher_credential"
                    && group.args == ["token", "key"]
                    && !group.multiple)
        );
        assert!(
            run.groups
                .iter()
                .all(|group| group.id != "bencher_credential")
        );
        // Signing in names a host but sends no credential.
        let login = command(&reference.command, &["auth", "login"]).unwrap();
        assert!(
            login.backend.contains(&"host".to_owned()),
            "{:?}",
            login.backend
        );
        assert!(
            !login.backend.contains(&"key".to_owned()),
            "{:?}",
            login.backend
        );
    }

    // Kills a tree that drops nested subcommands or lists the generated `help` subcommand.
    #[test]
    fn cli_reference_walks_every_command() {
        let reference = cli_reference().unwrap();
        assert_eq!(reference.command.path, ["bencher"]);
        let branch_list = command(&reference.command, &["branch", "list"]).unwrap();
        assert_eq!(branch_list.path, ["bencher", "branch", "list"]);
        assert!(
            branch_list.usage.starts_with("bencher branch list "),
            "{}",
            branch_list.usage
        );

        let commands = every_command(&reference.command);
        assert!(commands.len() > 100, "{}", commands.len());
        assert!(
            commands
                .iter()
                .all(|command| command.path.last().is_some_and(|name| name != "help")),
            "the generated `help` subcommand is listed"
        );
    }
}
