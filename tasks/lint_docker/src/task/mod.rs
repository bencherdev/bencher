use std::fs;

use anyhow::Context as _;
use camino::{Utf8Path, Utf8PathBuf};
use clap::Parser as _;

use crate::parser::TaskLintDocker;

mod dockerfile;

/// Directories that hold what others wrote.
const SKIPPED: [&str; 2] = ["target", "node_modules"];

#[derive(Debug)]
pub struct Task {
    root: Utf8PathBuf,
}

impl TryFrom<TaskLintDocker> for Task {
    type Error = anyhow::Error;

    fn try_from(parser: TaskLintDocker) -> Result<Self, Self::Error> {
        let TaskLintDocker { root } = parser;
        let root = match root {
            Some(root) => root,
            // `cargo run` names the task's own directory in the checkout it runs from, which a
            // binary built in another checkout and shared through a target directory does not.
            None => std::env::var("CARGO_MANIFEST_DIR")
                .map(|dir| Utf8PathBuf::from(dir).join("../.."))
                .context("Pass --root, or run the task with `cargo lint-docker`")?,
        };
        let root = root
            .canonicalize_utf8()
            .with_context(|| format!("Failed to find the workspace root {root}"))?;
        Ok(Self { root })
    }
}

impl Task {
    pub fn new() -> anyhow::Result<Self> {
        TaskLintDocker::parse().try_into()
    }

    pub fn exec(&self) -> anyhow::Result<()> {
        let mut dockerfiles = Vec::new();
        find(&self.root, &mut dockerfiles)?;
        dockerfiles.sort();
        anyhow::ensure!(!dockerfiles.is_empty(), "No Dockerfile under {}", self.root);
        let mut count = 0usize;
        for path in &dockerfiles {
            let text =
                fs::read_to_string(path).with_context(|| format!("Failed to read {path}"))?;
            let path = path.strip_prefix(&self.root).unwrap_or(path);
            for (line, unpinned) in dockerfile::lint(&text) {
                println!("{path}:{line}: {unpinned}");
                count += 1;
            }
        }
        anyhow::ensure!(count == 0, "{count} unpinned input(s)");
        println!("{} Dockerfiles pin their inputs", dockerfiles.len());
        Ok(())
    }
}

fn find(dir: &Utf8Path, dockerfiles: &mut Vec<Utf8PathBuf>) -> anyhow::Result<()> {
    let entries = dir
        .read_dir_utf8()
        .with_context(|| format!("Failed to read {dir}"))?;
    for entry in entries {
        let entry = entry.with_context(|| format!("Failed to read {dir}"))?;
        let name = entry.file_name();
        if entry.file_type()?.is_dir() {
            if !SKIPPED.contains(&name) {
                find(entry.path(), dockerfiles)?;
            }
        } else if name == "Dockerfile" || name.ends_with(".Dockerfile") {
            dockerfiles.push(entry.path().to_owned());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs;

    use camino::{Utf8Path, Utf8PathBuf};

    use super::Task;

    fn write(root: &Utf8Path, path: &str, text: &str) {
        let path = root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn exec(root: &Utf8Path) -> Result<(), String> {
        let task = Task {
            root: root.to_owned(),
        };
        task.exec().map_err(|e| e.to_string())
    }

    // Kills a task that succeeds although it found something, or read nothing, one that reads only
    // some of the Dockerfiles, and one that reads those of a dependency.
    #[test]
    fn the_task_fails_until_each_dockerfile_pins_its_inputs() {
        let dir = tempfile::tempdir().unwrap();
        let root = Utf8PathBuf::from_path_buf(dir.path().to_owned()).unwrap();
        for path in [
            "README.md",
            "target/a/Dockerfile",
            "a/node_modules/a/Dockerfile",
        ] {
            write(&root, path, "FROM rust:1\n");
        }
        assert_eq!(exec(&root), Err(format!("No Dockerfile under {root}")));

        for path in ["Dockerfile", "services/a/Dockerfile", "docker/a.Dockerfile"] {
            write(
                &root,
                path,
                "FROM rust:1\nRUN curl https://a.example/init.sh | sh\n",
            );
            assert_eq!(exec(&root), Err("2 unpinned input(s)".to_owned()), "{path}");
            write(&root, path, "FROM rust:1@sha256:0a\n");
            assert_eq!(exec(&root), Ok(()), "{path}");
        }
    }
}
