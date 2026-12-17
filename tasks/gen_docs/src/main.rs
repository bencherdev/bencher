//! Write the generated docs reference: JSON files that the docs pages are built from.

mod api;
mod cli;
mod errors;
mod harness;

use std::fs;

use clap::{Parser, Subcommand};
use serde::Serialize;

#[derive(Parser, Debug)]
struct TaskDocs {
    /// The one file to write, or every file if not set
    #[clap(subcommand)]
    sub: Option<TaskSub>,
}

#[derive(Subcommand, Debug, Clone, Copy, PartialEq, Eq)]
enum TaskSub {
    /// The CLI's command tree
    Cli,
    /// The benchmark harnesses
    Harnesses,
    /// The API reference's groups, read from the `OpenAPI` spec
    Api,
    /// The error codes
    Errors,
}

fn main() -> anyhow::Result<()> {
    let task = TaskDocs::parse();
    let all = task.sub.is_none();
    let write = |sub| all || task.sub == Some(sub);
    if write(TaskSub::Cli) {
        write_file(cli::CLI_JSON_PATH, &cli::cli_json()?)?;
    }
    if write(TaskSub::Harnesses) {
        write_file(harness::HARNESSES_JSON_PATH, &harness::harnesses_json(".")?)?;
    }
    if write(TaskSub::Api) {
        write_file(api::API_GROUPS_JSON_PATH, &api::api_groups_json(".")?)?;
    }
    if write(TaskSub::Errors) {
        write_file(errors::ERRORS_JSON_PATH, &errors::errors_json()?)?;
    }
    Ok(())
}

#[expect(clippy::print_stdout, reason = "CLI task output")]
fn write_file(path: &str, json: &str) -> anyhow::Result<()> {
    fs::write(path, json)?;
    println!("Saved to: {path}");
    Ok(())
}

/// Pretty JSON with a final newline, the form each file is checked in as.
fn pretty<T>(value: &T) -> serde_json::Result<String>
where
    T: Serialize,
{
    let mut json = serde_json::to_string_pretty(value)?;
    json.push('\n');
    Ok(json)
}
