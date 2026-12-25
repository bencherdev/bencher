use percent_encoding::percent_decode_str;
use schemars::JsonSchema;
use serde::Deserialize;

/// A language the docs are in.
#[derive(Debug, Clone, Copy, Deserialize, JsonSchema, strum::AsRefStr, strum::EnumString)]
#[serde(rename_all = "lowercase")]
#[strum(serialize_all = "lowercase")]
pub enum DocsLanguage {
    En,
    De,
    Es,
    Fr,
    Ja,
    Ko,
    Pt,
    Ru,
    Zh,
}

/// Many times the longest page's address. A server refuses a much longer one as its own error.
const MAX_ADDRESS_BYTES: usize = 512;

/// A docs page or a learn post, and the section of it that an address names.
///
/// It holds a path alone, so whatever host an address named, the page is read from the console.
#[derive(Debug, Clone)]
pub struct DocsPage {
    /// The path with no slash at its end, such as `/de/docs/concepts/thresholds`.
    path: String,
    anchor: Option<String>,
}

impl DocsPage {
    /// Reads a path, or a URL that starts with one of `origins`, of a page or of its Markdown twin.
    ///
    /// The address is matched as text and never normalized. Past the origin, only a path of plain
    /// names passes, so another host, a port, a user, an escape, a `..`, or a backslash is refused.
    /// `language` replaces the address's own. The limit on the length leaves out the anchor, which
    /// is never sent, and which a client may escape to several times its length.
    pub fn new(address: &str, origins: &[&str], language: Option<DocsLanguage>) -> Option<Self> {
        let (address, anchor) = address
            .split_once('#')
            .map_or((address, None), |(address, anchor)| (address, Some(anchor)));
        if address.len() > MAX_ADDRESS_BYTES {
            return None;
        }
        let address = address.split_once('?').map_or(address, |(path, _)| path);
        let path = origins
            .iter()
            .find_map(|origin| address.strip_prefix(origin))
            .unwrap_or(address)
            .strip_prefix('/')?;
        let path = path.strip_suffix('/').unwrap_or(path);
        let path = path
            .strip_suffix("/index.md")
            .or_else(|| path.strip_suffix(".md"))
            .unwrap_or(path);
        let (own, page) = path
            .split_once('/')
            .and_then(|(first, rest)| Some((first.parse::<DocsLanguage>().ok()?, rest)))
            .map_or((None, path), |(own, rest)| (Some(own), rest));
        let mut names = page.split('/');
        if !(matches!(names.next(), Some("docs" | "learn")) && names.all(is_name)) {
            return None;
        }
        Some(Self {
            path: match language.or(own) {
                None | Some(DocsLanguage::En) => format!("/{page}"),
                Some(language) => format!("/{}/{page}", language.as_ref()),
            },
            anchor: anchor
                .map(|anchor| percent_decode_str(anchor).decode_utf8_lossy().into_owned())
                .filter(|anchor| !anchor.is_empty()),
        })
    }

    pub fn anchor(&self) -> Option<&str> {
        self.anchor.as_deref()
    }

    /// The path of the page's Markdown twin.
    pub fn twin(&self) -> String {
        format!("{}.md", self.path)
    }

    /// The page that this one moved to, at the section asked for, or else at the move's own.
    pub fn moved_to(self, page: Self) -> Self {
        Self {
            path: page.path,
            anchor: self.anchor.or(page.anchor),
        }
    }

    pub fn url(&self, origin: &str) -> String {
        let anchor = self
            .anchor
            .as_ref()
            .map_or_else(String::new, |anchor| format!("#{anchor}"));
        format!("{origin}{path}/{anchor}", path = self.path)
    }
}

/// A plain name between two slashes, which no server reads as anything else.
fn is_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('.')
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
}

#[cfg(test)]
mod tests {
    use super::{DocsLanguage, DocsPage};

    const CONSOLE: &str = "http://localhost:3000";
    const ORIGINS: &[&str] = &[CONSOLE, "https://bencher.dev"];

    fn url(address: &str, language: Option<DocsLanguage>) -> Option<String> {
        DocsPage::new(address, ORIGINS, language).map(|page| page.url(CONSOLE))
    }

    // Kills a form of a page's address that an agent copies from the docs and cannot read back,
    // and a bencher.dev URL that a self-hosted server reads anywhere but on its own console.
    #[test]
    fn every_form_of_an_address_names_its_page_on_the_console() {
        for address in [
            "/docs/concepts/thresholds/",
            "/docs/concepts/thresholds",
            "/docs/concepts/thresholds.md",
            "/docs/concepts/thresholds/index.md",
            "/docs/concepts/thresholds/?utm_source=agent",
            "/en/docs/concepts/thresholds/",
            "http://localhost:3000/docs/concepts/thresholds/",
            "https://bencher.dev/docs/concepts/thresholds.md",
        ] {
            assert_eq!(
                url(address, None).as_deref(),
                Some("http://localhost:3000/docs/concepts/thresholds/"),
                "{address}"
            );
        }
        assert_eq!(
            url("/docs/", None).as_deref(),
            Some("http://localhost:3000/docs/")
        );
        assert_eq!(
            DocsPage::new("/docs/", ORIGINS, None).map(|page| page.twin()),
            Some("/docs.md".to_owned())
        );
        assert_eq!(
            url("/learn/benchmarking/rust/criterion/", None).as_deref(),
            Some("http://localhost:3000/learn/benchmarking/rust/criterion/")
        );
    }

    // Kills a language that loses to the address's own, and one doubled in the path.
    #[test]
    fn the_language_replaces_the_address_s_own() {
        for (address, language, page) in [
            ("/docs/start/", Some(DocsLanguage::De), "/de/docs/start/"),
            ("/fr/docs/start/", Some(DocsLanguage::De), "/de/docs/start/"),
            ("/fr/docs/start/", Some(DocsLanguage::En), "/docs/start/"),
            ("/fr/docs/start/", None, "/fr/docs/start/"),
        ] {
            assert_eq!(
                url(address, language),
                Some(format!("{CONSOLE}{page}")),
                "{address}"
            );
        }
    }

    // Kills an anchor that a client escaped, in a language whose headings are not ASCII, matching
    // no section.
    #[test]
    fn an_anchor_is_read_as_the_page_writes_it() {
        for (address, anchor) in [
            ("/docs/a/#--key", Some("--key")),
            ("/zh/docs/a/#%E5%B7%A5%E5%85%B7", Some("工具")),
            ("/zh/docs/a/#工具", Some("工具")),
            ("/docs/a/#", None),
            ("/docs/a/", None),
        ] {
            let page = DocsPage::new(address, ORIGINS, None).unwrap();
            assert_eq!(page.anchor(), anchor, "{address}");
        }
    }

    // Kills an address that a server refuses for its length, which reads as an outage, and a long
    // anchor refused with it.
    #[test]
    fn only_the_address_before_the_anchor_has_a_limit() {
        let path = |length: usize| format!("/docs/{}", "a".repeat(length - "/docs/".len()));
        assert!(url(&path(512), None).is_some());
        assert!(url(&path(513), None).is_none());
        let anchor = "%D0%B0".repeat(200);
        assert!(url(&format!("/ru/docs/start/#{anchor}"), None).is_some());
    }

    // Kills an address that makes the server fetch from anywhere but the console's docs.
    #[test]
    fn a_hostile_address_is_refused() {
        for address in [
            // Another host, however it is written
            "https://evil.example/docs/start/",
            "https://bencher.dev.evil.example/docs/start/",
            "https://bencher.devil/docs/start/",
            "//evil.example/docs/start/",
            "/\\evil.example/docs/start/",
            "https:/\\evil.example/docs/start/",
            // A user
            "https://bencher.dev@evil.example/docs/start/",
            "https://user:password@bencher.dev/docs/start/",
            "http://localhost:3000@evil.example/docs/start/",
            // Another scheme
            "http://bencher.dev/docs/start/",
            "file:///docs/start/",
            "ftp://bencher.dev/docs/start/",
            "javascript:/docs/start/",
            // Another port
            "https://bencher.dev:8443/docs/start/",
            "https://bencher.dev:443/docs/start/",
            "http://localhost:30001/docs/start/",
            "http://localhost/docs/start/",
            // A way out of the docs
            "/docs/../console/",
            "/docs/..",
            "/docs/./start/",
            "/docs/%2e%2e/console/",
            "/docs/%2E%2E%2Fconsole/",
            "/docs/..%2fconsole/",
            "/docs/%252e%252e/console/",
            "/docs/..\\console/",
            "/docs\\..\\console/",
            "/docs/..;/console/",
            "/docs//evil.example/",
            "/docs/\u{ff0e}\u{ff0e}/console/",
            // What a URL parser drops
            "/docs/.\t./console/",
            "/docs/start/\r\nHost: evil.example",
            "/docs/start/\0",
            " /docs/start/",
            // What is not a docs page
            "/console/projects/",
            "/docsx/start/",
            "/api/v0/server/version",
            "/xx/docs/start/",
            "/de/de/docs/start/",
            "docs/start/",
            "/",
            "",
        ] {
            assert_eq!(url(address, None), None, "{address:?}");
        }
    }
}
