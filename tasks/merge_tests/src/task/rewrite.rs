//! The text of a test file that moves one directory down, from a test binary's root to a module
//! of the crate's one test binary.

use std::collections::BTreeSet;

/// The crate level attributes that hold for a module too.
const MODULE_ATTRIBUTES: [&str; 7] = ["allow", "cfg", "deny", "doc", "expect", "forbid", "warn"];
const INCLUDES: [&str; 3] = ["include!(", "include_str!(", "include_bytes!("];

/// How one file moves.
pub struct Rewrite<'a> {
    /// The file is a test binary's root, which declares the shared helper modules itself; as a
    /// module, it uses the one declaration in `main.rs` instead.
    pub root: bool,
    /// The shared helper modules, `tests/<helper>/mod.rs`.
    pub helpers: &'a [String],
    /// The path from the root file's directory to the `tests` directory: empty for a test file,
    /// `../` for a test binary directory's `main.rs`.
    pub tests_dir: &'a str,
    /// The modules of the root file's own directory, which a plain `mod <name>;` declares.
    pub local: &'a [String],
    /// The new literal of a relative include path.
    pub include: &'a dyn Fn(&str) -> anyhow::Result<String>,
    /// The merged binary's directory name, `tests/<short>`.
    pub short: &'a str,
    /// The first path segment, under `tests`, of each file and directory that moves.
    pub moved: &'a [String],
    /// The crate's directory from the workspace root, whose full paths the task maps elsewhere.
    pub crate_dir: &'a str,
}

impl Rewrite<'_> {
    /// Run `include` on each relative include path, and fail where it fails.
    pub fn includes(
        text: &str,
        include: &dyn Fn(&str) -> anyhow::Result<String>,
    ) -> anyhow::Result<()> {
        include_paths(text, include).map(drop)
    }

    pub fn apply(&self, text: &str) -> anyhow::Result<String> {
        check_inner_attributes(text)?;
        check_crate_paths(text)?;
        let text = if self.root {
            self.use_helpers(text)?
        } else {
            text.to_owned()
        };
        anyhow::ensure!(
            !text.contains("#[path"),
            "A `#[path]` attribute this task does not know how to move"
        );
        let text = include_paths(&text, self.include)?;
        self.crate_paths(&text)
    }

    /// Point each string literal that opens with a crate root path into a moved file or directory,
    /// `"tests/<moved>` or `"/tests/<moved>` with `<moved>` a whole segment, into `tests/<short>`.
    /// Fails when a file that names `CARGO_MANIFEST_DIR` still holds a `"tests"` segment or a
    /// `tests/<moved>` path in another form, which this task cannot map exactly.
    fn crate_paths(&self, text: &str) -> anyhow::Result<String> {
        let mut out = text.to_owned();
        for moved in self.moved {
            for prefix in ["\"tests/", "\"/tests/"] {
                for end in ['/', '"'] {
                    let old = format!("{prefix}{moved}{end}");
                    let new = format!("{prefix}{}/{moved}{end}", self.short);
                    out = out.replace(&old, &new);
                }
            }
        }
        if out.contains("CARGO_MANIFEST_DIR") {
            let left = out.replace(&format!("{}/tests/", self.crate_dir), "");
            anyhow::ensure!(
                !left.contains("\"tests\""),
                "A `\"tests\"` path segment beside `CARGO_MANIFEST_DIR` this task cannot map"
            );
            for moved in self.moved {
                for end in ['/', '"'] {
                    let path = format!("tests/{moved}{end}");
                    anyhow::ensure!(
                        !left.contains(&path),
                        "A path into `tests/{moved}` beside `CARGO_MANIFEST_DIR` this task cannot map"
                    );
                }
            }
        }
        Ok(out)
    }

    /// Replace each `mod <helper>;` (and its `#[path]`) that declares a shared helper with
    /// `use crate::<helper>;`, in its own group after the file's last top level `use`. A `mod`
    /// of the file's own directory stays.
    fn use_helpers(&self, text: &str) -> anyhow::Result<String> {
        let mut lines: Vec<&str> = Vec::new();
        let mut used = BTreeSet::new();
        let mut removed_at = None;
        for line in text.split_inclusive('\n') {
            let Some(name) = declaration(line) else {
                lines.push(line);
                continue;
            };
            anyhow::ensure!(
                line.trim_end()
                    .strip_prefix("mod ")
                    .and_then(|rest| rest.strip_suffix(';'))
                    == Some(name),
                "A `mod` declaration this task only moves as exactly `mod <name>;`: {}",
                line.trim()
            );
            let local = self.local.iter().any(|local| local == name);
            let Some(helper) = self.helpers.iter().find(|helper| *helper == name) else {
                anyhow::ensure!(
                    local,
                    "`mod {name};` declares a module this task does not move with its file"
                );
                lines.push(line);
                continue;
            };
            let helper = helper.as_str();
            let (start, path) = attributes_above(&lines, line)?;
            match path {
                Some(path) => anyhow::ensure!(
                    path == format!("{}{helper}/mod.rs", self.tests_dir),
                    "`mod {helper};` has a `#[path]` to another module: {path}"
                ),
                None if local => {
                    lines.push(line);
                    continue;
                },
                None => {},
            }
            lines.truncate(start);
            removed_at.get_or_insert(lines.len());
            used.insert(helper);
        }
        let Some(removed_at) = removed_at else {
            return Ok(text.to_owned());
        };
        let mut declarations = String::new();
        for helper in &used {
            declarations.push_str("use crate::");
            declarations.push_str(helper);
            declarations.push_str(";\n");
        }
        let mut out = String::with_capacity(text.len() + declarations.len());
        if let Some(end) = last_use_end(&lines) {
            for (index, line) in lines.iter().enumerate() {
                out.push_str(line);
                if index == end {
                    out.push('\n');
                    out.push_str(&declarations);
                }
            }
        } else {
            for (index, line) in lines.iter().enumerate() {
                if index == removed_at {
                    out.push_str(&declarations);
                }
                out.push_str(line);
            }
            if removed_at == lines.len() {
                out.push_str(&declarations);
            }
        }
        Ok(out)
    }
}

/// The module name of a `mod <name>;` declaration line, in any form: indented, with a
/// visibility, or with a comment after it.
fn declaration(line: &str) -> Option<&str> {
    let mut rest = line.trim_start();
    if let Some(after) = rest.strip_prefix("pub") {
        rest = match after.trim_start().strip_prefix('(') {
            Some(scope) => scope.split_once(')')?.1,
            None => after,
        }
        .trim_start();
    }
    let rest = rest.strip_prefix("mod ")?.trim_start();
    let end = rest
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .unwrap_or(rest.len());
    let (name, after) = rest.split_at(end);
    (!name.is_empty() && after.trim_start().starts_with(';')).then_some(name)
}

/// The outer attributes above a `mod` line: the index of the first, and the `#[path]` value if
/// that is the only one. Fails on any other attribute or doc comment, which would attach to the
/// next item once the `mod` is gone.
fn attributes_above<'l>(lines: &[&'l str], item: &str) -> anyhow::Result<(usize, Option<&'l str>)> {
    let mut start = lines.len();
    let mut path = None;
    let mut index = lines.len();
    while let Some(previous) = index.checked_sub(1) {
        let line = lines.get(previous).copied().unwrap_or_default().trim();
        if line.is_empty() || (line.starts_with("//") && !line.starts_with("///")) {
            index = previous;
            continue;
        }
        let value = line
            .strip_prefix("#[path = \"")
            .and_then(|rest| rest.strip_suffix("\"]"));
        if path.is_none()
            && let Some(value) = value
        {
            path = Some(value);
            start = previous;
            index = previous;
            continue;
        }
        let outer = line.starts_with("///") || (line.ends_with(']') && !line.starts_with("#!["));
        anyhow::ensure!(
            !outer,
            "`{}` has an attribute this task does not know how to move: {line}",
            item.trim()
        );
        break;
    }
    Ok((start, path))
}

/// Fails on an inner attribute that only a crate root takes, such as `#![recursion_limit]`.
fn check_inner_attributes(text: &str) -> anyhow::Result<()> {
    for line in text.lines() {
        let Some(attribute) = line.trim_start().strip_prefix("#![") else {
            continue;
        };
        let name: String = attribute
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
            .collect();
        anyhow::ensure!(
            MODULE_ATTRIBUTES.contains(&name.as_str()),
            "A crate level attribute this task does not know how to move: {}",
            line.trim()
        );
    }
    Ok(())
}

/// Fails on a `crate::` path, which names a different crate root once the file is a module.
fn check_crate_paths(text: &str) -> anyhow::Result<()> {
    for line in text.lines() {
        if line.trim_start().starts_with("//") {
            continue;
        }
        let mut rest = line;
        while let Some((before, after)) = rest.split_once("crate::") {
            let path_start = !before
                .chars()
                .next_back()
                .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$');
            anyhow::ensure!(
                !path_start,
                "A `crate::` path this task does not know how to move: {}",
                line.trim()
            );
            rest = after;
        }
    }
    Ok(())
}

/// The index of the line that ends the last top level `use` statement.
fn last_use_end(lines: &[&str]) -> Option<usize> {
    let mut end = None;
    let mut in_use = false;
    for (index, line) in lines.iter().enumerate() {
        if line.starts_with("use ") || line.starts_with("pub use ") {
            in_use = true;
        }
        if in_use && line.trim_end().ends_with(';') {
            in_use = false;
            end = Some(index);
        }
    }
    end
}

/// Point each relative `include_str!` and `include_bytes!` path at where its file now is, from
/// where the including file now is.
fn include_paths(
    text: &str,
    include: &dyn Fn(&str) -> anyhow::Result<String>,
) -> anyhow::Result<String> {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some((at, macro_name)) = INCLUDES
        .iter()
        .filter_map(|macro_name| rest.find(macro_name).map(|at| (at, macro_name)))
        .min()
    {
        let (before, after) = rest.split_at(at + macro_name.len());
        out.push_str(before);
        let literal = after.trim_start();
        out.push_str(after.get(..after.len() - literal.len()).unwrap_or_default());
        let (path, after_path) = literal
            .strip_prefix('"')
            .and_then(|literal| literal.split_once('"'))
            .filter(|(path, _)| !path.contains('\\'))
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "An include of a path that is not a plain string literal: {macro_name}{}",
                    literal.lines().next().unwrap_or_default()
                )
            })?;
        out.push('"');
        if path.starts_with('/') {
            out.push_str(path);
        } else {
            out.push_str(&include(path)?);
        }
        out.push('"');
        rest = after_path;
    }
    out.push_str(rest);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::Rewrite;

    fn helpers() -> Vec<String> {
        vec!["common".to_owned()]
    }

    fn moved(text: &str, root: bool) -> anyhow::Result<String> {
        Rewrite {
            root,
            helpers: &helpers(),
            tests_dir: "",
            local: &[],
            include: &|path| Ok(format!("../{path}")),
            short: "demo",
            moved: &["jobs".to_owned()],
            crate_dir: "lib/api_demo",
        }
        .apply(text)
    }

    fn moved_main(text: &str, local: &[String]) -> anyhow::Result<String> {
        Rewrite {
            root: true,
            helpers: &helpers(),
            tests_dir: "../",
            local,
            include: &|path| Ok(format!("../{path}")),
            short: "demo",
            moved: &["jobs".to_owned()],
            crate_dir: "lib/api_demo",
        }
        .apply(text)
    }

    #[test]
    fn a_helper_module_becomes_a_use_after_the_last_use() {
        let text = "//! Doc.\n\nmod common;\n\nuse std::fs;\nuse http::{\n    StatusCode,\n};\n\nfn a() {}\n";
        assert_eq!(
            moved(text, true).expect("moved"),
            "//! Doc.\n\n\nuse std::fs;\nuse http::{\n    StatusCode,\n};\n\nuse crate::common;\n\nfn a() {}\n"
        );
    }

    #[test]
    fn a_helper_module_with_a_path_loses_the_path() {
        let text =
            "mod a;\n#[path = \"../common/mod.rs\"]\nmod common;\nmod b;\n\nuse common::x;\n";
        assert_eq!(
            moved_main(text, &["a".to_owned(), "b".to_owned()]).expect("moved"),
            "mod a;\nmod b;\n\nuse common::x;\n\nuse crate::common;\n"
        );
    }

    #[test]
    fn a_helper_module_with_a_path_elsewhere_fails() {
        let text = "#[path = \"../other/mod.rs\"]\nmod common;\n";
        assert!(
            moved_main(text, &[]).is_err(),
            "moved a path to another module"
        );
    }

    // Kills keeping an attribute of `mod common;` that then guards the next item: a test under
    // `#[cfg(feature = "extra")]` would vanish.
    #[test]
    fn a_helper_module_with_another_attribute_fails() {
        for attribute in [
            "#[cfg(feature = \"extra\")]",
            "#[macro_use]",
            "#[expect(\n    dead_code,\n    reason = \"r\"\n)]",
            "/// Doc.",
        ] {
            let text = format!("{attribute}\nmod common;\n\n#[test]\nfn a() {{}}\n");
            assert!(moved(&text, true).is_err(), "moved {attribute}");
        }
        let text = "#![cfg(feature = \"plus\")]\nmod common;\n";
        assert_eq!(
            moved(text, true).expect("moved"),
            "#![cfg(feature = \"plus\")]\nuse crate::common;\n"
        );
    }

    // Kills a binary directory's own `common` module becoming the shared helper, which drops
    // the local module and its tests.
    #[test]
    fn a_binary_directory_keeps_its_own_module_of_a_helper_name() {
        let text = "mod common;\n\n#[test]\nfn a() {}\n";
        assert_eq!(
            moved_main(text, &["common".to_owned()]).expect("moved"),
            text
        );
        assert_eq!(
            moved_main(text, &[]).expect("moved"),
            "use crate::common;\n\n#[test]\nfn a() {}\n"
        );
    }

    #[test]
    fn a_helper_module_without_uses_stays_in_place() {
        let text = "//! Doc.\nmod common;\n\nfn a() {}\n";
        assert_eq!(
            moved(text, true).expect("moved"),
            "//! Doc.\nuse crate::common;\n\nfn a() {}\n"
        );
    }

    // Kills a declaration moved in a form that no longer finds its module: a flat sibling file,
    // a comment, a visibility, or an inline module's file.
    #[test]
    fn a_declaration_it_cannot_move_exactly_fails() {
        for text in [
            "mod helper;\n",
            "mod common; // shared\n",
            "pub mod common;\n",
            "pub(crate) mod common;\n",
            "mod nested {\n    mod common;\n}\n",
        ] {
            assert!(moved(text, true).is_err(), "moved {text}");
        }
        let text = "mod nested {\n    fn a() {}\n}\nmod common_cases {}\n";
        assert_eq!(moved(text, true).expect("moved"), text);
    }

    #[test]
    fn an_include_macro_path_moves() {
        assert_eq!(
            moved("include!(\"snippets/x.in\");\n", true).expect("moved"),
            "include!(\"../snippets/x.in\");\n"
        );
    }

    // Kills a crate root path into a moved directory left pointing at the old place.
    #[test]
    fn a_crate_root_path_into_a_moved_directory_moves() {
        let text = "const A: &str = concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/tests/jobs/data/f.txt\");\nconst B: &str = \"tests/jobs/data\";\nconst C: &str = \"tests/jobs\";\nconst D: &str = \"tests/jobsx/f\";\n";
        assert_eq!(
            moved(text, true).expect("moved"),
            "const A: &str = concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/tests/demo/jobs/data/f.txt\");\nconst B: &str = \"tests/demo/jobs/data\";\nconst C: &str = \"tests/demo/jobs\";\nconst D: &str = \"tests/jobsx/f\";\n"
        );
    }

    // Kills a crate root path in a form it cannot map that silently keeps the old place.
    #[test]
    fn a_crate_root_path_it_cannot_map_fails() {
        let text = "const F: &str = \"lib/api_demo/tests/jobs/f.txt\";\nconst M: &str = env!(\"CARGO_MANIFEST_DIR\");\n";
        assert_eq!(moved(text, true).expect("moved"), text);
        for text in [
            "let p = format!(\"{}/tests/jobs/f.txt\", env!(\"CARGO_MANIFEST_DIR\"));\n",
            "let p = Path::new(env!(\"CARGO_MANIFEST_DIR\")).join(\"tests\").join(\"jobs\");\n",
        ] {
            assert!(moved(text, true).is_err(), "moved {text}");
        }
    }

    #[test]
    fn a_nested_file_keeps_its_modules() {
        let text = "mod common;\n";
        assert_eq!(moved(text, false).expect("moved"), text);
    }

    #[test]
    fn relative_includes_move_and_absolute_ones_stay() {
        let text = "const A: &str = include_str!(\"../x.json\");\nconst B: &[u8] = include_bytes!(\n    \"y.bin\"\n);\nconst C: &str = include_str!(\"/abs\");\n";
        assert_eq!(
            moved(text, true).expect("moved"),
            "const A: &str = include_str!(\"../../x.json\");\nconst B: &[u8] = include_bytes!(\n    \"../y.bin\"\n);\nconst C: &str = include_str!(\"/abs\");\n"
        );
    }

    #[test]
    fn a_computed_include_fails() {
        let text = "const A: &str = include_str!(concat!(env!(\"OUT_DIR\"), \"/x\"));\n";
        assert!(moved(text, true).is_err(), "moved a computed path");
    }

    #[test]
    fn a_crate_root_attribute_fails_and_a_module_attribute_passes() {
        assert!(
            moved("#![recursion_limit = \"256\"]\n", true).is_err(),
            "moved a crate root attribute"
        );
        let text =
            "#![cfg(feature = \"plus\")]\n#![expect(\n    clippy::x,\n    reason = \"r\"\n)]\n";
        assert_eq!(moved(text, true).expect("moved"), text);
    }

    #[test]
    fn a_crate_path_fails_and_a_suffix_or_comment_passes() {
        assert!(
            moved("use crate::a;\n", true).is_err(),
            "moved a crate path"
        );
        let text = "// crate::a\nconst A: &str = \"my_crate::a\";\nmacro_rules! m { () => { $crate::a } }\n";
        assert_eq!(moved(text, true).expect("moved"), text);
    }

    #[test]
    fn another_path_attribute_fails() {
        let text = "#[path = \"x.rs\"]\nmod x;\n";
        assert!(moved(text, true).is_err(), "moved a path attribute");
    }
}
