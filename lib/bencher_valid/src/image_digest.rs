use derive_more::Display;
#[cfg(feature = "schema")]
use schemars::JsonSchema;
use std::{fmt, str::FromStr};
#[cfg(feature = "wasm")]
use wasm_bindgen::prelude::wasm_bindgen;

use serde::{
    Deserialize, Deserializer, Serialize,
    de::{self, Visitor},
};

use crate::ValidError;

/// An OCI image digest in the format `algorithm:hex`.
///
/// Supports:
/// - `sha256:` followed by 64 hex characters
/// - `sha512:` followed by 128 hex characters
#[typeshare::typeshare]
#[derive(Debug, Display, Clone, Eq, PartialEq, Hash, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[cfg_attr(feature = "db", derive(diesel::FromSqlRow, diesel::AsExpression))]
#[cfg_attr(feature = "db", diesel(sql_type = diesel::sql_types::Text))]
pub struct ImageDigest(String);

#[cfg(feature = "db")]
crate::typed_string!(ImageDigest);

impl FromStr for ImageDigest {
    type Err = ValidError;

    fn from_str(digest: &str) -> Result<Self, Self::Err> {
        if is_valid_image_digest(digest) {
            Ok(Self(digest.into()))
        } else {
            Err(ValidError::ImageDigest(digest.into()))
        }
    }
}

impl ImageDigest {
    /// Return the algorithm portion of the digest (e.g. `"sha256"` or `"sha512"`).
    #[must_use]
    pub fn algorithm(&self) -> &str {
        self.0.split_once(':').map_or("sha256", |(alg, _)| alg)
    }

    /// Return the hex hash portion of the digest (after the `:`).
    #[must_use]
    pub fn hex_hash(&self) -> &str {
        self.0.split_once(':').map_or("", |(_, hex)| hex)
    }
}

impl AsRef<str> for ImageDigest {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl From<ImageDigest> for String {
    fn from(digest: ImageDigest) -> Self {
        digest.0
    }
}

impl<'de> Deserialize<'de> for ImageDigest {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        deserializer.deserialize_str(ImageDigestVisitor)
    }
}

struct ImageDigestVisitor;

impl Visitor<'_> for ImageDigestVisitor {
    type Value = ImageDigest;

    fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
        formatter.write_str("a valid OCI image digest (sha256:... or sha512:...)")
    }

    fn visit_str<E>(self, v: &str) -> Result<Self::Value, E>
    where
        E: de::Error,
    {
        v.parse().map_err(E::custom)
    }
}

/// Validates an OCI image digest.
///
/// Valid formats:
/// - `sha256:` followed by exactly 64 lowercase hex characters
/// - `sha512:` followed by exactly 128 lowercase hex characters
#[cfg_attr(feature = "wasm", wasm_bindgen)]
pub fn is_valid_image_digest(digest: &str) -> bool {
    if let Some(hex) = digest.strip_prefix("sha256:") {
        hex.len() == 64 && hex.chars().all(|c| matches!(c, '0'..='9' | 'a'..='f'))
    } else if let Some(hex) = digest.strip_prefix("sha512:") {
        hex.len() == 128 && hex.chars().all(|c| matches!(c, '0'..='9' | 'a'..='f'))
    } else {
        false
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use hegel::{TestCase, generators as gs};
    use pretty_assertions::assert_eq;

    use super::{ImageDigest, is_valid_image_digest};

    const LOWER_HEX: &str = "0123456789abcdef";
    const SHA256_HEX: &str = "a665a45920422f9d417e4867efdc4fb8a04a1f3fff1fa07e998e86f7f7a27ae3";

    /// An algorithm this type takes and the length of its lowercase hex.
    fn algorithms() -> impl gs::PrintableGenerator<(&'static str, usize)> {
        gs::sampled_from(vec![("sha256", 64), ("sha512", 128)])
    }

    /// A digest this type takes, its algorithm, and its hex.
    #[hegel::composite]
    pub(crate) fn digests(tc: &TestCase) -> (String, String, String) {
        let (algorithm, len) = tc.draw_named("algorithm", algorithms());
        let hex = tc.draw_named(
            "hex",
            gs::text().alphabet(LOWER_HEX).min_size(len).max_size(len),
        );
        (format!("{algorithm}:{hex}"), algorithm.to_owned(), hex)
    }

    /// A valid digest broken one way: its hex a digit short or long, sized for the other
    /// algorithm, with one digit made uppercase or not hex, or its algorithm unsupported.
    #[hegel::composite]
    pub(crate) fn broken_digests(tc: &TestCase) -> String {
        let (_digest, algorithm, mut hex) = tc.draw_named("digest", digests());
        let mut algorithm = algorithm;
        match tc.draw_named("way", gs::integers::<u8>().max_value(4)) {
            0 => {
                hex.pop();
            },
            1 => hex.push(tc.draw_named(
                "extra",
                gs::sampled_from(LOWER_HEX.chars().collect::<Vec<_>>()),
            )),
            2 => {
                if hex.len() == 64 {
                    hex = hex.repeat(2);
                } else {
                    hex.truncate(64);
                }
            },
            3 => {
                let at = tc.draw_named("at", gs::integers().max_value(hex.len() - 1));
                let digit = tc.draw_named(
                    "digit",
                    gs::sampled_from(vec!['A', 'F', 'g', 'z', ':', ' ']),
                );
                hex.replace_range(at..=at, &digit.to_string());
            },
            _ => {
                algorithm = tc
                    .draw_named(
                        "other_algorithm",
                        gs::sampled_from(vec!["sha384", "md5", "SHA256", "sha256+b64", ""]),
                    )
                    .to_owned();
            },
        }
        format!("{algorithm}:{hex}")
    }

    #[hegel::test]
    #[hegel::explicit_test_case(digest = (format!("sha256:{SHA256_HEX}"), "sha256".to_owned(), SHA256_HEX.to_owned()))]
    #[hegel::explicit_test_case(digest = (format!("sha512:{}", "0123456789abcdef".repeat(8)), "sha512".to_owned(), "0123456789abcdef".repeat(8)))]
    fn property_accepts_sha256_and_sha512_lowercase_hex(tc: TestCase) {
        let digest = tc.draw(digests());
        let (digest, algorithm, hex) = digest;
        assert!(is_valid_image_digest(&digest), "{digest}");
        let parsed: ImageDigest = digest.parse().unwrap();
        assert_eq!(parsed.as_ref(), digest);
        assert_eq!(parsed.to_string(), digest);
        assert_eq!(parsed.algorithm(), algorithm);
        assert_eq!(parsed.hex_hash(), hex);
        let json = serde_json::to_string(&parsed).unwrap();
        assert_eq!(serde_json::from_str::<ImageDigest>(&json).unwrap(), parsed);
        assert_eq!(String::from(parsed), digest);
    }

    #[hegel::test]
    #[hegel::explicit_test_case(digest = String::new())]
    #[hegel::explicit_test_case(digest = "sha256:".to_owned())]
    #[hegel::explicit_test_case(digest = "sha512:".to_owned())]
    #[hegel::explicit_test_case(digest = format!("sha256:{}", &SHA256_HEX[1..]))]
    #[hegel::explicit_test_case(digest = format!("sha256:{SHA256_HEX}f"))]
    #[hegel::explicit_test_case(digest = format!("sha256:{}g", &SHA256_HEX[1..]))]
    #[hegel::explicit_test_case(digest = format!("sha256:{}", SHA256_HEX.to_uppercase()))]
    #[hegel::explicit_test_case(digest = format!("sha256:{}", SHA256_HEX.repeat(2)))]
    #[hegel::explicit_test_case(digest = format!("sha512:{SHA256_HEX}"))]
    #[hegel::explicit_test_case(digest = format!("sha384:{SHA256_HEX}"))]
    #[hegel::explicit_test_case(digest = "md5:0123456789abcdef0123456789abcdef".to_owned())]
    #[hegel::explicit_test_case(digest = SHA256_HEX.to_owned())]
    #[hegel::explicit_test_case(digest = "sha256:abc".to_owned())]
    #[hegel::explicit_test_case(digest = "invalid".to_owned())]
    fn property_rejects_anything_else(tc: TestCase) {
        let digest = tc.draw(hegel::one_of!(broken_digests(), gs::text()));
        let (algorithm, hex) = digest.split_once(':').unwrap_or_default();
        let len = match algorithm {
            "sha256" => 64,
            "sha512" => 128,
            _ => 0,
        };
        tc.assume(len == 0 || hex.len() != len || !hex.chars().all(|c| LOWER_HEX.contains(c)));
        assert!(!is_valid_image_digest(&digest), "{digest}");
        digest.parse::<ImageDigest>().unwrap_err();
        serde_json::from_str::<ImageDigest>(&serde_json::to_string(&digest).unwrap()).unwrap_err();
    }
}
