//! OCI Registry Types

use std::fmt;
use std::str::FromStr;

use serde::Serialize;
use thiserror::Error;

/// A content-addressable digest (e.g., "sha256:abc123...")
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize)]
pub struct Digest(String);

#[derive(Debug, Error)]
pub enum DigestError {
    #[error("Invalid digest format: {0}")]
    InvalidFormat(String),
    #[error("Unsupported algorithm: {0}")]
    UnsupportedAlgorithm(String),
}

impl Digest {
    /// Expected hex hash length for SHA-256 (64 hex characters = 32 bytes)
    const SHA256_HEX_LEN: usize = 64;
    /// Expected hex hash length for SHA-512 (128 hex characters = 64 bytes)
    const SHA512_HEX_LEN: usize = 128;

    /// Creates a new SHA-256 digest from the given hex-encoded hash
    pub fn sha256(hex_hash: &str) -> Result<Self, DigestError> {
        if hex_hash.len() != Self::SHA256_HEX_LEN
            || !hex_hash.chars().all(|c| c.is_ascii_hexdigit())
        {
            return Err(DigestError::InvalidFormat(format!("sha256:{hex_hash}")));
        }
        Ok(Self(format!("sha256:{}", hex_hash.to_ascii_lowercase())))
    }

    /// Returns the algorithm part of the digest (e.g., "sha256")
    pub fn algorithm(&self) -> &str {
        // Safe: Digest is only constructed via FromStr or sha256(), both of which validate format
        self.0.split(':').next().unwrap_or("sha256")
    }

    /// Returns the hex-encoded hash part of the digest
    pub fn hex_hash(&self) -> &str {
        // Safe: Digest is only constructed via FromStr or sha256(), both of which validate format
        self.0.split(':').nth(1).unwrap_or("")
    }

    /// Returns the full digest string (e.g., "sha256:abc123...")
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Computes a SHA-256 digest from raw bytes
    pub fn from_sha256_bytes(data: &[u8]) -> Self {
        use sha2::Digest as _;
        let hash = sha2::Sha256::digest(data);
        // hex::encode always produces valid lowercase hex, infallible
        Self(format!("sha256:{}", hex::encode(hash)))
    }
}

impl fmt::Display for Digest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl FromStr for Digest {
    type Err = DigestError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        // OCI digest format: algorithm:encoded
        // algorithm: [a-z0-9]+([+._-][a-z0-9]+)*
        // encoded: [a-zA-Z0-9=_-]+
        let (algorithm, encoded) = s
            .split_once(':')
            .ok_or_else(|| DigestError::InvalidFormat(s.to_owned()))?;

        // Validate algorithm and get expected hash length
        let expected_len = match algorithm {
            "sha256" => Self::SHA256_HEX_LEN,
            "sha512" => Self::SHA512_HEX_LEN,
            _ => return Err(DigestError::UnsupportedAlgorithm(algorithm.to_owned())),
        };
        if encoded.len() != expected_len || !encoded.chars().all(|c| c.is_ascii_hexdigit()) {
            return Err(DigestError::InvalidFormat(s.to_owned()));
        }

        Ok(Self(s.to_ascii_lowercase()))
    }
}

impl<'de> serde::Deserialize<'de> for Digest {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        deserializer.deserialize_str(DigestVisitor)
    }
}

struct DigestVisitor;

impl serde::de::Visitor<'_> for DigestVisitor {
    type Value = Digest;

    fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
        formatter.write_str("a valid OCI digest")
    }

    fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Self::Value, E> {
        v.parse().map_err(E::custom)
    }
}

/// A tag name (e.g., "latest", "v1.0.0")
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize)]
pub struct Tag(String);

#[derive(Debug, Error)]
pub enum TagError {
    #[error("Invalid tag: {0}")]
    Invalid(String),
}

impl Tag {
    /// Returns the tag as a string slice
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Validates a tag according to OCI spec
    fn is_valid(tag: &str) -> bool {
        // Tag: [a-zA-Z0-9_][a-zA-Z0-9._-]{0,127}
        if tag.is_empty() || tag.len() > 128 {
            return false;
        }

        let mut chars = tag.chars();
        // Safe: we checked the tag is not empty above
        let Some(first) = chars.next() else {
            return false;
        };
        if !first.is_ascii_alphanumeric() && first != '_' {
            return false;
        }

        chars.all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '-')
    }
}

impl fmt::Display for Tag {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl FromStr for Tag {
    type Err = TagError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        if Self::is_valid(s) {
            Ok(Self(s.to_owned()))
        } else {
            Err(TagError::Invalid(s.to_owned()))
        }
    }
}

impl<'de> serde::Deserialize<'de> for Tag {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        deserializer.deserialize_str(TagVisitor)
    }
}

struct TagVisitor;

impl serde::de::Visitor<'_> for TagVisitor {
    type Value = Tag;

    fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
        formatter.write_str("a valid OCI tag")
    }

    fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Self::Value, E> {
        v.parse().map_err(E::custom)
    }
}

/// The name of a repository inside its project, as in `<project>/<name>`:
/// 1 OCI path component, `[a-z0-9]+((\.|_|__|-+)[a-z0-9]+)*`
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize)]
pub struct RepositoryName(String);

#[derive(Debug, Error)]
pub enum RepositoryNameError {
    #[error("Invalid repository name: {0}")]
    Invalid(String),
}

impl RepositoryName {
    /// Longest name, which keeps every storage key well inside an object store's key limit
    const MAX_LEN: usize = 128;

    /// Returns the name as a string slice
    pub fn as_str(&self) -> &str {
        &self.0
    }

    fn is_valid(name: &str) -> bool {
        if name.len() > Self::MAX_LEN {
            return false;
        }
        let mut chars = name.chars().peekable();
        loop {
            let mut component = false;
            while chars
                .next_if(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
                .is_some()
            {
                component = true;
            }
            if !component {
                return false;
            }
            match chars.next() {
                None => return true,
                Some('.') => {},
                Some('_') => {
                    chars.next_if_eq(&'_');
                },
                Some('-') => while chars.next_if_eq(&'-').is_some() {},
                Some(_) => return false,
            }
        }
    }
}

impl fmt::Display for RepositoryName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for RepositoryName {
    type Err = RepositoryNameError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        if Self::is_valid(s) {
            Ok(Self(s.to_owned()))
        } else {
            Err(RepositoryNameError::Invalid(s.to_owned()))
        }
    }
}

/// A reference to a manifest (either a tag or a digest)
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reference {
    Tag(Tag),
    Digest(Digest),
}

impl Reference {
    /// Returns true if this reference is a digest
    pub fn is_digest(&self) -> bool {
        matches!(self, Self::Digest(_))
    }

    /// Returns true if this reference is a tag
    pub fn is_tag(&self) -> bool {
        matches!(self, Self::Tag(_))
    }
}

impl fmt::Display for Reference {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Tag(tag) => write!(f, "{tag}"),
            Self::Digest(digest) => write!(f, "{digest}"),
        }
    }
}

impl FromStr for Reference {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        // If it contains a colon and looks like a digest, parse as digest
        if s.contains(':')
            && let Ok(digest) = s.parse::<Digest>()
        {
            return Ok(Self::Digest(digest));
        }

        // Otherwise, try to parse as a tag
        s.parse::<Tag>().map(Self::Tag).map_err(|e| e.to_string())
    }
}

/// A unique identifier for an in-progress upload
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize)]
pub struct UploadId(String);

impl UploadId {
    /// Creates a new random upload ID
    pub fn new() -> Self {
        Self(uuid::Uuid::new_v4().to_string())
    }

    /// Returns the upload ID as a string slice
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Default for UploadId {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Display for UploadId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl FromStr for UploadId {
    type Err = uuid::Error;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        // Validate it's a valid UUID
        let _uuid: uuid::Uuid = s.parse()?;
        Ok(Self(s.to_owned()))
    }
}

impl<'de> serde::Deserialize<'de> for UploadId {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        deserializer.deserialize_str(UploadIdVisitor)
    }
}

struct UploadIdVisitor;

impl serde::de::Visitor<'_> for UploadIdVisitor {
    type Value = UploadId;

    fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
        formatter.write_str("a valid UUID upload ID")
    }

    fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Self::Value, E> {
        v.parse().map_err(E::custom)
    }
}

/// Extracts the subject digest from manifest JSON bytes.
///
/// Returns `Some(subject_digest)` if the manifest has a `subject.digest` field
/// that parses as a valid `Digest`.
pub(crate) fn extract_subject_digest(manifest_bytes: &[u8]) -> Option<Digest> {
    let manifest = bencher_json::oci::Manifest::from_bytes(manifest_bytes).ok()?;
    manifest.subject()?.digest.parse::<Digest>().ok()
}

/// Builds a referrer descriptor from an already-parsed manifest.
///
/// Uses the typed `Manifest` fields (`media_type`, `artifact_type`, `annotations`,
/// `subject`) combined with the provided `digest` and `content_size` to produce an OCI
/// descriptor suitable for the referrers API.
///
/// Returns `None` if the manifest has no `subject` field or if `content_size` overflows `i64`.
pub(crate) fn build_referrer_descriptor(
    manifest: &bencher_json::oci::Manifest,
    digest: &Digest,
    content_size: usize,
) -> Option<(Digest, bencher_json::oci::OciDescriptor)> {
    let subject = manifest.subject()?;
    let subject_digest = subject.digest.parse::<Digest>().ok()?;

    let descriptor = bencher_json::oci::OciDescriptor {
        media_type: manifest.media_type().to_owned(),
        digest: digest.to_string(),
        size: i64::try_from(content_size).ok()?,
        urls: None,
        annotations: manifest.annotations().cloned(),
        data: None,
        artifact_type: manifest.artifact_type().map(ToOwned::to_owned),
    };

    Some((subject_digest, descriptor))
}

#[cfg(test)]
mod tests {
    use hegel::{TestCase, generators as gs};

    use super::*;

    const LOWER_HEX: &str = "0123456789abcdef";
    const EMPTY_SHA256: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

    /// The bytes of a SHA-256 or SHA-512 hash, with the algorithm's name.
    #[hegel::composite]
    fn hashes(tc: &TestCase) -> (&'static str, Vec<u8>) {
        let (algorithm, len) = tc.draw_named(
            "algorithm",
            gs::sampled_from(vec![("sha256", 32), ("sha512", 64)]),
        );
        let bytes = tc.draw_named(
            "bytes",
            gs::vecs(gs::integers::<u8>()).min_size(len).max_size(len),
        );
        (algorithm, bytes)
    }

    /// `hex` with each of its letters in either case.
    #[hegel::composite]
    fn any_case(tc: &TestCase, hex: String) -> String {
        let upper = tc.draw_named(
            "upper",
            gs::vecs(gs::booleans())
                .min_size(hex.len())
                .max_size(hex.len()),
        );
        hex.chars()
            .zip(upper)
            .map(|(c, upper)| if upper { c.to_ascii_uppercase() } else { c })
            .collect()
    }

    /// A digest of any hash in any case, as is or broken one way: another algorithm, a digit
    /// short or long, sized for the other algorithm, or one digit swapped for a character that
    /// is not hex.
    #[hegel::composite]
    fn near_digests(tc: &TestCase) -> String {
        let (algorithm, bytes) = tc.draw_named("hash", hashes());
        let mut hex = tc.draw_named("hex", any_case(hex::encode(bytes)));
        let mut algorithm = algorithm.to_owned();
        match tc.draw_named("way", gs::integers::<u8>().max_value(4)) {
            0 => {},
            1 => {
                algorithm = tc
                    .draw_named(
                        "other_algorithm",
                        gs::sampled_from(vec!["SHA256", "sha384", "md5", "sha256+b64", ""]),
                    )
                    .to_owned();
            },
            2 => {
                if tc.draw_named("longer", gs::booleans()) {
                    hex.push('a');
                } else {
                    hex.pop();
                }
            },
            3 => {
                let at = tc.draw_named("at", gs::integers().max_value(hex.len() - 1));
                let character =
                    tc.draw_named("character", gs::sampled_from(vec!['g', 'G', ':', ' ']));
                hex.replace_range(at..=at, &character.to_string());
            },
            _ => {
                if hex.len() == 64 {
                    hex = hex.repeat(2);
                } else {
                    hex.truncate(64);
                }
            },
        }
        format!("{algorithm}:{hex}")
    }

    /// `digest` with the hex after its first `:` in lowercase.
    fn lowercase_hex(digest: &str) -> String {
        match digest.split_once(':') {
            Some((algorithm, hex)) => format!("{algorithm}:{}", hex.to_ascii_lowercase()),
            None => digest.to_owned(),
        }
    }

    #[hegel::test]
    fn property_round_trips_any_hash_in_either_case(tc: TestCase) {
        let hash = tc.draw(hashes());
        let (algorithm, bytes) = hash;
        let hex = hex::encode(&bytes);
        let digest = format!("{algorithm}:{hex}");
        let written = format!("{algorithm}:{}", tc.draw(any_case(hex.clone())));

        let parsed: Digest = written.parse().unwrap();
        assert_eq!(parsed.as_str(), digest);
        assert_eq!(parsed.to_string(), digest);
        assert_eq!(parsed.algorithm(), algorithm);
        assert_eq!(parsed.hex_hash(), hex);
        assert_eq!(digest.parse::<Digest>().unwrap(), parsed);
        let json = serde_json::to_string(&parsed).unwrap();
        assert_eq!(serde_json::from_str::<Digest>(&json).unwrap(), parsed);
        assert_eq!(
            serde_json::from_str::<Digest>(&serde_json::to_string(&written).unwrap()).unwrap(),
            parsed
        );
        if algorithm == "sha256" {
            assert_eq!(
                Digest::sha256(written.strip_prefix("sha256:").unwrap()).unwrap(),
                parsed
            );
        }
    }

    // The registry's digests and a job's `ImageDigest` take the same digests, except that the
    // registry also takes the hex in uppercase, as the same digest in lowercase.
    #[hegel::test]
    #[hegel::explicit_test_case(digest = format!("sha256:{EMPTY_SHA256}"))]
    #[hegel::explicit_test_case(digest = format!("sha256:{}", EMPTY_SHA256.to_uppercase()))]
    #[hegel::explicit_test_case(digest = format!("SHA256:{EMPTY_SHA256}"))]
    #[hegel::explicit_test_case(digest = "sha256:abc".to_owned())]
    #[hegel::explicit_test_case(digest = format!("sha256:{EMPTY_SHA256}0"))]
    #[hegel::explicit_test_case(digest = format!("sha256:{}", EMPTY_SHA256.repeat(2)))]
    #[hegel::explicit_test_case(digest = format!("sha512:{EMPTY_SHA256}"))]
    #[hegel::explicit_test_case(digest = format!("sha512:{}", "a".repeat(127)))]
    #[hegel::explicit_test_case(digest = format!("sha512:{}", "a".repeat(129)))]
    #[hegel::explicit_test_case(digest = "not-a-digest".to_owned())]
    #[hegel::explicit_test_case(digest = "sha512:abc123".to_owned())]
    fn property_parses_as_an_image_digest_of_its_lowercase_hex(tc: TestCase) {
        let digest = tc.draw(hegel::one_of!(near_digests(), gs::text()));
        let parsed = digest
            .parse::<Digest>()
            .ok()
            .map(|digest| digest.to_string());
        let image = lowercase_hex(&digest)
            .parse::<bencher_json::ImageDigest>()
            .ok()
            .map(|digest| digest.to_string());
        assert_eq!(parsed, image, "{digest}");
        if digest.parse::<bencher_json::ImageDigest>().is_ok() {
            assert_eq!(parsed.as_deref(), Some(digest.as_str()));
        }
        let json = serde_json::to_string(&digest).unwrap();
        assert_eq!(
            serde_json::from_str::<Digest>(&json)
                .ok()
                .map(|digest| digest.to_string()),
            parsed
        );
    }

    #[hegel::test]
    #[hegel::explicit_test_case(hex = String::new())]
    #[hegel::explicit_test_case(hex = "not-hex!".to_owned())]
    #[hegel::explicit_test_case(hex = "ZZZZ".to_owned())]
    #[hegel::explicit_test_case(hex = "abc123".to_owned())]
    #[hegel::explicit_test_case(hex = EMPTY_SHA256[1..].to_owned())]
    #[hegel::explicit_test_case(hex = format!("{EMPTY_SHA256}0"))]
    fn property_takes_a_sha256_hex_as_its_digest_does(tc: TestCase) {
        let hex = tc.draw(hegel::one_of!(
            gs::text().alphabet(LOWER_HEX).min_size(64).max_size(64),
            gs::text()
                .alphabet("0123456789abcdefABCDEFgz-")
                .min_size(62)
                .max_size(66),
            gs::text()
        ));
        assert_eq!(
            Digest::sha256(&hex).ok(),
            format!("sha256:{hex}").parse::<Digest>().ok(),
            "{hex}"
        );
    }

    #[test]
    fn digest_from_sha256_bytes() {
        // SHA-256 of empty input is well-known
        let digest = Digest::from_sha256_bytes(b"");
        assert_eq!(digest.to_string(), format!("sha256:{EMPTY_SHA256}"));
    }

    #[test]
    fn repository_name_parsing() {
        for name in [
            "api",
            "a",
            "0",
            "client2",
            "my.api",
            "my_api",
            "my__api",
            "my-api",
            "my---api",
            "a.b_c__d-e--f",
            &"a".repeat(128),
        ] {
            assert_eq!(
                name.parse::<RepositoryName>().unwrap().as_str(),
                name,
                "{name}"
            );
        }
        for name in [
            "",
            "Api",
            "-api",
            "api-",
            ".api",
            "api.",
            "_api",
            "api_",
            "a..b",
            "a___b",
            "a.-b",
            "a/b",
            "a:b",
            "a b",
            &"a".repeat(129),
        ] {
            assert!(name.parse::<RepositoryName>().is_err(), "{name}");
        }
    }

    #[test]
    fn tag_parsing() {
        "latest".parse::<Tag>().unwrap();
        "v1.0.0".parse::<Tag>().unwrap();
        "1.0".parse::<Tag>().unwrap();
        "_underscore".parse::<Tag>().unwrap();

        "".parse::<Tag>().unwrap_err();
        "-dash-first".parse::<Tag>().unwrap_err();
    }

    #[test]
    fn reference_parsing() {
        let tag_ref: Reference = "latest".parse().unwrap();
        assert!(tag_ref.is_tag());

        let digest_ref: Reference =
            "sha256:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
                .parse()
                .unwrap();
        assert!(digest_ref.is_digest());
    }

    #[test]
    fn upload_id() {
        let id = UploadId::new();
        let parsed: UploadId = id.as_str().parse().unwrap();
        assert_eq!(id, parsed);
    }

    #[test]
    fn tag_deserialize_rejects_invalid() {
        // Path traversal should be rejected
        serde_json::from_str::<Tag>(r#""../../etc/passwd""#).unwrap_err();
    }

    #[test]
    fn tag_deserialize_accepts_valid() {
        let tag: Tag = serde_json::from_str(r#""latest""#).unwrap();
        assert_eq!(tag.as_str(), "latest");
    }

    #[test]
    fn upload_id_deserialize_rejects_invalid() {
        serde_json::from_str::<UploadId>(r#""not-a-uuid""#).unwrap_err();
    }

    #[test]
    fn upload_id_deserialize_accepts_valid() {
        let id = UploadId::new();
        let json = serde_json::to_string(&id).unwrap();
        let result: UploadId = serde_json::from_str(&json).unwrap();
        assert_eq!(result, id);
    }
}
