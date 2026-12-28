use bencher_json::PROD_BENCHER_URL_STR;
use bencher_schema::{
    context::ApiContext,
    error::{ErrorCode, api_error},
};
use dropshot::HttpError;
use rmcp::model::{CallToolResult, Tool};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::Value;
use slog::Logger;

use super::{json_schema, markdown_result, parse_input};
use crate::docs::{
    Console, DocsLanguage, DocsPage, Hit, Twin, absolute, anchors, cut, section, whole_sections,
};

/// The most characters of a section that a search returns.
const MAX_SECTION_CHARS: usize = 4_000;
/// The most characters that `read_docs` returns. Claude Code shows a model only the start of a
/// result of over 50,000.
const MAX_READ_CHARS: usize = 48_000;
/// The most characters of a list of sections.
const MAX_LIST_CHARS: usize = 2_000;
/// What a cut page keeps free for its list of sections and the words around it.
const MAX_REST_CHARS: usize = MAX_LIST_CHARS + 500;
const NOT_HELD: &str = "This server does not hold the page, so `read_docs` cannot read it. Fetch the address from the web.\n";
const NO_SECTIONS: &str =
    "No section holds a word of the query. Search again with the words the docs use.";

#[derive(Deserialize, JsonSchema)]
struct SearchDocsInput {
    /// 2 to 4 keywords, such as `threshold github actions`.
    query: String,
    /// The language to search in. English by default.
    #[serde(default)]
    lang: Option<DocsLanguage>,
}

#[derive(Deserialize, JsonSchema)]
struct ReadDocsInput {
    /// A docs page or a learn post: a URL from `search_docs`, or a path such as `/docs/concepts/thresholds/`.
    /// With an anchor, such as `#--threshold-metric`, only that section is returned.
    url: String,
    /// The language to read the page in, in place of the URL's own.
    #[serde(default)]
    lang: Option<DocsLanguage>,
}

pub fn search_tool(name: &'static str) -> Tool {
    Tool::new(
        name,
        "Search the Bencher docs, and return sections, each with its URL. The best sections come first, and each names the words it misses. \
         Use it first for a question about how Bencher works: `bencher` CLI flags, thresholds, \
         benchmark harnesses, CI workflows, the REST API, error codes, or self-hosting. \
         A section over 4,000 characters is cut: the rest can hold the answer, and `read_docs` returns all of it at its URL. \
         It does not search a project's data.",
        json_schema::<SearchDocsInput>(),
    )
}

pub async fn search(
    log: &Logger,
    context: &ApiContext,
    arguments: Value,
) -> Result<CallToolResult, HttpError> {
    let SearchDocsInput { query, lang } = parse_input(arguments)?;
    // The console trims a byte order mark too, as JavaScript does.
    let query = query.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
    if query.is_empty() {
        return Err(api_error(
            ErrorCode::ToolArgumentsInvalid,
            "The `query` is empty. Search with 2 to 4 keywords.",
        ));
    }
    let console = Console::new(log, context);
    let sections: Vec<String> = console
        .search(query, lang.unwrap_or(DocsLanguage::En))
        .await
        .map_err(|error| console.unavailable(&error))?
        .into_iter()
        .map(|hit| found(hit, console.origin()))
        .collect();
    Ok(markdown_result(if sections.is_empty() {
        NO_SECTIONS.to_owned()
    } else {
        sections.join("\n\n---\n\n")
    }))
}

/// A section that a search found, under a link that names its page and its heading.
fn found(hit: Hit, origin: &str) -> String {
    let Hit {
        path,
        title,
        heading,
        markdown,
        missing,
    } = hit;
    let url = format!("{origin}{path}");
    let name = heading.map_or_else(|| title.clone(), |heading| format!("{title}: {heading}"));
    let markdown = absolute(&markdown, origin);
    let section = if let Some(part) = cut(&markdown, MAX_SECTION_CHARS) {
        format!(
            "{part}\n\n{note} `read_docs` returns all of it: {url}",
            note = cut_note("section", &part, &markdown),
        )
    } else {
        markdown.trim_end().to_owned()
    };
    let missing = if missing.is_empty() {
        String::new()
    } else {
        format!("Missing words: `{}`\n\n", missing.join("`, `"))
    };
    format!("[{name}]({url})\n\n{missing}{section}")
}

pub fn read_tool(name: &'static str) -> Tool {
    Tool::new(
        name,
        "Read one page of the Bencher docs as Markdown, or one section of it. \
         Use it to follow a link in the docs, or to read the whole page around a section that `search_docs` found. \
         A page over 48,000 characters is cut, and ends with a list of the sections left out: \
         read each by its anchor.",
        json_schema::<ReadDocsInput>(),
    )
}

pub async fn read(
    log: &Logger,
    context: &ApiContext,
    arguments: Value,
) -> Result<CallToolResult, HttpError> {
    let ReadDocsInput { url, lang } = parse_input(arguments)?;
    let console = Console::new(log, context);
    let origin = console.origin();
    let page = DocsPage::new(&url, &[origin, PROD_BENCHER_URL_STR], lang).ok_or_else(|| {
        api_error(
            ErrorCode::ToolArgumentsInvalid,
            format!(
                "The `url` is not a page of the docs. Send a path that starts with `/docs/` or `/learn/`, or a URL that starts with `{origin}/docs/`. Find a page with `search_docs`."
            ),
        )
    })?;
    let asked = page.url(origin);
    let Some(Twin { page, markdown }) = console
        .read(page)
        .await
        .map_err(|error| console.unavailable(&error))?
    else {
        return Err(api_error(
            ErrorCode::DocsNotFound,
            format!("The docs have no page at {asked}. Find the page with `search_docs`."),
        ));
    };
    let markdown = absolute(&markdown, origin);
    let markdown = if !is_twin(&markdown) {
        // The page only names where its reader finds it, so it has no sections.
        if markdown.contains(&format!("]({origin}/")) {
            markdown
        } else {
            format!("{markdown}\n{NOT_HELD}")
        }
    } else if let Some(anchor) = page.anchor() {
        section(&markdown, anchor)
            .ok_or_else(|| no_section(&page, origin, &anchors(&markdown)))?
            .to_owned()
    } else {
        markdown
    };
    let url = page.url(origin);
    let moved = if url == asked {
        String::new()
    } else {
        format!("This page moved to {url}\n\n")
    };
    let limit = MAX_READ_CHARS.saturating_sub(moved.chars().count());
    let name = if page.anchor().is_some() {
        "section"
    } else {
        "page"
    };
    let markdown = fit(&markdown, limit, name);
    Ok(markdown_result(format!("{moved}{markdown}")))
}

/// All of the Markdown, or the sections of it that fit in `limit` characters and a list of the rest.
fn fit(markdown: &str, limit: usize, name: &str) -> String {
    if cut(markdown, limit).is_none() {
        return markdown.trim_end().to_owned();
    }
    let room = limit.saturating_sub(MAX_REST_CHARS);
    let part = whole_sections(markdown, room)
        .map(ToOwned::to_owned)
        .or_else(|| cut(markdown, room))
        .unwrap_or_default();
    let rest = anchors(markdown).split_off(anchors(&part).len());
    let next = if rest.is_empty() {
        " Fetch the page from the web for the rest.".to_owned()
    } else {
        format!(
            " `read_docs` returns each section left out at this page's URL with its anchor:\n\n{}",
            list(&rest)
        )
    };
    format!(
        "{part}\n\n---\n\n{note}{next}",
        note = cut_note(name, &part, markdown),
    )
}

/// The note that an answer holds only `part` of a page or section, and how much it leaves out.
fn cut_note(name: &str, part: &str, markdown: &str) -> String {
    let all = markdown.trim_end().chars().count();
    let left_out = all.saturating_sub(part.chars().count());
    format!("**This {name} is cut.** {left_out} of its {all} characters are left out.")
}

/// The anchors, one on each line, up to a limit.
fn list(anchors: &[&str]) -> String {
    let list = anchors
        .iter()
        .map(|anchor| format!("- `#{anchor}`"))
        .collect::<Vec<_>>()
        .join("\n");
    cut(&list, MAX_LIST_CHARS).map_or(list, |part| {
        format!("{part}\n- And more, which `search_docs` finds")
    })
}

/// Whether the Markdown is a page's own, which starts with its frontmatter.
fn is_twin(markdown: &str) -> bool {
    markdown.starts_with("---\n")
}

fn no_section(page: &DocsPage, origin: &str, anchors: &[&str]) -> HttpError {
    let sections = if anchors.is_empty() {
        "Read the page without an anchor.".to_owned()
    } else {
        format!(
            "Read the page without an anchor, or one of its sections:\n\n{}",
            list(anchors)
        )
    };
    api_error(
        ErrorCode::DocsNotFound,
        format!(
            "The docs have no section at {}. {sections}",
            page.url(origin)
        ),
    )
}
