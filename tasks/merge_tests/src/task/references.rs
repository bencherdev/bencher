//! Paths to moved test files, in code, docs, and configs.

use std::fs;

use anyhow::Context as _;
use camino::{Utf8Path, Utf8PathBuf};

use super::{Changes, workspace::Crate};

/// Directories that hold no source.
const SKIPPED: [&str; 7] = [
    "target",
    "node_modules",
    "dist",
    "pkg",
    ".git",
    ".jj",
    ".astro",
];
/// The files that may name a test file by its path.
const EXTENSIONS: [&str; 8] = ["rs", "md", "mdx", "toml", "yml", "yaml", "sh", "nix"];

/// The old and new path of each module of a merged binary, relative to its crate.
struct Moves {
    dir: Utf8PathBuf,
    paths: Vec<(String, String)>,
}

/// Point every path of a moved test file at its new place: a path from the workspace root
/// anywhere, and a path from the crate root (`tests/<file>.rs`) in the crate itself. The moves
/// come from the merged layout, so a file written against the old layout is fixed on any run.
pub fn rewrite(
    root: &Utf8Path,
    crates: &[Crate],
    check: bool,
    changes: &mut Changes,
) -> anyhow::Result<()> {
    let moves = crates
        .iter()
        .map(|krate| moves(root, krate))
        .collect::<anyhow::Result<Vec<_>>>()?;
    let moves: Vec<Moves> = moves.into_iter().flatten().collect();
    if moves.is_empty() {
        return Ok(());
    }
    let mut files = Vec::new();
    sources(root, &mut files)?;
    for file in files {
        let Ok(text) = fs::read_to_string(&file) else {
            continue;
        };
        let relative = file.strip_prefix(root).unwrap_or(&file);
        let mut new = text.clone();
        for Moves { dir, paths } in &moves {
            for (old, moved) in paths {
                new = new.replace(&format!("{dir}/{old}"), &format!("{dir}/{moved}"));
            }
            if relative.starts_with(dir) {
                for (old, moved) in paths {
                    new = replace_relative(&new, old, moved);
                }
            }
        }
        if new == text {
            continue;
        }
        changes
            .log
            .push(format!("{relative}: point at the moved test files"));
        if relative.extension() == Some("rs")
            && let Some(krate) = crate_of(crates, relative)
        {
            changes
                .formatted
                .insert((krate.edition.clone(), file.clone()));
        }
        if !check {
            fs::write(&file, new).with_context(|| format!("Failed to write {file}"))?;
        }
    }
    Ok(())
}

/// The moves of a merged crate, from its `tests/<short>/main.rs` layout.
fn moves(root: &Utf8Path, krate: &Crate) -> anyhow::Result<Option<Moves>> {
    let short = krate.short();
    let dest = root.join(&krate.dir).join("tests").join(short);
    if !dest.join("main.rs").is_file() {
        return Ok(None);
    }
    let mut paths = Vec::new();
    for entry in dest
        .read_dir_utf8()
        .with_context(|| format!("Failed to read {dest}"))?
    {
        let entry = entry.with_context(|| format!("Failed to read {dest}"))?;
        let name = entry.file_name();
        if entry.path().is_dir() {
            if entry.path().join("mod.rs").is_file() {
                let moved = format!("tests/{short}/{name}/mod.rs");
                paths.push((format!("tests/{name}/main.rs"), moved.clone()));
                paths.push((format!("tests/{name}/mod.rs"), moved));
                let mut files = Vec::new();
                sources_under(entry.path(), entry.path(), &mut files)?;
                for file in files.into_iter().filter(|file| file != "mod.rs") {
                    paths.push((
                        format!("tests/{name}/{file}"),
                        format!("tests/{short}/{name}/{file}"),
                    ));
                }
            }
        } else if name != "main.rs" && Utf8Path::new(name).extension() == Some("rs") {
            paths.push((format!("tests/{name}"), format!("tests/{short}/{name}")));
        }
    }
    Ok(Some(Moves {
        dir: krate.dir.clone(),
        paths,
    }))
}

/// Every file under `dir`, as a path from `base` with `/` separators.
fn sources_under(base: &Utf8Path, dir: &Utf8Path, files: &mut Vec<String>) -> anyhow::Result<()> {
    for entry in dir
        .read_dir_utf8()
        .with_context(|| format!("Failed to read {dir}"))?
    {
        let entry = entry.with_context(|| format!("Failed to read {dir}"))?;
        if entry.path().is_dir() {
            sources_under(base, entry.path(), files)?;
        } else if let Ok(file) = entry.path().strip_prefix(base) {
            let parts: Vec<&str> = file.components().map(|part| part.as_str()).collect();
            files.push(parts.join("/"));
        }
    }
    Ok(())
}

/// Replace `old` where it is a whole path, not a part of a longer one.
fn replace_relative(text: &str, old: &str, new: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(old) {
        let (before, after) = rest.split_at(at);
        out.push_str(before);
        let starts_path = !out
            .chars()
            .next_back()
            .is_some_and(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | '/'));
        let (found, after) = after.split_at(old.len());
        let ends_path = !after
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_');
        out.push_str(if starts_path && ends_path { new } else { found });
        rest = after;
    }
    out.push_str(rest);
    out
}

fn crate_of<'c>(crates: &'c [Crate], relative: &Utf8Path) -> Option<&'c Crate> {
    crates
        .iter()
        .filter(|krate| relative.starts_with(&krate.dir))
        .max_by_key(|krate| krate.dir.as_str().len())
}

fn sources(dir: &Utf8Path, files: &mut Vec<Utf8PathBuf>) -> anyhow::Result<()> {
    for entry in dir
        .read_dir_utf8()
        .with_context(|| format!("Failed to read {dir}"))?
    {
        let entry = entry.with_context(|| format!("Failed to read {dir}"))?;
        let path = entry.path();
        if path.is_symlink() {
            continue;
        }
        if path.is_dir() {
            if !SKIPPED.contains(&entry.file_name()) {
                sources(path, files)?;
            }
        } else if path
            .extension()
            .is_some_and(|extension| EXTENSIONS.contains(&extension))
        {
            files.push(path.to_owned());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::replace_relative;

    #[test]
    fn a_relative_path_moves_only_where_it_is_a_whole_path() {
        assert_eq!(
            replace_relative(
                "`tests/cli.rs` and lib/x/tests/cli.rs and tests/cli.rsx",
                "tests/cli.rs",
                "tests/oauth/cli.rs"
            ),
            "`tests/oauth/cli.rs` and lib/x/tests/cli.rs and tests/cli.rsx"
        );
    }
}
