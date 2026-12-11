//! One crate's integration tests, merged into `tests/<short>/main.rs`.

use std::fs;

use anyhow::Context as _;
use camino::{Utf8Component, Utf8Path, Utf8PathBuf};

use super::{Changes, rewrite::Rewrite, workspace::Crate};

const MAIN: &str = "main.rs";
pub const MAIN_DOC: &str =
    "//! The crate's integration tests, one module per area, in one test binary.\n";
const KEYWORDS: [&str; 52] = [
    "abstract", "as", "async", "await", "become", "box", "break", "const", "continue", "crate",
    "do", "dyn", "else", "enum", "extern", "false", "final", "fn", "for", "gen", "if", "impl",
    "in", "let", "loop", "macro", "match", "mod", "move", "mut", "override", "priv", "pub", "ref",
    "return", "self", "static", "struct", "super", "trait", "true", "try", "type", "typeof",
    "unsafe", "unsized", "use", "virtual", "where", "while", "yield", "Self",
];

/// An entry of a crate's `tests` directory.
#[derive(Debug)]
enum Entry {
    /// `tests/<name>.rs`, a test binary.
    File(String),
    /// `tests/<name>/main.rs`, a test binary.
    Binary(String),
    /// `tests/<name>/mod.rs`, a module that test binaries share.
    Helper(String),
}

impl Entry {
    fn name(&self) -> &str {
        match self {
            Self::File(name) | Self::Binary(name) | Self::Helper(name) => name,
        }
    }
}

/// A file write: the new path, and its text, or `None` to move the file unchanged.
struct Write {
    from: Utf8PathBuf,
    to: Utf8PathBuf,
    text: Option<String>,
}

/// A crate's merge, checked in full before any file is written.
pub struct Plan {
    writes: Vec<Write>,
    directories: Vec<Utf8PathBuf>,
    main: Utf8PathBuf,
    main_text: String,
}

/// Plan a crate's merge into `tests/<short>/main.rs` when it has two or more test binaries.
/// Each test file becomes a module, each other test binary directory a module directory, and
/// each shared helper directory one module of the binary.
pub fn plan(root: &Utf8Path, krate: &Crate, changes: &mut Changes) -> anyhow::Result<Option<Plan>> {
    let tests = root.join(&krate.dir).join("tests");
    if !tests.is_dir() {
        return Ok(None);
    }
    let short = krate.short();
    let entries = entries(&tests)?;
    let binaries = entries
        .iter()
        .filter(|entry| matches!(entry, Entry::File(_) | Entry::Binary(_)))
        .count();
    if binaries < 2 {
        return Ok(None);
    }
    let dest = tests.join(short);
    let merged = dest.join(MAIN).is_file();

    let manifest = root.join(&krate.dir).join("Cargo.toml");
    let manifest_text =
        fs::read_to_string(&manifest).with_context(|| format!("Failed to read {manifest}"))?;
    anyhow::ensure!(
        !manifest_text.contains("[[test]]") && !manifest_text.contains("autotests"),
        "{manifest} declares its test targets, which this task does not know how to merge"
    );

    let moving: Vec<&Entry> = entries
        .iter()
        .filter(|entry| !matches!(entry, Entry::Binary(name) if name == short))
        .collect();
    let mut helpers: Vec<String> = moving
        .iter()
        .filter(|entry| matches!(entry, Entry::Helper(_)))
        .map(|entry| entry.name().to_owned())
        .collect();
    let layout = Layout {
        tests: &tests,
        dest: dest.clone(),
        short,
        crate_dir: krate.dir.as_str(),
        moving: &moving,
        helpers: &helpers,
    };
    if merged {
        layout.check_merged()?;
        helpers.extend(module_directories(&dest)?);
    }
    let writes = writes(&tests, short, krate.dir.as_str(), &moving, &helpers)?;
    let names: Vec<&str> = moving.iter().map(|entry| entry.name()).collect();
    let main = dest.join(MAIN);
    let main_text = if merged { Some(read(&main)?) } else { None };
    let main_text = main_rs(main_text.as_deref(), &names);

    changes.log.push(format!(
        "{}/tests: merge {} into tests/{short}/{MAIN}",
        krate.dir,
        names.join(", ")
    ));
    changes.packages.insert(krate.package.clone());
    let directories = moving
        .iter()
        .filter(|entry| !matches!(entry, Entry::File(_)))
        .map(|entry| tests.join(entry.name()))
        .collect();
    Ok(Some(Plan {
        writes,
        directories,
        main,
        main_text,
    }))
}

impl Plan {
    pub fn apply(&self) -> anyhow::Result<()> {
        let Self {
            writes,
            directories,
            main,
            main_text,
        } = self;
        for write in writes {
            write.apply()?;
        }
        for dir in directories {
            fs::remove_dir_all(dir).with_context(|| format!("Failed to remove {dir}"))?;
        }
        fs::write(main, main_text).with_context(|| format!("Failed to write {main}"))
    }
}

/// The file writes that move every module into `tests/<short>/`, checked before any is made.
fn writes(
    tests: &Utf8Path,
    short: &str,
    crate_dir: &str,
    moving: &[&Entry],
    helpers: &[String],
) -> anyhow::Result<Vec<Write>> {
    let layout = Layout {
        tests,
        dest: tests.join(short),
        short,
        crate_dir,
        moving,
        helpers,
    };
    let moved = layout.moved();
    let mut writes = Vec::new();
    for entry in moving {
        let name = entry.name();
        anyhow::ensure!(is_module_name(name), "{tests}/{name} is not a module name");
        anyhow::ensure!(
            name != short || matches!(entry, Entry::File(_)),
            "{tests}/{name} has the name of the merged binary but no {MAIN}"
        );
        let to = layout.dest.join(name);
        anyhow::ensure!(
            !to.exists() && !layout.dest.join(format!("{name}.rs")).exists(),
            "{to} already exists"
        );
        match entry {
            Entry::File(name) => {
                let from = tests.join(format!("{name}.rs"));
                let text = read(&from)?;
                let text = Rewrite {
                    root: true,
                    helpers,
                    tests_dir: "",
                    local: &[],
                    include: &|path| layout.include(tests, &layout.dest, path),
                    short,
                    moved: &moved,
                    crate_dir,
                }
                .apply(&text)
                .with_context(|| format!("Failed to move {from}"))?;
                writes.push(Write {
                    from,
                    to: layout.dest.join(format!("{name}.rs")),
                    text: Some(text),
                });
            },
            Entry::Binary(name) | Entry::Helper(name) => {
                let binary = matches!(entry, Entry::Binary(_));
                layout.directory_writes(&tests.join(name), &to, binary, &moved, &mut writes)?;
            },
        }
    }
    Ok(writes)
}

/// Where each moving file goes.
struct Layout<'a> {
    tests: &'a Utf8Path,
    dest: Utf8PathBuf,
    short: &'a str,
    crate_dir: &'a str,
    moving: &'a [&'a Entry],
    helpers: &'a [String],
}

impl Layout<'_> {
    /// The first path segment, under `tests`, of each file and directory that moves.
    fn moved(&self) -> Vec<String> {
        self.moving
            .iter()
            .map(|entry| match entry {
                Entry::File(name) => format!("{name}.rs"),
                Entry::Binary(name) | Entry::Helper(name) => name.clone(),
            })
            .collect()
    }

    /// Fails when a file already in the merged binary reaches a file that moves by a `#[path]`
    /// or an include, which this task does not rewrite.
    fn check_merged(&self) -> anyhow::Result<()> {
        let mut files = Vec::new();
        rust_files(&self.dest, &mut files)?;
        for file in files {
            let text = read(&file)?;
            anyhow::ensure!(
                !text.contains("#[path"),
                "{file} has a `#[path]` attribute, which this task does not rewrite in place"
            );
            let dir = file.parent().unwrap_or(&self.dest);
            Rewrite::includes(&text, &|path| {
                let target = normalize(&dir.join(path))
                    .with_context(|| format!("An include path above the root: {path}"))?;
                anyhow::ensure!(
                    self.new_place(&target) == target,
                    "{file} includes {path}, which moves"
                );
                Ok(path.to_owned())
            })?;
        }
        Ok(())
    }

    /// The new place of a path: under `tests/<short>/` if it moves, else where it is.
    fn new_place(&self, old: &Utf8Path) -> Utf8PathBuf {
        if let Ok(rest) = old.strip_prefix(self.tests)
            && let Some(first) = rest.components().next()
        {
            let first = first.as_str();
            let moves = self.moving.iter().any(|entry| match entry {
                Entry::File(name) => first.strip_suffix(".rs") == Some(name.as_str()),
                Entry::Binary(name) | Entry::Helper(name) => first == name,
            });
            if moves {
                return self.dest.join(rest);
            }
        }
        old.to_owned()
    }

    /// The new literal of a relative include path, in a file that moves from `from` to `to`.
    fn include(&self, from: &Utf8Path, to: &Utf8Path, path: &str) -> anyhow::Result<String> {
        let target = normalize(&from.join(path))
            .with_context(|| format!("An include path above the root: {path}"))?;
        Ok(relative(to, &self.new_place(&target)))
    }

    /// Every file of a directory that moves into the merged binary. A binary's `main.rs` becomes
    /// its `mod.rs`, and uses the shared helpers instead of declaring them.
    fn directory_writes(
        &self,
        from: &Utf8Path,
        to: &Utf8Path,
        binary: bool,
        moved: &[String],
        writes: &mut Vec<Write>,
    ) -> anyhow::Result<()> {
        let mut entries: Vec<_> = from
            .read_dir_utf8()
            .with_context(|| format!("Failed to read {from}"))?
            .collect::<Result<_, _>>()
            .with_context(|| format!("Failed to read {from}"))?;
        entries.sort_by(|a, b| a.file_name().cmp(b.file_name()));
        let local = if binary {
            local_modules(from)?
        } else {
            Vec::new()
        };
        for entry in entries {
            let path = entry.path().to_owned();
            let name = entry.file_name();
            if path.is_dir() {
                self.directory_writes(&path, &to.join(name), false, moved, writes)?;
                continue;
            }
            let root = binary && name == MAIN;
            let target = if root {
                to.join("mod.rs")
            } else {
                to.join(name)
            };
            let text = if path.extension() == Some("rs") {
                let text = read(&path)?;
                let rewrite = Rewrite {
                    root,
                    helpers: self.helpers,
                    tests_dir: "../",
                    local: &local,
                    include: &|include| self.include(from, to, include),
                    short: self.short,
                    moved,
                    crate_dir: self.crate_dir,
                };
                Some(
                    rewrite
                        .apply(&text)
                        .with_context(|| format!("Failed to move {path}"))?,
                )
            } else {
                None
            };
            writes.push(Write {
                from: path,
                to: target,
                text,
            });
        }
        Ok(())
    }
}

/// Every Rust file under `dir`.
fn rust_files(dir: &Utf8Path, files: &mut Vec<Utf8PathBuf>) -> anyhow::Result<()> {
    for entry in dir
        .read_dir_utf8()
        .with_context(|| format!("Failed to read {dir}"))?
    {
        let entry = entry.with_context(|| format!("Failed to read {dir}"))?;
        if entry.path().is_dir() {
            rust_files(entry.path(), files)?;
        } else if entry.path().extension() == Some("rs") {
            files.push(entry.path().to_owned());
        }
    }
    Ok(())
}

/// The modules a plain `mod <name>;` in a test binary directory's `main.rs` declares.
fn local_modules(dir: &Utf8Path) -> anyhow::Result<Vec<String>> {
    let mut names = Vec::new();
    for entry in dir
        .read_dir_utf8()
        .with_context(|| format!("Failed to read {dir}"))?
    {
        let entry = entry.with_context(|| format!("Failed to read {dir}"))?;
        let name = entry.file_name();
        if entry.path().is_dir() {
            if entry.path().join("mod.rs").is_file() {
                names.push(name.to_owned());
            }
        } else if let Some(stem) = name.strip_suffix(".rs")
            && name != MAIN
        {
            names.push(stem.to_owned());
        }
    }
    Ok(names)
}

/// A path with its `.` and `..` resolved, or `None` above the root.
fn normalize(path: &Utf8Path) -> Option<Utf8PathBuf> {
    let mut normal = Utf8PathBuf::new();
    for component in path.components() {
        match component {
            Utf8Component::CurDir => {},
            Utf8Component::ParentDir => {
                if !normal.pop() {
                    return None;
                }
            },
            Utf8Component::Prefix(_) | Utf8Component::RootDir | Utf8Component::Normal(_) => {
                normal.push(component);
            },
        }
    }
    Some(normal)
}

/// The relative path from the directory `from` to `to`, both normalized.
fn relative(from: &Utf8Path, to: &Utf8Path) -> String {
    let from: Vec<_> = from.components().collect();
    let to: Vec<_> = to.components().collect();
    let common = from
        .iter()
        .zip(&to)
        .take_while(|(from, to)| from == to)
        .count();
    let mut parts: Vec<&str> = from.iter().skip(common).map(|_| "..").collect();
    parts.extend(to.iter().skip(common).map(Utf8Component::as_str));
    parts.join("/")
}

impl Write {
    fn apply(&self) -> anyhow::Result<()> {
        let Self { from, to, text } = self;
        if let Some(parent) = to.parent() {
            fs::create_dir_all(parent).with_context(|| format!("Failed to create {parent}"))?;
        }
        if let Some(text) = text {
            fs::write(to, text).with_context(|| format!("Failed to write {to}"))?;
            fs::remove_file(from).with_context(|| format!("Failed to remove {from}"))
        } else {
            fs::rename(from, to).with_context(|| format!("Failed to move {from}"))
        }
    }
}

/// The test binaries and shared helper modules of a `tests` directory. A directory with neither
/// `main.rs` nor `mod.rs` holds data, which stays.
fn entries(tests: &Utf8Path) -> anyhow::Result<Vec<Entry>> {
    let mut entries = Vec::new();
    for entry in tests
        .read_dir_utf8()
        .with_context(|| format!("Failed to read {tests}"))?
    {
        let entry = entry.with_context(|| format!("Failed to read {tests}"))?;
        let path = entry.path();
        let name = entry.file_name().to_owned();
        if path.is_dir() {
            if path.join(MAIN).is_file() {
                entries.push(Entry::Binary(name));
            } else if path.join("mod.rs").is_file() {
                entries.push(Entry::Helper(name));
            }
        } else if let Some(stem) = name.strip_suffix(".rs") {
            entries.push(Entry::File(stem.to_owned()));
        }
    }
    entries.sort_by(|a, b| a.name().cmp(b.name()));
    Ok(entries)
}

/// The module directories of a merged binary, which a test file written against the old layout
/// declares as shared helpers.
fn module_directories(dest: &Utf8Path) -> anyhow::Result<Vec<String>> {
    let mut names = Vec::new();
    for entry in dest
        .read_dir_utf8()
        .with_context(|| format!("Failed to read {dest}"))?
    {
        let entry = entry.with_context(|| format!("Failed to read {dest}"))?;
        if entry.path().join("mod.rs").is_file() {
            names.push(entry.file_name().to_owned());
        }
    }
    Ok(names)
}

/// `main.rs` with a `mod` for each module, added after the last existing one.
fn main_rs(existing: Option<&str>, modules: &[&str]) -> String {
    let mut declarations = String::new();
    for module in modules {
        let declared = existing.is_some_and(|text| {
            text.lines().any(|line| {
                line.strip_prefix("mod ")
                    .and_then(|rest| rest.strip_suffix(';'))
                    == Some(*module)
            })
        });
        if !declared {
            declarations.push_str("mod ");
            declarations.push_str(module);
            declarations.push_str(";\n");
        }
    }
    let Some(text) = existing else {
        return format!("{MAIN_DOC}\n{declarations}");
    };
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let last_mod = lines
        .iter()
        .rposition(|line| line.starts_with("mod ") && line.trim_end().ends_with(';'));
    let mut out = String::with_capacity(text.len() + declarations.len());
    if let Some(last) = last_mod {
        for (index, line) in lines.iter().enumerate() {
            out.push_str(line);
            if index == last {
                out.push_str(&declarations);
            }
        }
    } else {
        out.push_str(text);
        out.push('\n');
        out.push_str(&declarations);
    }
    out
}

fn is_module_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
        && !KEYWORDS.contains(&name)
}

fn read(path: &Utf8Path) -> anyhow::Result<String> {
    fs::read_to_string(path).with_context(|| format!("Failed to read {path}"))
}
