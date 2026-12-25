use std::{borrow::Cow, iter};

/// A line of a Markdown twin.
#[derive(Clone, Copy)]
struct Line<'a> {
    start: usize,
    text: &'a str,
    /// Whether the line is in a fenced block, its fences included.
    code: bool,
}

/// What an anchor's line opens.
#[derive(Clone, Copy)]
enum Opening {
    /// A heading, in a list item or out of one.
    Heading { level: usize },
    /// An item of a list, by its indent, as a command's flag is.
    Item { indent: usize },
}

/// The section that `anchor` names: a heading and all up to the next one of its level or higher, or a
/// flag and what it holds. It has at least what the search's section at the anchor has.
pub fn section<'a>(markdown: &'a str, anchor: &str) -> Option<&'a str> {
    let mut lines = lines(markdown).filter(|line| !line.code);
    let start = lines.find(|line| line.anchors().contains(&anchor))?;
    let opening = start.opening();
    let end = lines
        .find(|line| line.closes(opening))
        .map_or(markdown.len(), |line| line.start);
    markdown.get(start.start..end).map(str::trim_end)
}

/// Every section's own anchor, in the page's order.
pub fn anchors(markdown: &str) -> Vec<&str> {
    lines(markdown)
        .filter(|line| !line.code)
        .filter_map(|line| line.anchors().first().copied())
        .collect()
}

/// All before the last section that starts within `limit` characters, or nothing where none does.
/// Only a heading with an anchor starts a section here, so what is left out can be asked for.
pub fn whole_sections(markdown: &str, limit: usize) -> Option<&str> {
    lines(markdown)
        .filter(|line| line.start > 0 && !line.code)
        .filter(|line| line.level().is_some() && !line.anchors().is_empty())
        .filter_map(|line| markdown.get(..line.start))
        .map(str::trim_end)
        .take_while(|whole| whole.chars().count() <= limit)
        .last()
}

/// The whole lines of the Markdown that fit in `limit` characters, or nothing where all of it does.
/// A fenced block that the cut falls in is closed, within the limit.
pub fn cut(markdown: &str, limit: usize) -> Option<String> {
    markdown.trim_end().chars().nth(limit)?;
    let mut fence = None;
    // What closes the block that is open, on a line of its own
    let mut close = String::new();
    let mut length = 0;
    let mut end = 0;
    let mut kept = String::new();
    for text in markdown.split_inclusive('\n') {
        let before = fence;
        is_code(text, &mut fence);
        if fence != before {
            close = fence.map_or_else(String::new, |marks| closing_fence(text, marks));
        }
        end += text.len();
        length += text.chars().count();
        if length > limit + 1 {
            break;
        }
        let part = markdown.get(..end)?;
        let part = if close.is_empty() {
            part.trim_end().to_owned()
        } else {
            format!("{part}{close}")
        };
        if part.chars().count() <= limit {
            kept = part;
        }
    }
    Some(kept)
}

/// The line that closes a fenced block of `marks`, in the quote or list item that `open` starts it in.
fn closing_fence(open: &str, marks: usize) -> String {
    open.chars()
        .take_while(|c| *c != '`')
        .map(|c| if c == '>' { c } else { ' ' })
        .chain(iter::repeat_n('`', marks))
        .collect()
}

/// The Markdown with each root-relative link made absolute, and each path in the block for agents.
/// A self-hosted console writes both, since it does not know its own address.
pub fn absolute(markdown: &str, origin: &str) -> String {
    let link = format!("]({origin}/");
    let path = format!(": `{origin}/");
    lines(markdown)
        .map(|line| {
            if line.code {
                Cow::Borrowed(line.text)
            } else if line.names_an_index() {
                Cow::Owned(line.text.replace(": `/", &path))
            } else {
                Cow::Owned(line.text.replace("](/", &link))
            }
        })
        .collect()
}

fn lines(markdown: &str) -> impl Iterator<Item = Line<'_>> {
    let mut start = 0;
    let mut fence = None;
    markdown.split_inclusive('\n').map(move |text| {
        let line = Line {
            start,
            text,
            code: is_code(text, &mut fence),
        };
        start += text.len();
        line
    })
}

/// Whether a line is in a fenced block, given the length of the `fence` that is open, if any.
fn is_code(text: &str, fence: &mut Option<usize>) -> bool {
    // A block can sit in a quote or a list item, whose marker comes first.
    let text = text
        .trim_start_matches(|c: char| c.is_ascii_digit() || matches!(c, ' ' | '>' | '-' | '.'))
        .trim_end();
    let rest = text.trim_start_matches('`');
    let marks = text.len() - rest.len();
    if let Some(open) = *fence {
        if marks >= open && rest.is_empty() {
            *fence = None;
        }
        true
    } else if marks >= 3 && !rest.contains('`') {
        *fence = Some(marks);
        true
    } else {
        false
    }
}

impl<'a> Line<'a> {
    /// The anchors the line is marked with, as in `## Heading {#anchor}`, or right after a flag's name.
    fn anchors(self) -> Vec<&'a str> {
        if self.level().is_some() {
            // A heading is marked with its own anchor, and then with each older one it keeps.
            self.text
                .split(" {#")
                .skip(1)
                .filter_map(|mark| mark.split_once('}'))
                .map(|(anchor, _)| anchor)
                .collect()
        } else {
            self.flag().into_iter().collect()
        }
    }

    /// The anchor right after the code that starts the line.
    fn flag(self) -> Option<&'a str> {
        let (_, rest) = self.content().strip_prefix('`')?.split_once('`')?;
        let (anchor, _) = rest.strip_prefix(" {#")?.split_once('}')?;
        Some(anchor)
    }

    fn opening(self) -> Opening {
        self.level().map_or(
            Opening::Item {
                indent: self.indent(),
            },
            |level| Opening::Heading { level },
        )
    }

    fn closes(self, opening: Opening) -> bool {
        match opening {
            Opening::Heading { level } => self.level().is_some_and(|own| own <= level),
            Opening::Item { indent } => !self.text.trim().is_empty() && self.indent() <= indent,
        }
    }

    fn level(self) -> Option<usize> {
        let content = self.content();
        let rest = content.trim_start_matches('#');
        let level = content.len() - rest.len();
        (level > 0 && rest.starts_with(' ')).then_some(level)
    }

    fn indent(self) -> usize {
        self.text.len() - self.text.trim_start_matches(' ').len()
    }

    /// The line past its indent and its list markers.
    fn content(self) -> &'a str {
        let mut content = self.text.trim_start_matches(' ');
        while let Some(rest) = item(content) {
            content = rest.trim_start_matches(' ');
        }
        content
    }

    /// Whether the line is one of the block for agents that names the search or an index.
    fn names_an_index(self) -> bool {
        self.text.starts_with("> - ")
            && (self.text.contains("/.well-known/search?") || self.text.contains("/llms.txt`"))
    }
}

/// What follows a list marker, `- ` or `1. `.
fn item(text: &str) -> Option<&str> {
    text.strip_prefix("- ").or_else(|| {
        let rest = text.trim_start_matches(|c: char| c.is_ascii_digit());
        rest.strip_prefix(". ").filter(|_| rest.len() < text.len())
    })
}

#[cfg(test)]
mod tests {
    use super::{absolute, anchors, cut, section};

    const TWIN: &str = "---
title: \"Run\"
---

> **For agents.** This is the Markdown twin of a Bencher docs page.
>
> - Search with 2 to 4 keywords, do not crawl: `/.well-known/search?q=<QUERY>`
> - Every page in this section: `/docs/reference/llms.txt`
> - Read a page as Markdown: replace the `/` at the end of its path with `.md`.

# Run

See [Thresholds](/docs/concepts/thresholds.md#t-test), [below](#steps), and [out](https://example.com/).

## Steps {#steps}

```sh
# Not a heading {#fake}
echo '[not a link](/docs/)'
```

1. Run:
   ```sh
   # Not a heading either {#fake-too}
   bencher run
   ```

### Detail {#detail}

The detail.

## Commands {#commands}

- <details>
  <summary>Up</summary>

  ### `up` {#up}

  Start the server.

  #### `--detach` {#--detach}

  Detach.

  </details>
- ### Down {#down} {#stop}

  Stop the server.

  1. ### Data {#data}

     Keep it.

  Then start again.

After the list.

## Options {#options}

- `--key <KEY>` {#--key} (repeatable): The key.
  - Environment variable: `BENCHER_API_KEY`

  More about the key.
- `--quiet` {#--quiet}: Say less. Not `x` {#y}.

## [Keep Going: Next](/docs/next.md)
";

    // Kills a section that ends at a comment in a shell sample or at its own subsection, that
    // runs into its neighbor, or that takes a flag's facts from it.
    #[test]
    fn a_section_holds_all_that_is_under_it_and_nothing_else() {
        let steps = section(TWIN, "steps").unwrap();
        assert!(steps.starts_with("## Steps {#steps}\n"), "{steps}");
        assert!(
            steps.ends_with("### Detail {#detail}\n\nThe detail."),
            "{steps}"
        );
        assert_eq!(
            section(TWIN, "detail"),
            Some("### Detail {#detail}\n\nThe detail.")
        );
        assert_eq!(
            section(TWIN, "--key"),
            Some(
                "- `--key <KEY>` {#--key} (repeatable): The key.\n  - Environment variable: `BENCHER_API_KEY`\n\n  More about the key."
            )
        );
        assert_eq!(
            section(TWIN, "--quiet"),
            Some("- `--quiet` {#--quiet}: Say less. Not `x` {#y}.")
        );
        for missing in ["fake", "fake-too", "y", "step", ""] {
            assert_eq!(section(TWIN, missing), None, "{missing}");
        }
    }

    // Kills a section in a list item that is not found, one that ends with its item and loses what
    // the search has after it, and an older anchor that its heading keeps.
    #[test]
    fn a_section_in_a_list_item_ends_at_the_next_heading() {
        assert_eq!(
            section(TWIN, "up"),
            Some(
                "  ### `up` {#up}\n\n  Start the server.\n\n  #### `--detach` {#--detach}\n\n  Detach.\n\n  </details>"
            )
        );
        assert_eq!(
            section(TWIN, "--detach"),
            Some("  #### `--detach` {#--detach}\n\n  Detach.\n\n  </details>")
        );
        for anchor in ["down", "stop"] {
            assert_eq!(
                section(TWIN, anchor),
                Some("- ### Down {#down} {#stop}\n\n  Stop the server."),
                "{anchor}"
            );
        }
        assert_eq!(
            section(TWIN, "data"),
            Some(
                "  1. ### Data {#data}\n\n     Keep it.\n\n  Then start again.\n\nAfter the list."
            )
        );
    }

    // Kills a list of sections that names what is not one.
    #[test]
    fn every_anchor_names_a_section() {
        assert_eq!(
            anchors(TWIN),
            [
                "steps", "detail", "commands", "up", "--detach", "down", "data", "options",
                "--key", "--quiet"
            ]
        );
    }

    // Kills a limit that is off by 1, that counts bytes, or that cuts what fits.
    #[test]
    fn only_what_is_over_the_limit_is_cut() {
        for letter in ["a", "é", "工", "🐰"] {
            let text = |last: usize| format!("{}\n{}", letter.repeat(6), letter.repeat(last));
            assert_eq!(cut(&text(3), 10), None, "{letter}");
            assert_eq!(cut(&text(4), 10), Some(letter.repeat(6)), "{letter}");
        }
        assert_eq!(cut("", 10), None);
        // The line that ends at the limit stays, and its line end does not count.
        assert_eq!(cut("aaaaa\nbbbb\ncc", 10).as_deref(), Some("aaaaa\nbbbb"));
        assert_eq!(cut("aaaaa\nbbbbb\ncc", 10).as_deref(), Some("aaaaa"));
        // A line that does not fit is left out whole.
        assert_eq!(cut("aaaaaaaaaaa", 10).as_deref(), Some(""));
    }

    // Kills a cut that leaves a block open, so all that follows it reads as code, one that closes
    // it past the limit or outside its list item, and a table row cut in 2.
    #[test]
    fn a_cut_leaves_nothing_open() {
        let code = "Run:\n\n```sh\none\ntwo\n```\n\nDone.";
        assert_eq!(cut(code, 20).as_deref(), Some("Run:\n\n```sh\none\n```"));
        assert_eq!(cut(code, 18).as_deref(), Some("Run:\n\n```sh\n```"));
        assert_eq!(cut(code, 14).as_deref(), Some("Run:"));
        assert_eq!(
            cut(code, 28).as_deref(),
            Some("Run:\n\n```sh\none\ntwo\n```")
        );
        assert_eq!(
            cut("- ````md\n  ```\n  a\n  ````\n", 21).as_deref(),
            Some("- ````md\n  ```\n  ````")
        );
        assert_eq!(
            cut("> ```\n> a\n> b\n> ```\n", 16).as_deref(),
            Some("> ```\n> a\n> ```")
        );
        let table = "| A | B |\n| --- | --- |\n| one | two |\n| three | four |";
        assert_eq!(
            cut(table, 50).as_deref(),
            Some("| A | B |\n| --- | --- |\n| one | two |")
        );
    }

    // Kills a link that an agent cannot follow from the answer, and a code sample changed on the way.
    #[test]
    fn root_relative_links_start_at_the_console() {
        let absolute = absolute(TWIN, "http://localhost:3000");
        for expected in [
            "`http://localhost:3000/.well-known/search?q=<QUERY>`",
            "`http://localhost:3000/docs/reference/llms.txt`",
            "replace the `/` at the end",
            "[Thresholds](http://localhost:3000/docs/concepts/thresholds.md#t-test), [below](#steps), and [out](https://example.com/)",
            "echo '[not a link](/docs/)'",
            "## [Keep Going: Next](http://localhost:3000/docs/next.md)",
        ] {
            assert!(absolute.contains(expected), "{expected}: {absolute}");
        }
    }
}
