//! Digest hashing abstraction over SHA-256 and SHA-512.

use bencher_valid::ImageDigest;
use sha2::{Digest as _, Sha256, Sha512};

use crate::error::OciError;

/// Parses a digest of an algorithm the store hashes with.
pub(crate) fn parse_digest(digest: &str) -> Result<ImageDigest, OciError> {
    digest
        .parse()
        .map_err(|_err| OciError::InvalidReference(digest.to_owned()))
}

/// A digest hasher that supports both SHA-256 and SHA-512.
pub enum DigestHasher {
    Sha256(Sha256),
    Sha512(Sha512),
}

impl DigestHasher {
    /// Create a new hasher for the given algorithm name.
    pub fn from_algorithm(algorithm: &str) -> Result<Self, OciError> {
        match algorithm {
            "sha256" => Ok(Self::Sha256(Sha256::new())),
            "sha512" => Ok(Self::Sha512(Sha512::new())),
            _ => Err(OciError::UnsupportedDigestAlgorithm(algorithm.to_owned())),
        }
    }

    /// Feed data into the hasher.
    pub fn update(&mut self, data: &[u8]) {
        match self {
            Self::Sha256(h) => h.update(data),
            Self::Sha512(h) => h.update(data),
        }
    }

    /// Finalize and return the digest string (e.g. `"sha256:abcd..."`).
    pub fn finalize(self) -> String {
        match self {
            Self::Sha256(h) => format!("sha256:{}", hex::encode(h.finalize())),
            Self::Sha512(h) => format!("sha512:{}", hex::encode(h.finalize())),
        }
    }

    /// One-shot digest for in-memory data.
    #[cfg(any(feature = "registry", test))]
    pub fn digest(algorithm: &str, data: &[u8]) -> Result<String, OciError> {
        let mut hasher = Self::from_algorithm(algorithm)?;
        hasher.update(data);
        Ok(hasher.finalize())
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use hegel::{Generator as _, TestCase, generators as gs};
    use pretty_assertions::assert_eq;
    use sha2::{Digest as _, Sha256, Sha512};

    use super::DigestHasher;

    /// The digest of `data` under `algorithm`, written as a registry writes it.
    pub(crate) fn expected(algorithm: &str, data: &[u8]) -> String {
        match algorithm {
            "sha256" => format!("sha256:{}", hex::encode(Sha256::digest(data))),
            _ => format!("sha512:{}", hex::encode(Sha512::digest(data))),
        }
    }

    pub(crate) fn algorithms() -> impl gs::PrintableGenerator<&'static str> {
        gs::sampled_from(vec!["sha256", "sha512"])
    }

    /// `len` bytes that vary with `seed`.
    pub(crate) fn bytes(len: usize, seed: u8) -> Vec<u8> {
        (0..len)
            .zip((0..=250u8).cycle())
            .map(|(_, step)| seed.wrapping_add(step))
            .collect()
    }

    // Any data, split anywhere into any number of chunks, several hash blocks long or not.
    #[hegel::test]
    #[hegel::explicit_test_case(algorithm = "sha256", len = 0_usize, seed = 0_u8, cuts = Vec::<usize>::new())]
    #[hegel::explicit_test_case(algorithm = "sha512", len = 0_usize, seed = 0_u8, cuts = Vec::<usize>::new())]
    #[hegel::explicit_test_case(algorithm = "sha256", len = 300_usize, seed = 0_u8, cuts = Vec::<usize>::from([1, 65, 200]))]
    #[hegel::explicit_test_case(algorithm = "sha512", len = 300_usize, seed = 0_u8, cuts = Vec::<usize>::from([129]))]
    fn property_streaming_any_split_equals_one_shot(tc: TestCase) {
        let algorithm = tc.draw(algorithms());
        let len = tc.draw(gs::integers::<usize>().max_value(1024));
        let seed = tc.draw(gs::integers::<u8>());
        let cuts = tc.draw(gs::vecs(gs::integers::<usize>().max_value(len)).max_size(8));
        let data = bytes(len, seed);
        let mut cuts = cuts;
        cuts.sort_unstable();

        let mut hasher = DigestHasher::from_algorithm(algorithm).unwrap();
        let mut start = 0;
        for cut in cuts.into_iter().chain(std::iter::once(data.len())) {
            hasher.update(&data[start..cut]);
            start = cut;
        }
        let expected = expected(algorithm, &data);
        assert_eq!(hasher.finalize(), expected);
        assert_eq!(DigestHasher::digest(algorithm, &data).unwrap(), expected);
    }

    #[test]
    fn digest_hasher_sha256_empty() {
        let result = DigestHasher::digest("sha256", b"").unwrap();
        assert_eq!(
            result,
            "sha256:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
    }

    #[test]
    fn digest_hasher_sha512_empty() {
        let result = DigestHasher::digest("sha512", b"").unwrap();
        assert_eq!(
            result,
            "sha512:cf83e1357eefb8bdf1542850d66d8007d620e4050b5715dc83f4a921d36ce9ce47d0d13c5d85f2b0ff8318d2877eec2f63b931bd47417a81a538327af927da3e"
        );
    }

    #[hegel::test]
    #[hegel::explicit_test_case(algorithm = "md5".to_owned())]
    #[hegel::explicit_test_case(algorithm = "SHA256".to_owned())]
    #[hegel::explicit_test_case(algorithm = String::new())]
    fn property_refuses_any_other_algorithm(tc: TestCase) {
        let algorithm = tc.draw(gs::text().filter(|a: &String| a != "sha256" && a != "sha512"));
        let Err(_) = DigestHasher::from_algorithm(&algorithm) else {
            panic!("{algorithm} hashed");
        };
    }
}
