use std::{collections::BTreeSet, process::Command};

use anyhow::Context as _;
use camino::{Utf8Path, Utf8PathBuf};
use clap::Parser as _;

use crate::parser::TaskMergeTests;

mod krate;
mod references;
mod rewrite;
mod workspace;

#[derive(Debug)]
pub struct Task {
    check: bool,
    root: Utf8PathBuf,
}

impl TryFrom<TaskMergeTests> for Task {
    type Error = anyhow::Error;

    fn try_from(parser: TaskMergeTests) -> Result<Self, Self::Error> {
        let TaskMergeTests { check, root } = parser;
        let root = match root {
            Some(root) => root,
            // `cargo run` names the task's own directory in the checkout it runs from, which a
            // binary built in another checkout and shared through a target directory does not.
            None => std::env::var("CARGO_MANIFEST_DIR")
                .map(|dir| Utf8PathBuf::from(dir).join("../.."))
                .context("Pass --root, or run the task with `cargo merge-tests`")?,
        };
        let root = root
            .canonicalize_utf8()
            .with_context(|| format!("Failed to find the workspace root {root}"))?;
        Ok(Self { check, root })
    }
}

impl Task {
    pub fn new() -> anyhow::Result<Self> {
        TaskMergeTests::parse().try_into()
    }

    pub fn exec(&self) -> anyhow::Result<()> {
        let changes = merge_tests(&self.root, self.check)?;
        for change in &changes.log {
            println!("{change}");
        }
        if self.check {
            anyhow::ensure!(
                changes.log.is_empty(),
                "{} change(s) needed: run `cargo merge-tests`",
                changes.log.len()
            );
            return Ok(());
        }
        fmt(&self.root, &changes.formatted)?;
        Ok(())
    }
}

/// What a run changed, or would change with `--check`.
#[derive(Debug, Default)]
pub struct Changes {
    pub log: Vec<String>,
    /// The packages merged by this run.
    pub packages: BTreeSet<String>,
    /// The files `rustfmt` formats, by edition: each merged binary's `main.rs`, which brings its
    /// modules, and each other Rust file whose paths changed.
    pub formatted: BTreeSet<(String, Utf8PathBuf)>,
}

pub fn merge_tests(root: &Utf8Path, check: bool) -> anyhow::Result<Changes> {
    let crates = workspace::members(root)?;
    let mut changes = Changes::default();
    let mut plans = Vec::new();
    for krate in &crates {
        plans.extend(krate::plan(root, krate, &mut changes)?);
    }
    if !check {
        for plan in &plans {
            plan.apply()?;
        }
    }
    references::rewrite(root, &crates, check, &mut changes)?;
    for krate in &crates {
        let main = root
            .join(&krate.dir)
            .join("tests")
            .join(krate.short())
            .join("main.rs");
        if main.is_file() {
            changes.formatted.insert((krate.edition.clone(), main));
        }
    }
    Ok(changes)
}

/// Format the merged binaries and the changed files, and nothing else of their packages.
fn fmt(root: &Utf8Path, files: &BTreeSet<(String, Utf8PathBuf)>) -> anyhow::Result<()> {
    let editions: BTreeSet<&str> = files.iter().map(|(edition, _)| edition.as_str()).collect();
    for edition in editions {
        let mut rustfmt = Command::new("rustfmt");
        rustfmt.current_dir(root).args(["--edition", edition]);
        rustfmt.args(
            files
                .iter()
                .filter(|(file_edition, _)| file_edition == edition)
                .map(|(_, file)| file),
        );
        let status = rustfmt.status().context("Failed to run rustfmt")?;
        anyhow::ensure!(status.success(), "rustfmt failed: {status}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs;

    use camino::{Utf8Path, Utf8PathBuf};

    use super::merge_tests;

    fn write(root: &Utf8Path, path: &str, text: &str) {
        let path = root.join(path);
        fs::create_dir_all(path.parent().expect("parent")).expect("create");
        fs::write(path, text).expect("write");
    }

    fn read(root: &Utf8Path, path: &str) -> String {
        fs::read_to_string(root.join(path)).expect("read")
    }

    fn workspace() -> (tempfile::TempDir, Utf8PathBuf) {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = Utf8PathBuf::from_path_buf(dir.path().to_owned()).expect("utf8");
        write(
            &root,
            "Cargo.toml",
            "[workspace]\nmembers = [\n    \"lib/*\",\n]\n",
        );
        write(
            &root,
            "lib/api_demo/Cargo.toml",
            "[package]\nname = \"api_demo\"\n",
        );
        write(
            &root,
            "lib/api_demo/tests/a.rs",
            "//! Reads `tests/b.rs`.\n\nmod common;\n\nuse common::x;\n\nconst X: &str = include_str!(\"data/x.txt\");\n",
        );
        write(&root, "lib/api_demo/tests/b.rs", "#[test]\nfn b() {}\n");
        write(
            &root,
            "lib/api_demo/tests/jobs/main.rs",
            "mod inner;\n#[path = \"../common/mod.rs\"]\nmod common;\n\nuse common::x;\n",
        );
        write(&root, "lib/api_demo/tests/jobs/inner.rs", "use super::x;\n");
        write(&root, "lib/api_demo/tests/common/mod.rs", "pub fn x() {}\n");
        write(&root, "lib/api_demo/tests/data/x.txt", "x");
        write(&root, "lib/one/Cargo.toml", "[package]\nname = \"one\"\n");
        write(&root, "lib/one/tests/only.rs", "#[test]\nfn only() {}\n");
        write(
            &root,
            "README.md",
            "See lib/api_demo/tests/a.rs and lib/api_demo/tests/jobs/main.rs.\n",
        );
        (dir, root)
    }

    #[test]
    fn a_crate_merges_into_one_binary_and_a_rerun_changes_nothing() {
        let (_dir, root) = workspace();
        let changes = merge_tests(&root, false).expect("merge");
        assert_eq!(
            changes.packages.into_iter().collect::<Vec<_>>(),
            ["api_demo"],
            "{:?}",
            changes.log
        );

        let tests = "lib/api_demo/tests";
        assert_eq!(
            read(&root, &format!("{tests}/demo/main.rs")),
            format!(
                "{}\nmod a;\nmod b;\nmod common;\nmod jobs;\n",
                super::krate::MAIN_DOC
            )
        );
        assert_eq!(
            read(&root, &format!("{tests}/demo/a.rs")),
            "//! Reads `tests/demo/b.rs`.\n\n\nuse common::x;\n\nuse crate::common;\n\nconst X: &str = include_str!(\"../data/x.txt\");\n"
        );
        assert_eq!(
            read(&root, &format!("{tests}/demo/jobs/mod.rs")),
            "mod inner;\n\nuse common::x;\n\nuse crate::common;\n"
        );
        assert_eq!(
            read(&root, &format!("{tests}/demo/jobs/inner.rs")),
            "use super::x;\n"
        );
        assert_eq!(
            read(&root, &format!("{tests}/demo/common/mod.rs")),
            "pub fn x() {}\n"
        );
        assert_eq!(read(&root, &format!("{tests}/data/x.txt")), "x");
        for gone in ["a.rs", "b.rs", "jobs", "common"] {
            assert!(
                !root.join(tests).join(gone).exists(),
                "{gone} is still there"
            );
        }
        assert_eq!(
            read(&root, "lib/one/tests/only.rs"),
            "#[test]\nfn only() {}\n"
        );
        assert_eq!(
            read(&root, "README.md"),
            "See lib/api_demo/tests/demo/a.rs and lib/api_demo/tests/demo/jobs/mod.rs.\n"
        );

        let rerun = merge_tests(&root, false).expect("rerun");
        assert!(rerun.log.is_empty(), "{:?}", rerun.log);
    }

    #[test]
    fn a_new_test_file_folds_into_the_merged_binary() {
        let (_dir, root) = workspace();
        merge_tests(&root, false).expect("merge");
        write(
            &root,
            "lib/api_demo/tests/c.rs",
            "mod common;\n\nuse common::x;\n\n#[test]\nfn c() {}\n",
        );
        write(&root, "NOTES.md", "lib/api_demo/tests/b.rs\n");

        let changes = merge_tests(&root, false).expect("fold");
        assert_eq!(changes.log.len(), 2, "{:?}", changes.log);
        assert_eq!(
            read(&root, "lib/api_demo/tests/demo/main.rs"),
            format!(
                "{}\nmod a;\nmod b;\nmod common;\nmod jobs;\nmod c;\n",
                super::krate::MAIN_DOC
            )
        );
        assert_eq!(
            read(&root, "lib/api_demo/tests/demo/c.rs"),
            "\nuse common::x;\n\nuse crate::common;\n\n#[test]\nfn c() {}\n"
        );
        assert_eq!(read(&root, "NOTES.md"), "lib/api_demo/tests/demo/b.rs\n");
    }

    #[test]
    fn a_new_test_binary_directory_folds_into_the_merged_binary() {
        let (_dir, root) = workspace();
        merge_tests(&root, false).expect("merge");
        write(&root, "lib/api_demo/tests/more/main.rs", "mod part;\n");
        write(
            &root,
            "lib/api_demo/tests/more/part.rs",
            "#[test]\nfn part() {}\n",
        );

        let changes = merge_tests(&root, false).expect("fold");
        assert_eq!(changes.log.len(), 1, "{:?}", changes.log);
        assert_eq!(
            read(&root, "lib/api_demo/tests/demo/more/mod.rs"),
            "mod part;\n"
        );
        assert_eq!(
            read(&root, "lib/api_demo/tests/demo/more/part.rs"),
            "#[test]\nfn part() {}\n"
        );
        assert!(
            !root.join("lib/api_demo/tests/more").exists(),
            "the binary directory is still there"
        );
    }

    #[test]
    fn a_test_file_beside_test_binary_directories_merges() {
        let (_dir, root) = workspace();
        fs::remove_file(root.join("lib/api_demo/tests/b.rs")).expect("remove");
        fs::remove_file(root.join("README.md")).expect("remove");
        let changes = merge_tests(&root, false).expect("merge");
        assert_eq!(changes.log.len(), 1, "{:?}", changes.log);
        assert_eq!(
            read(&root, "lib/api_demo/tests/demo/main.rs"),
            format!(
                "{}\nmod a;\nmod common;\nmod jobs;\n",
                super::krate::MAIN_DOC
            )
        );
    }

    // Kills a `mod` already in `main.rs` declared again when its file folds in.
    #[test]
    fn a_folded_module_main_already_declares_is_declared_once() {
        let (_dir, root) = workspace();
        merge_tests(&root, false).expect("merge");
        let main = "lib/api_demo/tests/demo/main.rs";
        let declared = format!("{}mod c;\n", read(&root, main));
        write(&root, main, &declared);
        write(&root, "lib/api_demo/tests/c.rs", "#[test]\nfn c() {}\n");

        merge_tests(&root, false).expect("fold");
        assert_eq!(read(&root, main), declared);
    }

    // Kills a data file that moves with its directory left behind by its include, or by a path
    // to it.
    #[test]
    fn data_in_a_moved_directory_is_found_where_it_moves() {
        let (_dir, root) = workspace();
        write(&root, "lib/api_demo/tests/jobs/fixture.txt", "hello");
        write(
            &root,
            "lib/api_demo/tests/jobs/main.rs",
            "const A: &str = include_str!(\"fixture.txt\");\nconst B: &str = include_str!(\"../data/x.txt\");\nconst C: &str = \"tests/jobs/fixture.txt\";\n",
        );
        write(
            &root,
            "lib/api_demo/tests/b.rs",
            "const D: &str = include_str!(\"jobs/fixture.txt\");\n",
        );

        merge_tests(&root, false).expect("merge");
        assert_eq!(
            read(&root, "lib/api_demo/tests/demo/jobs/mod.rs"),
            "const A: &str = include_str!(\"fixture.txt\");\nconst B: &str = include_str!(\"../../data/x.txt\");\nconst C: &str = \"tests/demo/jobs/fixture.txt\";\n"
        );
        assert_eq!(
            read(&root, "lib/api_demo/tests/demo/b.rs"),
            "const D: &str = include_str!(\"jobs/fixture.txt\");\n"
        );
        assert_eq!(
            read(&root, "lib/api_demo/tests/demo/jobs/fixture.txt"),
            "hello"
        );
    }

    // Kills a binary directory's own `common` replaced by the shared helper.
    #[test]
    fn a_binary_directory_keeps_its_own_module_of_a_helper_name() {
        let (_dir, root) = workspace();
        write(&root, "lib/api_demo/tests/jobs/main.rs", "mod common;\n");
        write(
            &root,
            "lib/api_demo/tests/jobs/common/mod.rs",
            "#[test]\nfn local() {}\n",
        );

        merge_tests(&root, false).expect("merge");
        assert_eq!(
            read(&root, "lib/api_demo/tests/demo/jobs/mod.rs"),
            "mod common;\n"
        );
        assert_eq!(
            read(&root, "lib/api_demo/tests/demo/jobs/common/mod.rs"),
            "#[test]\nfn local() {}\n"
        );
    }

    // Kills a check that passes while a crate has more than one test binary.
    #[test]
    fn check_fails_until_the_merge_and_then_passes() {
        let (_dir, root) = workspace();
        let check = super::Task {
            check: true,
            root: root.clone(),
        };
        assert!(check.exec().is_err(), "check passed before the merge");
        merge_tests(&root, false).expect("merge");
        check.exec().expect("check failed after the merge");
    }

    /// Every file under `dir`, with its text.
    fn tree(root: &Utf8Path) -> Vec<(String, String)> {
        let mut files = Vec::new();
        let mut dirs = vec![root.to_owned()];
        while let Some(dir) = dirs.pop() {
            for entry in dir.read_dir_utf8().expect("read dir") {
                let entry = entry.expect("entry");
                if entry.path().is_dir() {
                    dirs.push(entry.path().to_owned());
                } else {
                    let path = entry.path().strip_prefix(root).expect("prefix").to_string();
                    files.push((path, fs::read_to_string(entry.path()).expect("read")));
                }
            }
        }
        files.sort();
        files
    }

    // Kills a new test file overwriting a module of the same name already in the merged binary.
    #[test]
    fn a_new_test_file_that_collides_with_a_module_fails_and_writes_nothing() {
        let (_dir, root) = workspace();
        merge_tests(&root, false).expect("merge");
        write(
            &root,
            "lib/api_demo/tests/demo/c.rs",
            "#[test]\nfn old() {}\n",
        );
        write(&root, "lib/api_demo/tests/c.rs", "#[test]\nfn new() {}\n");
        let before = tree(&root);

        assert!(merge_tests(&root, false).is_err(), "merged over a module");
        assert_eq!(tree(&root), before);
    }

    // Kills a merged `main.rs` left with a `#[path]` to a helper that moves under it.
    #[test]
    fn a_merged_binary_with_a_path_fails_and_writes_nothing() {
        let (_dir, root) = workspace();
        write(
            &root,
            "lib/api_demo/tests/demo/main.rs",
            "#[path = \"../common/mod.rs\"]\nmod common;\n",
        );
        let before = tree(&root);

        assert!(merge_tests(&root, false).is_err(), "merged under a path");
        assert_eq!(tree(&root), before);
    }

    // Kills a refusal in one crate that leaves another crate already merged.
    #[test]
    fn a_refusal_in_one_crate_writes_nothing_in_any() {
        let (_dir, root) = workspace();
        write(
            &root,
            "lib/api_zzz/Cargo.toml",
            "[package]\nname = \"api_zzz\"\n",
        );
        write(
            &root,
            "lib/api_zzz/tests/a.rs",
            "#[cfg(feature = \"extra\")]\nmod common;\n",
        );
        write(&root, "lib/api_zzz/tests/b.rs", "#[test]\nfn b() {}\n");
        write(&root, "lib/api_zzz/tests/common/mod.rs", "pub fn x() {}\n");
        let before = tree(&root);

        assert!(merge_tests(&root, false).is_err(), "merged past a refusal");
        assert_eq!(tree(&root), before);
    }

    // Kills formatting only the files a run changed, which leaves a merged binary unformatted
    // after a rerun.
    #[test]
    fn every_merged_binary_is_formatted_on_a_rerun() {
        let (_dir, root) = workspace();
        merge_tests(&root, false).expect("merge");
        let rerun = merge_tests(&root, false).expect("rerun");
        assert!(rerun.log.is_empty(), "{:?}", rerun.log);
        assert_eq!(
            rerun.formatted.into_iter().collect::<Vec<_>>(),
            [(
                "2015".to_owned(),
                root.join("lib/api_demo/tests/demo/main.rs")
            )]
        );
    }

    #[test]
    fn check_changes_nothing_and_reports_the_merge() {
        let (_dir, root) = workspace();
        let changes = merge_tests(&root, true).expect("check");
        assert_eq!(changes.log.len(), 1, "{:?}", changes.log);
        assert_eq!(
            read(&root, "lib/api_demo/tests/b.rs"),
            "#[test]\nfn b() {}\n"
        );
        assert!(
            !root.join("lib/api_demo/tests/demo").exists(),
            "check made the merged binary"
        );
    }

    #[test]
    fn a_crate_with_one_test_binary_stays() {
        let (_dir, root) = workspace();
        fs::remove_file(root.join("lib/api_demo/tests/b.rs")).expect("remove");
        fs::remove_dir_all(root.join("lib/api_demo/tests/jobs")).expect("remove");
        fs::remove_file(root.join("README.md")).expect("remove");
        let changes = merge_tests(&root, false).expect("merge");
        assert!(changes.log.is_empty(), "{:?}", changes.log);
    }
}
