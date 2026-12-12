use std::str::FromStr;

#[cfg(feature = "server")]
use crate::OAuthCodeChallenge;
use crate::ValidError;

const MIN_LEN: usize = 43;
const MAX_LEN: usize = 128;

/// A PKCE code verifier: the secret behind an authorization request's code challenge,
/// 43 to 128 unreserved characters.
pub struct OAuthCodeVerifier(
    #[cfg_attr(
        not(feature = "server"),
        expect(dead_code, reason = "read only by the server's PKCE check")
    )]
    String,
);

impl OAuthCodeVerifier {
    /// Whether `challenge` is this verifier's `S256` challenge, compared in constant time.
    #[cfg(feature = "server")]
    pub fn verifies(&self, challenge: &OAuthCodeChallenge) -> bool {
        use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
        use sha2::{Digest as _, Sha256};
        use subtle::ConstantTimeEq as _;

        let computed = URL_SAFE_NO_PAD.encode(Sha256::digest(self.0.as_bytes()));
        computed
            .as_bytes()
            .ct_eq(challenge.as_ref().as_bytes())
            .into()
    }
}

impl FromStr for OAuthCodeVerifier {
    type Err = ValidError;

    fn from_str(verifier: &str) -> Result<Self, Self::Err> {
        if (MIN_LEN..=MAX_LEN).contains(&verifier.len())
            && verifier.bytes().all(|byte| {
                byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~')
            })
        {
            Ok(Self(verifier.to_owned()))
        } else {
            Err(ValidError::OAuthCodeVerifier)
        }
    }
}

#[cfg(test)]
mod tests {
    use hegel::{TestCase, generators as gs};

    use super::{MAX_LEN, MIN_LEN, OAuthCodeVerifier};

    /// The characters RFC 7636 allows in a code verifier.
    const UNRESERVED: &str = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-._~";

    fn verifiers() -> impl gs::PrintableGenerator<String> {
        gs::text()
            .alphabet(UNRESERVED)
            .min_size(MIN_LEN)
            .max_size(MAX_LEN)
    }

    /// A string near a verifier: unreserved characters at a length around either bound,
    /// or a verifier with one character that base64 or a form would bring in.
    #[hegel::composite]
    fn near_verifier(tc: &TestCase) -> String {
        if tc.draw_named("bad_character", gs::booleans()) {
            let mut verifier = tc.draw_named("verifier", verifiers()).into_bytes();
            let at = tc.draw_named("at", gs::integers().max_value(verifier.len() - 1));
            verifier[at] = tc.draw_named(
                "character",
                gs::sampled_from(vec![b'+', b'/', b'=', b' ', b'%']),
            );
            String::from_utf8(verifier).unwrap()
        } else {
            let len = tc.draw_named(
                "len",
                hegel::one_of!(
                    gs::integers().min_value(MIN_LEN - 3).max_value(MIN_LEN + 2),
                    gs::integers().min_value(MAX_LEN - 2).max_value(MAX_LEN + 3),
                ),
            );
            tc.draw_named(
                "text",
                gs::text().alphabet(UNRESERVED).min_size(len).max_size(len),
            )
        }
    }

    #[hegel::test]
    #[hegel::explicit_test_case(verifier = "a".repeat(42))]
    #[hegel::explicit_test_case(verifier = "a".repeat(43))]
    #[hegel::explicit_test_case(verifier = "a".repeat(128))]
    #[hegel::explicit_test_case(verifier = "a".repeat(129))]
    #[hegel::explicit_test_case(verifier = format!("{}+", "a".repeat(43)))]
    #[hegel::explicit_test_case(verifier = format!("{}/", "a".repeat(43)))]
    #[hegel::explicit_test_case(verifier = format!("{}=", "a".repeat(43)))]
    #[hegel::explicit_test_case(verifier = format!("{} ", "a".repeat(43)))]
    #[hegel::explicit_test_case(verifier = UNRESERVED.to_owned())]
    fn property_accepts_exactly_43_to_128_unreserved_characters(tc: TestCase) {
        let verifier = tc.draw(hegel::one_of!(verifiers(), near_verifier(), gs::text()));
        let unreserved = verifier.chars().all(|c| UNRESERVED.contains(c));
        let expected = unreserved && (43..=128).contains(&verifier.chars().count());
        assert_eq!(
            verifier.parse::<OAuthCodeVerifier>().is_ok(),
            expected,
            "{verifier:?}"
        );
    }

    /// The `S256` challenge of `verifier`, as RFC 7636 section 4.2 defines it.
    #[cfg(feature = "server")]
    fn s256(verifier: &str) -> crate::OAuthCodeChallenge {
        use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
        use sha2::{Digest as _, Sha256};

        URL_SAFE_NO_PAD
            .encode(Sha256::digest(verifier.as_bytes()))
            .parse()
            .unwrap()
    }

    #[cfg(feature = "server")]
    #[hegel::test]
    fn property_verifies_only_its_own_s256_challenge(tc: TestCase) {
        use hegel::Generator as _;

        let verifier = tc.draw(verifiers());
        let mine = verifier.clone();
        let other = tc.draw(verifiers().filter(move |other: &String| *other != mine));
        let challenge = s256(&verifier);
        assert!(
            verifier
                .parse::<OAuthCodeVerifier>()
                .unwrap()
                .verifies(&challenge),
            "{verifier}"
        );
        assert!(
            !other
                .parse::<OAuthCodeVerifier>()
                .unwrap()
                .verifies(&challenge),
            "{other} verifies {verifier}"
        );
    }

    // RFC 7636, Appendix B
    #[cfg(feature = "server")]
    #[test]
    fn verifies_only_its_own_s256_challenge() {
        use crate::OAuthCodeChallenge;

        let verifier: OAuthCodeVerifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"
            .parse()
            .unwrap();
        let challenge: OAuthCodeChallenge = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
            .parse()
            .unwrap();
        assert!(verifier.verifies(&challenge));

        let other: OAuthCodeVerifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXl"
            .parse()
            .unwrap();
        assert!(!other.verifies(&challenge));
    }
}
