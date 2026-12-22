use derive_more::Display;
#[cfg(feature = "schema")]
use schemars::JsonSchema;
use std::str::FromStr;
#[cfg(feature = "wasm")]
use wasm_bindgen::prelude::wasm_bindgen;

use serde::{Deserialize, Serialize};

use crate::ValidError;

#[typeshare::typeshare]
#[derive(Debug, Display, Clone, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(try_from = "String")]
#[cfg_attr(feature = "db", derive(diesel::FromSqlRow, diesel::AsExpression))]
#[cfg_attr(feature = "db", diesel(sql_type = diesel::sql_types::Text))]
pub struct Url(String);

#[cfg(feature = "db")]
crate::typed_string!(Url);

impl TryFrom<String> for Url {
    type Error = ValidError;

    fn try_from(url: String) -> Result<Self, Self::Error> {
        if is_valid_url(&url) {
            Ok(Self(url))
        } else {
            Err(ValidError::Url(url))
        }
    }
}

impl FromStr for Url {
    type Err = ValidError;

    fn from_str(url: &str) -> Result<Self, Self::Err> {
        Self::try_from(url.to_owned())
    }
}

impl Url {
    /// The most bytes of a URL.
    pub const MAX_LEN: usize = 2 << 10;

    pub fn is_web(&self) -> bool {
        is_valid_web_url(&self.0)
    }
}

impl AsRef<str> for Url {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl From<Url> for String {
    fn from(url: Url) -> Self {
        url.0
    }
}

/// Not held to [`Url::MAX_LEN`]: no request builds a URL this way, and a link to a plot can be longer.
impl From<url::Url> for Url {
    fn from(url: url::Url) -> Self {
        Self(url.into())
    }
}

impl TryFrom<Url> for url::Url {
    type Error = ValidError;

    fn try_from(url: Url) -> Result<Self, Self::Error> {
        Self::from_str(url.as_ref()).map_err(|e| ValidError::UrlToUrl(url, e))
    }
}

#[cfg_attr(feature = "wasm", wasm_bindgen)]
pub fn is_valid_url(url: &str) -> bool {
    parse(url).is_some()
}

#[cfg_attr(feature = "wasm", wasm_bindgen)]
pub fn is_valid_web_url(url: &str) -> bool {
    parse(url).is_some_and(|url| matches!(url.scheme(), "http" | "https"))
}

fn parse(url: &str) -> Option<::url::Url> {
    if url.len() > Url::MAX_LEN {
        return None;
    }
    ::url::Url::from_str(url).ok()
}

#[cfg(test)]
mod tests {
    use super::{Url, is_valid_url, is_valid_web_url};
    use pretty_assertions::assert_eq;

    #[test]
    fn is_valid_web_url_true() {
        for url in [
            "http://example.com",
            "https://example.com",
            "HTTPS://example.com",
            "https://example.com/path?query=string#fragment",
            "https://user:password@example.com",
        ] {
            assert_eq!(true, is_valid_web_url(url), "{url}");
        }
    }

    #[test]
    fn is_valid_web_url_false() {
        for url in [
            "",
            "example.com",
            "//example.com",
            "javascript:alert(document.domain)",
            "JavaScript:alert(document.domain)",
            " javascript:alert(document.domain)",
            "java\tscript:alert(document.domain)",
            "data:text/html,<script>alert(document.domain)</script>",
            "vbscript:msgbox(1)",
            "file:///etc/passwd",
            "ftp://example.com",
            "mailto:user@example.com",
            "httpx://example.com",
        ] {
            assert_eq!(false, is_valid_web_url(url), "{url}");
        }
    }

    #[test]
    fn is_valid_url_true() {
        for url in [
            "http://example.com",
            "https://example.com",
            "http://example.com/path?query=string#fragment",
            "https://user:password@example.com",
        ] {
            assert_eq!(true, is_valid_url(url), "{url}");
        }
    }

    #[test]
    fn is_valid_url_false() {
        for url in [
            "",
            "bad",
            "example.com",
            "http//missing-colon.com",
            "://missing-scheme.com",
        ] {
            assert_eq!(false, is_valid_url(url), "{url}");
        }
    }

    #[test]
    fn url_length_is_limited_in_bytes() {
        let url = |path: String| format!("https://example.com/{path}");
        let path_len = Url::MAX_LEN - url(String::new()).len();

        let longest = url("a".repeat(path_len));
        assert_eq!(true, is_valid_url(&longest));
        assert_eq!(true, is_valid_web_url(&longest));
        assert_eq!(longest.parse::<Url>().unwrap().as_ref(), longest);

        for too_long in [
            url("a".repeat(path_len + 1)),
            // The maximum in characters, and over it in bytes.
            url("é".repeat(path_len)),
        ] {
            assert_eq!(false, is_valid_url(&too_long), "{too_long}");
            assert_eq!(false, is_valid_web_url(&too_long), "{too_long}");
            too_long.parse::<Url>().unwrap_err();
        }
    }

    #[test]
    fn url_serde_roundtrip() {
        let url: Url = serde_json::from_str("\"https://example.com\"").unwrap();
        assert_eq!(url.as_ref(), "https://example.com");
        let json = serde_json::to_string(&url).unwrap();
        assert_eq!(json, "\"https://example.com\"");

        serde_json::from_str::<Url>("\"not a url\"").unwrap_err();
    }
}
