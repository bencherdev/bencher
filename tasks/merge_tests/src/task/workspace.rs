use std::fs;

use anyhow::Context as _;
use camino::{Utf8Path, Utf8PathBuf};

/// A workspace member.
#[derive(Debug)]
pub struct Crate {
    /// The member's directory, relative to the workspace root.
    pub dir: Utf8PathBuf,
    pub package: String,
    /// The Rust edition, which `rustfmt` formats by.
    pub edition: String,
}

impl Crate {
    /// The name of the one integration test binary: the package name without its `api_` or
    /// `bencher_` prefix.
    pub fn short(&self) -> &str {
        self.package
            .strip_prefix("api_")
            .or_else(|| self.package.strip_prefix("bencher_"))
            .unwrap_or(&self.package)
    }
}

/// The workspace members, from the `members` list of the root `Cargo.toml`, where a member is a
/// directory or a `<dir>/*` glob.
pub fn members(root: &Utf8Path) -> anyhow::Result<Vec<Crate>> {
    let manifest = root.join("Cargo.toml");
    let text =
        fs::read_to_string(&manifest).with_context(|| format!("Failed to read {manifest}"))?;
    let list = text
        .split_once("members = [")
        .and_then(|(_, rest)| rest.split_once(']'))
        .map(|(list, _)| list)
        .with_context(|| format!("No workspace members in {manifest}"))?;
    let mut dirs = Vec::new();
    for member in list.split(',').filter_map(|entry| {
        let entry = entry.trim();
        entry
            .strip_prefix('"')
            .and_then(|entry| entry.strip_suffix('"'))
    }) {
        if let Some(parent) = member.strip_suffix("/*") {
            let parent_dir = root.join(parent);
            for entry in parent_dir
                .read_dir_utf8()
                .with_context(|| format!("Failed to read {parent_dir}"))?
            {
                let entry = entry.with_context(|| format!("Failed to read {parent_dir}"))?;
                if entry.path().join("Cargo.toml").is_file() {
                    dirs.push(Utf8PathBuf::from(parent).join(entry.file_name()));
                }
            }
        } else {
            dirs.push(Utf8PathBuf::from(member));
        }
    }
    dirs.sort();
    dirs.into_iter()
        .map(|dir| {
            let manifest = root.join(&dir).join("Cargo.toml");
            let package_text = fs::read_to_string(&manifest)
                .with_context(|| format!("Failed to read {manifest}"))?;
            let package = package_value(&package_text, "[package]", "name")
                .with_context(|| format!("No package name in {manifest}"))?;
            let edition = match package_value(&package_text, "[package]", "edition") {
                Some(edition) => edition,
                None if package_text.contains("edition.workspace = true") => {
                    package_value(&text, "[workspace.package]", "edition")
                        .with_context(|| format!("No workspace edition for {manifest}"))?
                },
                None => "2015".to_owned(),
            };
            Ok(Crate {
                dir,
                package,
                edition,
            })
        })
        .collect()
}

/// The string value of `key` in a manifest's `section`.
fn package_value(text: &str, section: &str, key: &str) -> Option<String> {
    text.lines()
        .skip_while(|line| line.trim() != section)
        .skip(1)
        .take_while(|line| !line.trim_start().starts_with('['))
        .find_map(|line| {
            let (name, value) = line.split_once('=')?;
            let value = value.trim();
            (name.trim() == key && value.starts_with('"'))
                .then(|| value.trim_matches('"').to_owned())
        })
}
