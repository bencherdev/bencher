use derive_more::Display;
#[cfg(feature = "schema")]
use schemars::JsonSchema;
use std::{fmt, str::FromStr};

use serde::{
    Deserialize, Deserializer, Serialize,
    de::{self, Visitor},
};

use crate::ValidError;

const MAX_PATH_LEN: usize = 1024;
const SHA256_PREFIX: &str = "sha256:";
const SHA256_HEX_LEN: usize = 64;
const MAX_SIZE: u64 = i64::MAX as u64;

/// The path of an output file, as the run declared it.
#[typeshare::typeshare]
#[derive(Debug, Display, Clone, Eq, PartialEq, Hash, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[cfg_attr(feature = "db", derive(diesel::FromSqlRow, diesel::AsExpression))]
#[cfg_attr(feature = "db", diesel(sql_type = diesel::sql_types::Text))]
pub struct ArtifactPath(String);

#[cfg(feature = "db")]
crate::typed_string!(ArtifactPath);

/// Where Bencher stores the profile it takes of a job.
const PROFILE_PATH: &str = "profile.pprof";

impl ArtifactPath {
    /// The path of the profile that Bencher takes of a job.
    #[must_use]
    pub fn profile() -> Self {
        Self(PROFILE_PATH.to_owned())
    }

    /// The kind of the file: its extension, in lowercase, or empty when it has none.
    #[must_use]
    pub fn kind(&self) -> ArtifactKind {
        let name = self.file_name();
        let kind = match name.rsplit_once('.') {
            Some((stem, extension)) if !stem.is_empty() => extension.to_lowercase(),
            _ => String::new(),
        };
        ArtifactKind(kind)
    }

    /// The last part of the path.
    #[must_use]
    pub fn file_name(&self) -> &str {
        self.0
            .rsplit(['/', '\\'])
            .find(|part| !part.is_empty())
            .unwrap_or(&self.0)
    }
}

impl FromStr for ArtifactPath {
    type Err = ValidError;

    fn from_str(path: &str) -> Result<Self, Self::Err> {
        if is_valid_artifact_path(path) {
            Ok(Self(path.into()))
        } else {
            Err(ValidError::ArtifactPath(path.into()))
        }
    }
}

impl AsRef<str> for ArtifactPath {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl From<ArtifactPath> for String {
    fn from(path: ArtifactPath) -> Self {
        path.0
    }
}

impl<'de> Deserialize<'de> for ArtifactPath {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        deserializer.deserialize_str(ArtifactPathVisitor)
    }
}

struct ArtifactPathVisitor;

impl Visitor<'_> for ArtifactPathVisitor {
    type Value = ArtifactPath;

    fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
        formatter.write_str("a file path")
    }

    fn visit_str<E>(self, v: &str) -> Result<Self::Value, E>
    where
        E: de::Error,
    {
        v.parse().map_err(E::custom)
    }
}

/// A file path with a name, of at most 1024 bytes, and with no control character.
pub fn is_valid_artifact_path(path: &str) -> bool {
    path.len() <= MAX_PATH_LEN
        && !path.chars().any(char::is_control)
        && path.split(['/', '\\']).any(|part| !part.is_empty())
}

/// The kind of an artifact: the extension of its path, in lowercase.
#[typeshare::typeshare]
#[derive(Debug, Display, Clone, Eq, PartialEq, Hash, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[cfg_attr(feature = "db", derive(diesel::FromSqlRow, diesel::AsExpression))]
#[cfg_attr(feature = "db", diesel(sql_type = diesel::sql_types::Text))]
pub struct ArtifactKind(String);

#[cfg(feature = "db")]
crate::typed_string!(ArtifactKind);

impl FromStr for ArtifactKind {
    type Err = ValidError;

    fn from_str(kind: &str) -> Result<Self, Self::Err> {
        if kind.len() <= MAX_PATH_LEN && !kind.chars().any(|c| c.is_control() || c == '.') {
            Ok(Self(kind.into()))
        } else {
            Err(ValidError::ArtifactKind(kind.into()))
        }
    }
}

impl AsRef<str> for ArtifactKind {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl<'de> Deserialize<'de> for ArtifactKind {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        String::deserialize(deserializer)?
            .parse()
            .map_err(de::Error::custom)
    }
}

/// The SHA-256 digest of an artifact's bytes, as `sha256:` and 64 lowercase hex digits.
#[typeshare::typeshare]
#[derive(Debug, Display, Clone, Eq, PartialEq, Hash, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[cfg_attr(feature = "db", derive(diesel::FromSqlRow, diesel::AsExpression))]
#[cfg_attr(feature = "db", diesel(sql_type = diesel::sql_types::Text))]
pub struct ArtifactDigest(String);

#[cfg(feature = "db")]
crate::typed_string!(ArtifactDigest);

impl ArtifactDigest {
    /// The 64 hex digits of the digest.
    #[must_use]
    pub fn hex(&self) -> &str {
        self.0.get(SHA256_PREFIX.len()..).unwrap_or_default()
    }
}

impl FromStr for ArtifactDigest {
    type Err = ValidError;

    fn from_str(digest: &str) -> Result<Self, Self::Err> {
        if is_valid_artifact_digest(digest) {
            Ok(Self(digest.into()))
        } else {
            Err(ValidError::ArtifactDigest(digest.into()))
        }
    }
}

impl AsRef<str> for ArtifactDigest {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl From<ArtifactDigest> for String {
    fn from(digest: ArtifactDigest) -> Self {
        digest.0
    }
}

impl<'de> Deserialize<'de> for ArtifactDigest {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        String::deserialize(deserializer)?
            .parse()
            .map_err(de::Error::custom)
    }
}

pub fn is_valid_artifact_digest(digest: &str) -> bool {
    digest.strip_prefix(SHA256_PREFIX).is_some_and(|hex| {
        hex.len() == SHA256_HEX_LEN && hex.chars().all(|c| matches!(c, '0'..='9' | 'a'..='f'))
    })
}

/// The size of an artifact in bytes. An artifact may be an empty file.
#[derive(Debug, Display, Clone, Copy, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[cfg_attr(feature = "db", derive(diesel::FromSqlRow, diesel::AsExpression))]
#[cfg_attr(feature = "db", diesel(sql_type = diesel::sql_types::BigInt))]
pub struct ArtifactSize(u64);

impl TryFrom<u64> for ArtifactSize {
    type Error = ValidError;

    fn try_from(size: u64) -> Result<Self, Self::Error> {
        (size <= MAX_SIZE)
            .then_some(Self(size))
            .ok_or(ValidError::ArtifactSize(size))
    }
}

impl From<ArtifactSize> for u64 {
    fn from(size: ArtifactSize) -> Self {
        size.0
    }
}

impl<'de> Deserialize<'de> for ArtifactSize {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        u64::deserialize(deserializer)?
            .try_into()
            .map_err(de::Error::custom)
    }
}

#[cfg(feature = "db")]
mod db {
    use super::ArtifactSize;

    impl<DB> diesel::serialize::ToSql<diesel::sql_types::BigInt, DB> for ArtifactSize
    where
        DB: diesel::backend::Backend,
        for<'a> i64: diesel::serialize::ToSql<diesel::sql_types::BigInt, DB>
            + Into<<DB::BindCollector<'a> as diesel::query_builder::BindCollector<'a, DB>>::Buffer>,
    {
        fn to_sql<'b>(
            &'b self,
            out: &mut diesel::serialize::Output<'b, '_, DB>,
        ) -> diesel::serialize::Result {
            out.set_value(i64::try_from(self.0)?);
            Ok(diesel::serialize::IsNull::No)
        }
    }

    impl<DB> diesel::deserialize::FromSql<diesel::sql_types::BigInt, DB> for ArtifactSize
    where
        DB: diesel::backend::Backend,
        i64: diesel::deserialize::FromSql<diesel::sql_types::BigInt, DB>,
    {
        fn from_sql(bytes: DB::RawValue<'_>) -> diesel::deserialize::Result<Self> {
            Ok(u64::try_from(i64::from_sql(bytes)?)?.try_into()?)
        }
    }
}

#[cfg(test)]
mod tests {
    use hegel::{Generator as _, TestCase, generators as gs};
    use pretty_assertions::assert_eq;

    use super::{ArtifactDigest, ArtifactPath, ArtifactSize, is_valid_artifact_path};
    use crate::image_digest::{
        ImageDigest,
        tests::{broken_digests, digests},
    };

    fn kind(path: &str) -> String {
        path.parse::<ArtifactPath>().unwrap().kind().to_string()
    }

    #[test]
    fn kind_is_the_lowercase_extension_of_the_file_name() {
        assert_eq!(kind("out/latency.hlog"), "hlog");
        assert_eq!(kind("a.tar.GZ"), "gz");
        assert_eq!(kind("out.d/data"), "");
        assert_eq!(kind(".hidden"), "");
        assert_eq!(kind("dir\\trace.JSON"), "json");
        assert_eq!(kind("out/"), "");
    }

    #[test]
    fn file_name_is_the_last_named_part() {
        let path: ArtifactPath = "out/run/latency.hlog".parse().unwrap();
        assert_eq!(path.file_name(), "latency.hlog");
        let path: ArtifactPath = "out/run/".parse().unwrap();
        assert_eq!(path.file_name(), "run");
    }

    #[test]
    fn path() {
        assert_eq!(true, is_valid_artifact_path("a.bin"));
        assert_eq!(true, is_valid_artifact_path("/abs/out/b.hlog"));
        assert_eq!(false, is_valid_artifact_path(""));
        assert_eq!(false, is_valid_artifact_path("/"));
        assert_eq!(false, is_valid_artifact_path("a\nb"));
        assert_eq!(false, is_valid_artifact_path(&"a".repeat(1025)));
    }

    // An artifact's digest is an image's SHA-256 digest, and no other string is one.
    #[hegel::test]
    #[hegel::explicit_test_case(digest = format!("sha256:{}", "0a".repeat(32)))]
    #[hegel::explicit_test_case(digest = format!("sha512:{}", "0a".repeat(64)))]
    #[hegel::explicit_test_case(digest = format!("sha256:{}", "0A".repeat(32)))]
    #[hegel::explicit_test_case(digest = format!("sha256:{}", "0g".repeat(32)))]
    #[hegel::explicit_test_case(digest = format!("sha256:{}0", "0a".repeat(32)))]
    #[hegel::explicit_test_case(digest = format!("sha256:{}", "0a".repeat(64)))]
    #[hegel::explicit_test_case(digest = "sha256:0a".to_owned())]
    fn property_takes_exactly_the_sha256_image_digests(tc: TestCase) {
        let digest = tc.draw(hegel::one_of!(
            digests().map(|(digest, _algorithm, _hex)| digest),
            broken_digests(),
            gs::text()
        ));
        let parsed = digest
            .parse::<ArtifactDigest>()
            .ok()
            .map(|digest| (digest.to_string(), digest.hex().to_owned()));
        let image = digest
            .parse::<ImageDigest>()
            .ok()
            .filter(|digest| digest.algorithm() == "sha256")
            .map(|digest| (digest.to_string(), digest.hex_hash().to_owned()));
        assert_eq!(parsed, image, "{digest}");
    }

    #[test]
    fn size() {
        ArtifactSize::try_from(0).unwrap();
        ArtifactSize::try_from(i64::MAX as u64).unwrap();
        ArtifactSize::try_from(i64::MAX as u64 + 1).unwrap_err();
    }
}
