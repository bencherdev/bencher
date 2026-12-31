//! The projects that the CI configuration of a checkout names.

use std::{
    fs::{self, File},
    io::Read as _,
    mem,
    path::{Path, PathBuf},
};

use bencher_json::{JsonSetupProposal, ProjectResourceId};

/// The most configuration files that are read.
const MAX_FILES: usize = 64;
/// The most bytes of a configuration file that is read.
const MAX_FILE_LEN: u64 = 256 * 1024;
/// More bytes than any project is named by.
const MAX_VALUE_LEN: usize = 256;

pub const GITHUB_WORKFLOWS: &str = ".github/workflows";
pub const GITLAB_CI: &str = ".gitlab-ci.yml";
pub const CIRCLECI: &str = ".circleci/config.yml";
pub const BUILDKITE: &str = ".buildkite";

const PROJECT_FLAG: &str = "--project";
const PROJECT_VARIABLE: &str = "BENCHER_PROJECT";

/// The projects that a proposal can have, each once. The checkout is untrusted text, so each is
/// only a name.
pub fn workflow_projects(root: &Path) -> Vec<ProjectResourceId> {
    let Ok(root) = root.canonicalize() else {
        return Vec::new();
    };
    let files = configuration_files(&root);
    first_projects(
        files
            .iter()
            .take(MAX_FILES)
            .filter_map(|path| read(&root, path)),
    )
}

/// The first projects in the texts, of which none is read after the last project that a proposal
/// can have. An untrusted checkout can have very many.
fn first_projects<I>(texts: I) -> Vec<ProjectResourceId>
where
    I: IntoIterator<Item = String>,
{
    let mut projects = Vec::new();
    for project in texts.into_iter().flat_map(|text| named_projects(&text)) {
        if !projects.contains(&project) {
            projects.push(project);
        }
        if projects.len() == JsonSetupProposal::MAX_ENTRIES {
            break;
        }
    }
    projects
}

fn configuration_files(root: &Path) -> Vec<PathBuf> {
    let mut files = yaml_files(&root.join(GITHUB_WORKFLOWS));
    files.push(root.join(GITLAB_CI));
    files.push(root.join(CIRCLECI));
    files.extend(yaml_files(&root.join(BUILDKITE)));
    files
}

pub fn yaml_files(directory: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(directory) else {
        return Vec::new();
    };
    let mut files = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "yml" || extension == "yaml")
        })
        .collect::<Vec<_>>();
    files.sort();
    files
}

/// A file that is not in the checkout, that is too long, or that cannot be read is no text.
fn read(root: &Path, path: &Path) -> Option<String> {
    let path = path.canonicalize().ok()?;
    let metadata = path.metadata().ok()?;
    if !path.starts_with(root) || !metadata.is_file() || metadata.len() > MAX_FILE_LEN {
        return None;
    }
    let mut text = Vec::new();
    File::open(path)
        .ok()?
        .take(MAX_FILE_LEN)
        .read_to_end(&mut text)
        .ok()?;
    Some(String::from_utf8_lossy(&text).into_owned())
}

/// The projects that `bencher run` and `BENCHER_PROJECT` name in the text, which is not parsed: the
/// commands are inside its strings.
fn named_projects(text: &str) -> Vec<ProjectResourceId> {
    let mut projects = Vec::new();
    for line in lines(text) {
        let flags = line.split([';', '|']).flat_map(|part| part.split("&&"));
        projects.extend(variables(&line));
        projects.extend(flags.filter_map(project_flag));
    }
    projects
}

/// The lines, with each command on 1 line and without the comments.
fn lines(text: &str) -> Vec<String> {
    let mut lines = Vec::<String>::new();
    let mut joins_next = false;
    let mut block = Block::None;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('#') {
            continue;
        }
        let indent = line.len() - line.trim_start().len();
        let folds = block.folds(indent, trimmed);
        // No command and no item of a list starts with 2 dashes, so this is 1 more flag.
        let is_flag = trimmed.starts_with("--");
        let (part, joins) = trimmed
            .strip_suffix('\\')
            .map_or((trimmed, false), |part| (part, true));
        match lines.last_mut() {
            Some(last) if joins_next || folds || is_flag => {
                last.push(' ');
                last.push_str(part);
            },
            Some(_) | None => lines.push(part.to_owned()),
        }
        joins_next = joins;
        if starts_folded_block(trimmed) {
            block = Block::Starts;
        }
    }
    lines
}

/// Where a line is beside a folded block of YAML, in which a line end is a space.
enum Block {
    None,
    /// The next line that is not empty gives the block its indent.
    Starts,
    /// In a block with this indent, below a line with the other one.
    At {
        indent: usize,
        last: usize,
    },
}

impl Block {
    /// Whether the line goes on with the one before it.
    fn folds(&mut self, indent: usize, trimmed: &str) -> bool {
        if trimmed.is_empty() {
            return false;
        }
        match self {
            Self::None => false,
            Self::Starts => {
                *self = Self::At {
                    indent,
                    last: indent,
                };
                false
            },
            Self::At {
                indent: of_block, ..
            } if indent < *of_block => {
                *self = Self::None;
                false
            },
            Self::At { last, .. } => mem::replace(last, indent) == indent,
        }
    }
}

/// Whether the line ends with a `>` that starts a block, as in `run: >-`.
fn starts_folded_block(line: &str) -> bool {
    let line = line.split_once(" #").map_or(line, |(line, _comment)| line);
    line.trim_end()
        .rsplit_once('>')
        .is_some_and(|(before, indicators)| {
            before.trim_end().ends_with([':', '-'])
                && indicators
                    .chars()
                    .all(|c| c.is_ascii_digit() || matches!(c, '+' | '-'))
        })
}

/// The value of `--project` in a command that has the words `bencher run`.
fn project_flag(command: &str) -> Option<ProjectResourceId> {
    let mut words = command
        .split(|c: char| c.is_whitespace() || matches!(c, '(' | ')' | '`'))
        .filter(|word| !word.is_empty())
        .take_while(|word| !word.starts_with('#'));
    let mut last = "";
    words.find(|word| {
        let word = unquoted(word);
        let is_run = last == "bencher" && word == "run";
        last = word;
        is_run
    })?;
    while let Some(word) = words.next() {
        let Some(value) = unquoted(word).strip_prefix(PROJECT_FLAG) else {
            continue;
        };
        if value.is_empty() {
            return project(words.next()?);
        } else if let Some(value) = value.strip_prefix('=') {
            return project(value);
        }
    }
    None
}

/// The values of `BENCHER_PROJECT:` and `BENCHER_PROJECT=`.
fn variables(line: &str) -> impl Iterator<Item = ProjectResourceId> {
    line.match_indices(PROJECT_VARIABLE)
        .filter_map(|(at, variable)| {
            let (before, after) = line.split_at_checked(at)?;
            if before.ends_with(|c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '$')) {
                return None;
            }
            // Its name can be in quotes too
            let after = after
                .strip_prefix(variable)?
                .trim_start_matches(['"', '\'']);
            let value = after.strip_prefix([':', '='])?.trim_start();
            let (value, _) = value.split_at(value.floor_char_boundary(MAX_VALUE_LEN));
            let ends = |c: char| c.is_whitespace() || matches!(c, ';' | '|' | '&' | ',' | '}');
            project(value.split(ends).next()?)
        })
}

/// A value that only the job knows has a `$`, so it is no project.
fn project(value: &str) -> Option<ProjectResourceId> {
    unquoted(value).parse().ok()
}

/// A word without its quotes, which are escaped inside a string.
fn unquoted(word: &str) -> &str {
    word.trim_matches(['"', '\'', '\\'])
}

#[cfg(test)]
mod tests {
    use std::{fs, iter::from_fn, path::Path};

    use tempfile::TempDir;

    use super::{MAX_FILE_LEN, MAX_FILES, MAX_VALUE_LEN, first_projects, workflow_projects};

    fn named(text: &str) -> Vec<String> {
        first_projects([text.to_owned()])
            .iter()
            .map(ToString::to_string)
            .collect()
    }

    fn write(directory: &TempDir, path: &str, text: &str) {
        let path = directory.path().join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn projects(root: &Path) -> Vec<String> {
        workflow_projects(root)
            .iter()
            .map(ToString::to_string)
            .collect()
    }

    #[test]
    fn github_actions() {
        assert_eq!(
            named(
                r#"
name: Benchmarks
on: [push]
jobs:
  literal:
    steps:
      - run: |
          cargo build
          bencher run \
            --branch main \
            --project literal \
            "cargo bench"
  folded:
    steps:
      - run: >-
          bencher run
          --branch main
          --project
          folded
          "cargo bench"
      - run: |
          bencher run --project \
            next-line cargo bench
      - run: > # one line
          bencher run
          --project
          commented
        env:
          "BENCHER_PROJECT": quoted
          BENCHER_API_KEY: ${{ secrets.BENCHER_API_KEY }}
  line:
    steps:
      - run: bencher run --project="line" "cargo bench"
      - run: "bencher run --project \"escaped\" cargo bench"
      - run: export REPORT="$(bencher run --quiet --project inner)"
"#
            ),
            [
                "literal",
                "folded",
                "next-line",
                "commented",
                "quoted",
                "line",
                "escaped",
                "inner"
            ]
        );
    }

    // The form of the GitLab CI/CD guide, which has no `\` and no block.
    #[test]
    fn gitlab_ci() {
        assert_eq!(
            named(
                "
variables:
  BENCHER_PROJECT: 'variable'
benchmark_main:
  script:
    - bencher run
        --project plain
        --branch main
        \"cargo bench\"
    - |
      bencher run \\
        --project block \\
        cargo bench
"
            ),
            ["variable", "plain", "block"]
        );
    }

    #[test]
    fn circle_ci() {
        assert_eq!(
            named(
                "
jobs:
  bench:
    environment: { BENCHER_PROJECT: flow, RUST_LOG: info }
    steps:
      - run:
          command: |
            export BENCHER_PROJECT=exported; bencher run cargo bench
"
            ),
            ["flow", "exported"]
        );
    }

    #[test]
    fn buildkite() {
        assert_eq!(
            named(
                r#"
steps:
  - command: "bencher run --project 'step' --adapter json ./bench.sh | tee out"
    env:
      BENCHER_PROJECT: "0b6f3f0e-6d0f-4a7e-8d3e-0a2b4c6d8e0f"
"#
            ),
            ["step", "0b6f3f0e-6d0f-4a7e-8d3e-0a2b4c6d8e0f"]
        );
    }

    // Kills a value that only the job knows, one of another tool, and one that is commented out.
    #[test]
    fn a_name_is_one_that_the_file_gives_to_bencher() {
        for text in [
            "bencher run --project $PROJECT cargo bench",
            "bencher run --project \"${PROJECT}\" cargo bench",
            "bencher run --project ${{ vars.PROJECT }} cargo bench",
            "bencher run --project=$(cat project) cargo bench",
            "BENCHER_PROJECT: ${{ vars.PROJECT }}",
            "BENCHER_PROJECT=$PROJECT",
            "echo ${BENCHER_PROJECT:-fallback}",
            "echo \"$BENCHER_PROJECT: done\"",
            "gcloud run deploy --project cloud",
            "uv run --project tool bench",
            "bencher run cargo bench; gcloud run --project cloud",
            "bencher run cargo bench && gcloud run --project cloud",
            "bencher run cargo bench | gcloud run --project cloud",
            "gcloud run --project cloud && bencher run cargo bench",
            "bencher run cargo bench\ngcloud run --project cloud",
            "bencher project list --project widgets",
            "# bencher run --project old cargo bench",
            "  # BENCHER_PROJECT: old",
            "bencher run cargo bench # --project old",
            "MY_BENCHER_PROJECT: other",
            "BENCHER_PROJECT_NAME: other",
            "BENCHER_PROJECT:",
            &format!("BENCHER_PROJECT: \"{}", "\"".repeat(MAX_VALUE_LEN)),
            &format!("BENCHER_PROJECT: {}", "a".repeat(MAX_VALUE_LEN + 1)),
            // The cut is inside of a character
            &format!("BENCHER_PROJECT=a{}", "\u{e9}".repeat(MAX_VALUE_LEN)),
            "bencher run --project",
            "bencher run --project --quiet",
            "bencher run --project Not_A_Slug cargo bench",
            "bencher run --project-name other cargo bench",
        ] {
            assert_eq!(named(text), Vec::<String>::new(), "{text}");
        }
    }

    // Kills a scan that takes minutes, since each project would be compared with all before it.
    #[test]
    fn no_text_is_read_after_the_8th_project() {
        let text = |projects: &str| {
            let lines = projects
                .split(' ')
                .map(|name| format!("BENCHER_PROJECT={name}"));
            lines.collect::<Vec<_>>().join("\n")
        };
        let texts = [text("a b a c"), text("c d e f g h i j")];
        let projects = first_projects(
            texts
                .into_iter()
                .chain(from_fn(|| panic!("a 3rd text is read"))),
        );
        assert_eq!(
            projects.iter().map(ToString::to_string).collect::<String>(),
            "abcdefgh"
        );
    }

    // Kills a value that ends only at a space.
    #[test]
    fn a_value_ends_where_a_shell_ends_it() {
        for text in [
            "BENCHER_PROJECT=widgets|tee",
            "BENCHER_PROJECT=widgets&& bencher run",
            "BENCHER_PROJECT=widgets;",
            "BENCHER_PROJECT='widgets' bencher run",
            "echo `bencher run --project widgets`",
            "echo $(bencher run --project widgets)",
        ] {
            assert_eq!(named(text), ["widgets"], "{text}");
        }
    }

    // Kills a folded block that takes the lines beside it into its command.
    #[test]
    fn a_folded_command_is_a_run_of_lines_with_1_indent() {
        assert_eq!(
            named(
                "
- run: > # one line
    bencher run cargo bench

    gcloud run --project after-a-gap
- run: >-
    bencher run cargo bench
      gcloud run --project deeper
- run: >-
    bencher run cargo bench
  with:
    gcloud: run --project outside
- run: >
    cargo build

    bencher
    run
    --project
    widgets
"
            ),
            ["widgets"]
        );
    }

    #[test]
    fn each_project_is_there_once() {
        assert_eq!(
            named(
                "
BENCHER_PROJECT: widgets
bencher run --project gadgets a | b; bencher run --project widgets && bencher run --project c
"
            ),
            ["widgets", "gadgets", "c"]
        );
    }

    #[test]
    fn the_files_of_each_provider_are_read() {
        let directory = tempfile::tempdir().unwrap();
        for (path, project) in [
            (".github/workflows/a.yml", "github-yml"),
            (".github/workflows/b.yaml", "github-yaml"),
            (".github/workflows/notes.md", "notes"),
            (".github/workflows/nested/c.yml", "nested"),
            (".github/dependabot.yml", "dependabot"),
            (".gitlab-ci.yml", "gitlab"),
            (".circleci/config.yml", "circle"),
            (".circleci/other.yml", "other"),
            (".buildkite/pipeline.yml", "buildkite-yml"),
            (".buildkite/release.yaml", "buildkite-yaml"),
            ("compose.yml", "compose"),
        ] {
            write(&directory, path, &format!("BENCHER_PROJECT: {project}\n"));
        }
        assert_eq!(
            projects(directory.path()),
            [
                "github-yml",
                "github-yaml",
                "gitlab",
                "circle",
                "buildkite-yml",
                "buildkite-yaml",
            ]
        );
    }

    #[test]
    fn a_file_that_cannot_be_read_hides_no_other() {
        let directory = tempfile::tempdir().unwrap();
        let workflows = directory.path().join(".github/workflows");
        fs::create_dir_all(workflows.join("a-directory.yml")).unwrap();
        fs::write(
            workflows.join("b-bytes.yml"),
            b"name: \xff\nBENCHER_PROJECT: bytes\n",
        )
        .unwrap();
        let padding = " ".repeat(usize::try_from(MAX_FILE_LEN).unwrap());
        write(
            &directory,
            ".github/workflows/c-large.yml",
            &format!("BENCHER_PROJECT: large\n{padding}"),
        );
        write(
            &directory,
            ".github/workflows/d-good.yml",
            "BENCHER_PROJECT: good\n",
        );
        assert_eq!(projects(directory.path()), ["bytes", "good"]);
    }

    #[test]
    fn at_most_64_files_are_read() {
        let directory = tempfile::tempdir().unwrap();
        for index in 0..=MAX_FILES {
            write(&directory, &format!(".github/workflows/{index:03}.yml"), "");
        }
        for index in [MAX_FILES - 1, MAX_FILES] {
            write(
                &directory,
                &format!(".github/workflows/{index:03}.yml"),
                &format!("BENCHER_PROJECT: project-{index}\n"),
            );
        }
        assert_eq!(projects(directory.path()), ["project-63"]);
    }

    // Kills a read that waits for whoever writes into a pipe.
    #[cfg(unix)]
    #[test]
    fn only_a_regular_file_is_opened() {
        use std::process::Command;

        let directory = tempfile::tempdir().unwrap();
        write(&directory, ".buildkite/good.yml", "BENCHER_PROJECT: good\n");
        let pipe = directory.path().join(".gitlab-ci.yml");
        assert!(
            Command::new("mkfifo")
                .arg(&pipe)
                .status()
                .unwrap()
                .success()
        );
        // This waits until something opens the pipe
        let mut writer = Command::new("sh")
            .args(["-c", "echo BENCHER_PROJECT: pipe > \"$0\""])
            .arg(&pipe)
            .spawn()
            .unwrap();
        let projects = projects(directory.path());
        writer.kill().unwrap();
        writer.wait().unwrap();
        assert_eq!(projects, ["good"]);
    }

    // Kills a read of a file that the checkout only points at, such as one of the person's own.
    #[cfg(unix)]
    #[test]
    fn no_symlink_leaves_the_checkout() {
        use std::os::unix::fs::symlink;

        let outside = tempfile::tempdir().unwrap();
        write(&outside, "secret.yml", "BENCHER_PROJECT: outside\n");
        let directory = tempfile::tempdir().unwrap();
        write(&directory, "ci/shared.yml", "BENCHER_PROJECT: inside\n");
        let workflows = directory.path().join(".github/workflows");
        fs::create_dir_all(&workflows).unwrap();
        symlink("../../ci/shared.yml", workflows.join("a.yml")).unwrap();
        symlink(outside.path().join("secret.yml"), workflows.join("b.yml")).unwrap();
        symlink(outside.path(), directory.path().join(".buildkite")).unwrap();

        // The root itself can be a symlink
        let link = outside.path().join("link");
        symlink(directory.path(), &link).unwrap();
        for root in [directory.path(), &link] {
            assert_eq!(projects(root), ["inside"]);
        }
    }
}
