use std::{
    fs::File,
    io::{BufRead as _, BufReader, BufWriter, Write as _},
};

use camino::Utf8PathBuf;

use crate::parser::TaskReleaseNotes;

/// The site that the changelog's links are relative to.
const SITE: &str = "https://bencher.dev";

#[derive(Debug)]
pub struct ReleaseNotes {
    changelog: Option<Utf8PathBuf>,
    path: Option<Utf8PathBuf>,
}

impl TryFrom<TaskReleaseNotes> for ReleaseNotes {
    type Error = anyhow::Error;

    fn try_from(release_notes: TaskReleaseNotes) -> Result<Self, Self::Error> {
        let TaskReleaseNotes { changelog, path } = release_notes;
        Ok(Self { changelog, path })
    }
}

impl ReleaseNotes {
    pub fn exec(&self) -> anyhow::Result<()> {
        let changelog_path = self
            .changelog
            .clone()
            .unwrap_or_else(|| Utf8PathBuf::from("changelog.md"));
        let changelog_file = File::open(changelog_path)?;

        let file_path = self
            .path
            .clone()
            .unwrap_or_else(|| Utf8PathBuf::from("release-notes.md"));
        let output_file = File::create(file_path)?;

        let buffered_reader = BufReader::new(changelog_file);
        let mut buffered_writer = BufWriter::new(output_file);
        let mut header = true;
        for line in buffered_reader.lines() {
            let line = line?;
            if header {
                if line.starts_with("## Pending") {
                    anyhow::bail!("Release notes still pending");
                } else if line.starts_with("##") {
                    header = false;
                }
                continue;
            }

            if line.starts_with("##") {
                break;
            }
            buffered_writer.write_all(absolute_links(&line).as_bytes())?;
            buffered_writer.write_all(b"\n")?;
        }

        Ok(())
    }
}

/// The line with each link that starts with `/` on the site, since the release page is on another.
fn absolute_links(line: &str) -> String {
    let site_target = format!("]({SITE}/");
    // A backtick opens or closes inline code, so only every other part can hold a link.
    line.split('`')
        .enumerate()
        .map(|(index, part)| {
            if index.is_multiple_of(2) {
                part.replace("](/", &site_target)
            } else {
                part.to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join("`")
}

#[cfg(test)]
mod tests {
    use super::absolute_links;

    // Kills a relative link left as it is, an absolute one given a second site, and a path or a
    // link in backticks changed.
    #[test]
    fn only_relative_links_go_to_the_site() {
        assert_eq!(
            absolute_links(
                "- [`bencher auth`](/docs/reference/cli/auth/#subcommands), [terms](/legal/terms-of-use/), [CI](https://github.com/bencherdev/bencher/actions), `/llms.txt`, and `[a](/b/)`"
            ),
            "- [`bencher auth`](https://bencher.dev/docs/reference/cli/auth/#subcommands), [terms](https://bencher.dev/legal/terms-of-use/), [CI](https://github.com/bencherdev/bencher/actions), `/llms.txt`, and `[a](/b/)`"
        );
    }
}
