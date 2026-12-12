#![expect(clippy::print_stdout, reason = "CLI task reports what it changed")]

mod parser;
mod task;

use task::Task;

fn main() -> anyhow::Result<()> {
    let task = Task::new()?;
    task.exec()
}
