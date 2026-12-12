use derive_more::Display;
#[cfg(feature = "schema")]
use schemars::JsonSchema;
use std::{fmt, str::FromStr};

use crate::ValidError;
use serde::{
    Deserialize, Deserializer, Serialize,
    de::{self, Visitor},
};

const SHA256_HEX_LEN: usize = 64;

#[typeshare::typeshare]
#[derive(Debug, Display, Clone, Eq, PartialEq, Hash, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct Sha256(String);

impl Sha256 {
    #[cfg(feature = "server")]
    pub fn compute(data: &[u8]) -> Self {
        use sha2::Digest as _;
        let hash = sha2::Sha256::digest(data);
        Self(hex::encode(hash))
    }
}

impl FromStr for Sha256 {
    type Err = ValidError;

    fn from_str(hex_str: &str) -> Result<Self, Self::Err> {
        if is_valid_sha256(hex_str) {
            Ok(Self(hex_str.into()))
        } else {
            Err(ValidError::Sha256(hex_str.into()))
        }
    }
}

impl AsRef<str> for Sha256 {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl From<Sha256> for String {
    fn from(sha256: Sha256) -> Self {
        sha256.0
    }
}

impl<'de> Deserialize<'de> for Sha256 {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        deserializer.deserialize_str(Sha256Visitor)
    }
}

struct Sha256Visitor;

impl Visitor<'_> for Sha256Visitor {
    type Value = Sha256;

    fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
        formatter.write_str("a 64-character lowercase hex SHA-256 hash")
    }

    fn visit_str<E>(self, v: &str) -> Result<Self::Value, E>
    where
        E: de::Error,
    {
        v.parse().map_err(E::custom)
    }
}

pub fn is_valid_sha256(hex_str: &str) -> bool {
    hex_str.len() == SHA256_HEX_LEN
        && hex_str
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

#[cfg(test)]
mod tests {
    use hegel::{TestCase, generators as gs};
    use pretty_assertions::assert_eq;

    use super::{SHA256_HEX_LEN, Sha256, is_valid_sha256};
    use crate::keys::tests::broken;

    const LOWER_HEX: &str = "0123456789abcdef";
    const VALID_HEX: &str = "a665a45920422f9d417e4867efdc4fb8a04a1f3fff1fa07e998e86f7f7a27ae3";

    fn hex() -> impl gs::PrintableGenerator<String> {
        gs::text()
            .alphabet(LOWER_HEX)
            .min_size(SHA256_HEX_LEN)
            .max_size(SHA256_HEX_LEN)
    }

    /// `hex` with one digit made uppercase.
    #[hegel::composite]
    fn uppercased(tc: &TestCase, hex: String) -> String {
        let at = tc.draw(gs::integers::<usize>().max_value(SHA256_HEX_LEN - 1));
        let upper = tc.draw(gs::sampled_from(vec!['A', 'B', 'C', 'D', 'E', 'F']));
        hex.chars()
            .enumerate()
            .map(|(index, c)| if index == at { upper } else { c })
            .collect()
    }

    #[hegel::test]
    #[hegel::explicit_test_case(hex = VALID_HEX.to_owned())]
    fn property_accepts_64_lowercase_hex_digits(tc: TestCase) {
        let hex = tc.draw(hex());
        assert!(is_valid_sha256(&hex), "{hex}");
        let sha: Sha256 = hex.parse().unwrap();
        assert_eq!(sha.as_ref(), hex);
        let json = serde_json::to_string(&sha).unwrap();
        assert_eq!(serde_json::from_str::<Sha256>(&json).unwrap(), sha);
        assert_eq!(String::from(sha), hex);
    }

    #[hegel::test]
    #[hegel::explicit_test_case(hex = VALID_HEX.to_owned(), broken = String::new())]
    #[hegel::explicit_test_case(hex = VALID_HEX.to_owned(), broken = VALID_HEX.chars().skip(1).collect::<String>())]
    #[hegel::explicit_test_case(hex = VALID_HEX.to_owned(), broken = format!("{VALID_HEX}0"))]
    #[hegel::explicit_test_case(hex = VALID_HEX.to_owned(), broken = VALID_HEX.to_uppercase())]
    #[hegel::explicit_test_case(hex = VALID_HEX.to_owned(), broken = "g".repeat(SHA256_HEX_LEN))]
    fn property_rejects_anything_else(tc: TestCase) {
        let hex = tc.draw(hex());
        let broken = tc.draw(hegel::one_of!(
            broken(hex.clone(), LOWER_HEX),
            uppercased(hex)
        ));
        assert!(!is_valid_sha256(&broken), "{broken}");
        broken.parse::<Sha256>().unwrap_err();
        serde_json::from_str::<Sha256>(&serde_json::to_string(&broken).unwrap()).unwrap_err();
    }

    // FIPS 180-2, appendix B.1.
    #[cfg(feature = "server")]
    #[test]
    fn compute_matches_the_fips_vector() {
        assert_eq!(
            Sha256::compute(b"abc").as_ref(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }
}
