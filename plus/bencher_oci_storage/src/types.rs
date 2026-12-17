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
    use super::*;

    #[test]
    fn digest_parsing() {
        let digest = "sha256:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
        let parsed: Digest = digest.parse().unwrap();
        assert_eq!(parsed.algorithm(), "sha256");
        assert_eq!(
            parsed.hex_hash(),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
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
    fn digest_sha256_valid() {
        let digest =
            Digest::sha256("e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855")
                .unwrap();
        assert_eq!(digest.algorithm(), "sha256");
        assert_eq!(
            digest.hex_hash(),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
    }

    #[test]
    fn digest_sha256_invalid() {
        Digest::sha256("").unwrap_err();
        Digest::sha256("not-hex!").unwrap_err();
        Digest::sha256("ZZZZ").unwrap_err();
        // Too short
        Digest::sha256("abc123").unwrap_err();
        // Too long (65 chars)
        Digest::sha256("e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b8550")
            .unwrap_err();
    }

    #[test]
    fn digest_sha512_valid() {
        let hash = "cf83e1357eefb8bdf1542850d66d8007d620e4050b5715dc83f4a921d36ce9ce47d0d13c5d85f2b0ff8318d2877eec2f63b931bd47417a81a538327af927da3e";
        let digest: Digest = format!("sha512:{hash}").parse().unwrap();
        assert_eq!(digest.algorithm(), "sha512");
        assert_eq!(digest.hex_hash(), hash);
    }

    #[test]
    fn digest_sha512_invalid_length() {
        // Too short
        "sha512:abc123".parse::<Digest>().unwrap_err();
        // sha256-length hash with sha512 algorithm
        "sha512:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
            .parse::<Digest>()
            .unwrap_err();
    }

    #[test]
    fn digest_from_str_rejects_short_sha256() {
        "sha256:abc".parse::<Digest>().unwrap_err();
    }

    #[test]
    fn digest_case_normalization() {
        let upper = "sha256:E3B0C44298FC1C149AFBF4C8996FB92427AE41E4649B934CA495991B7852B855";
        let lower = "sha256:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
        let parsed_upper: Digest = upper.parse().unwrap();
        let parsed_lower: Digest = lower.parse().unwrap();
        assert_eq!(parsed_upper, parsed_lower);
        assert_eq!(parsed_upper.to_string(), lower);
    }

    #[test]
    fn digest_mixed_case_normalization() {
        let mixed = "sha256:AbCdEf0123456789abcdef0123456789ABCDEF0123456789abcdef0123456789";
        let parsed: Digest = mixed.parse().unwrap();
        assert_eq!(
            parsed.to_string(),
            "sha256:abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789"
        );
    }

    #[test]
    fn upload_id() {
        let id = UploadId::new();
        let parsed: UploadId = id.as_str().parse().unwrap();
        assert_eq!(id, parsed);
    }

    #[test]
    fn digest_from_sha256_bytes() {
        // SHA-256 of empty input is well-known
        let digest = Digest::from_sha256_bytes(b"");
        assert_eq!(
            digest.to_string(),
            "sha256:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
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
    fn digest_deserialize_rejects_invalid() {
        serde_json::from_str::<Digest>(r#""not-a-digest""#).unwrap_err();
    }

    #[test]
    fn digest_deserialize_accepts_valid() {
        serde_json::from_str::<Digest>(
            r#""sha256:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855""#,
        )
        .unwrap();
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
