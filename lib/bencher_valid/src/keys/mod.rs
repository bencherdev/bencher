pub mod bencher_key;
pub mod email_change;
pub mod invite;
pub mod jwt_hash;
pub mod project_key;
pub mod project_key_hash;
pub mod session_token;
pub mod session_token_hash;
pub mod sign_in;
pub mod user_key;
pub mod user_key_hash;

pub use bencher_key::BencherKey;
pub use email_change::{EmailChangeSecret, EmailChangeSecretHash};
pub use invite::{InviteSecret, InviteSecretHash};
pub use jwt_hash::JwtHash;
pub use project_key::ProjectKey;
pub use project_key_hash::ProjectKeyHash;
pub use session_token::SessionToken;
pub use session_token_hash::SessionTokenHash;
pub use sign_in::{
    BindingSecret, BindingSecretHash, LinkSecret, LinkSecretHash, SignInCode, SignInCodeHash,
};
pub use user_key::UserKey;
pub use user_key_hash::UserKeyHash;

/// The random bytes of a secret that [`secret_impl!`] emits.
const SECRET_BYTES: usize = 32;
/// The unpadded base64url length of [`SECRET_BYTES`].
const SECRET_LEN: usize = 43;

pub(crate) fn is_valid_secret(secret: &str) -> bool {
    use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};

    secret.len() == SECRET_LEN
        && URL_SAFE_NO_PAD
            .decode(secret)
            .is_ok_and(|bytes| bytes.len() == SECRET_BYTES)
}

#[cfg(feature = "server")]
pub(crate) fn generate_secret() -> Result<String, rand::rngs::SysError> {
    use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
    use rand::TryRng as _;

    let mut bytes = [0; SECRET_BYTES];
    rand::rngs::SysRng.try_fill_bytes(&mut bytes)?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

/// Emit the impl blocks (`generate`, a redacted `Debug`, `TryFrom`/`FromStr`, and `AsRef`) for a
/// secret of [`SECRET_BYTES`] bytes from the operating system's random number generator,
/// base64url without padding. The `pub struct $name(String);` declaration stays explicit in the
/// caller, as for [`api_key_impl!`].
macro_rules! secret_impl {
    ($name:ident, error = $err:ident $(,)?) => {
        impl $name {
            #[cfg(feature = "server")]
            pub fn generate() -> ::core::result::Result<Self, ::rand::rngs::SysError> {
                $crate::keys::generate_secret().map(Self)
            }
        }

        impl ::core::fmt::Debug for $name {
            fn fmt(&self, f: &mut ::core::fmt::Formatter<'_>) -> ::core::fmt::Result {
                f.write_str(concat!(stringify!($name), "(************)"))
            }
        }

        impl ::core::convert::TryFrom<::std::string::String> for $name {
            type Error = $crate::ValidError;

            fn try_from(
                secret: ::std::string::String,
            ) -> ::core::result::Result<Self, Self::Error> {
                if $crate::keys::is_valid_secret(&secret) {
                    ::core::result::Result::Ok(Self(secret))
                } else {
                    ::core::result::Result::Err($crate::ValidError::$err)
                }
            }
        }

        impl ::core::str::FromStr for $name {
            type Err = $crate::ValidError;

            fn from_str(secret: &str) -> ::core::result::Result<Self, Self::Err> {
                <Self as ::core::convert::TryFrom<::std::string::String>>::try_from(
                    secret.to_owned(),
                )
            }
        }

        impl ::core::convert::AsRef<str> for $name {
            fn as_ref(&self) -> &str {
                &self.0
            }
        }
    };
}

pub(crate) use secret_impl;

/// ~178 bits of entropy.
/// <https://github.blog/engineering/platform-security/behind-githubs-new-authentication-token-formats/>
pub(crate) const KEY_RANDOM_LEN: usize = 30;

pub(crate) const SHA256_HEX_LEN: usize = 64;

/// Alphanumeric charset for key generation (0-9, A-Z, a-z = 62 characters)
#[cfg(feature = "server")]
pub(crate) const KEY_CHARSET: &[u8] =
    b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";

#[cfg(feature = "server")]
#[expect(
    clippy::indexing_slicing,
    reason = "index is bounded by KEY_CHARSET.len()"
)]
pub(crate) fn generate_random_body() -> String {
    use rand::RngExt as _;
    let mut rng = rand::rng();
    std::iter::repeat_with(|| {
        let idx = rng.random_range(0..KEY_CHARSET.len());
        KEY_CHARSET[idx] as char
    })
    .take(KEY_RANDOM_LEN)
    .collect()
}

pub(crate) fn is_valid_alphanumeric_body(body: &str) -> bool {
    body.len() == KEY_RANDOM_LEN && body.bytes().all(|b| b.is_ascii_alphanumeric())
}

pub(crate) fn is_valid_sha256_hex(s: &str) -> bool {
    s.len() == SHA256_HEX_LEN && s.bytes().all(|b| b.is_ascii_hexdigit())
}

#[cfg(feature = "server")]
pub(crate) fn sha256_hex(input: &[u8]) -> String {
    use sha2::Digest as _;
    hex::encode(sha2::Sha256::digest(input))
}

/// Emit the impl blocks (`PREFIX` / `SANITIZED` / `LENGTH` associated consts,
/// `generate`, `Debug`/`Display`/`Sanitize`/`TryFrom`/`FromStr`/`AsRef`/`From`,
/// and the private `is_valid` validator) for a `bencher_*_*` API key newtype.
///
/// The `pub struct $name(String);` declaration stays explicit in the caller so
/// `typeshare-cli` and serde/schema derives apply at the syntactic level —
/// declarative macros aren't expanded by typeshare, which would otherwise drop
/// these types from the generated `bencher.ts`.
macro_rules! api_key_impl {
    (
        $name:ident,
        prefix = $prefix:literal,
        error = $err:ident $(,)?
    ) => {
        impl $name {
            pub const PREFIX: &'static str = $prefix;
            const SANITIZED: &'static str = concat!($prefix, "******************************");
            const LENGTH: usize = $prefix.len() + $crate::keys::KEY_RANDOM_LEN;

            #[cfg(feature = "server")]
            pub fn generate() -> Self {
                Self(format!(
                    "{}{}",
                    Self::PREFIX,
                    $crate::keys::generate_random_body()
                ))
            }

            fn is_valid(key: &str) -> bool {
                key.len() == Self::LENGTH
                    && key
                        .strip_prefix(Self::PREFIX)
                        .is_some_and($crate::keys::is_valid_alphanumeric_body)
            }
        }

        impl ::core::fmt::Debug for $name {
            fn fmt(&self, f: &mut ::core::fmt::Formatter<'_>) -> ::core::fmt::Result {
                ::core::fmt::Display::fmt(self, f)
            }
        }

        impl ::core::fmt::Display for $name {
            fn fmt(&self, f: &mut ::core::fmt::Formatter<'_>) -> ::core::fmt::Result {
                if cfg!(debug_assertions) {
                    write!(f, "{}", self.0)
                } else {
                    write!(f, "{}", Self::SANITIZED)
                }
            }
        }

        impl $crate::Sanitize for $name {
            fn sanitize(&mut self) {
                self.0 = Self::SANITIZED.into();
            }
        }

        impl ::core::convert::TryFrom<::std::string::String> for $name {
            type Error = $crate::ValidError;

            fn try_from(key: ::std::string::String) -> ::core::result::Result<Self, Self::Error> {
                if Self::is_valid(&key) {
                    ::core::result::Result::Ok(Self(key))
                } else {
                    ::core::result::Result::Err($crate::ValidError::$err(key.len()))
                }
            }
        }

        impl ::core::str::FromStr for $name {
            type Err = $crate::ValidError;

            fn from_str(key: &str) -> ::core::result::Result<Self, Self::Err> {
                <Self as ::core::convert::TryFrom<::std::string::String>>::try_from(key.to_owned())
            }
        }

        impl ::core::convert::AsRef<str> for $name {
            fn as_ref(&self) -> &str {
                &self.0
            }
        }

        impl ::core::convert::From<$name> for ::std::string::String {
            fn from(key: $name) -> Self {
                key.0
            }
        }
    };
}

/// Emit the standard `mod tests` block for a key type defined via
/// [`api_key_impl!`]. `sample` is a fully-formed valid key, drawn beside the
/// generated ones so the wire prefix stays pinned.
macro_rules! api_key_tests {
    (
        $name:ident,
        sample = $sample:literal $(,)?
    ) => {
        #[cfg(test)]
        mod tests {
            use hegel::{Generator as _, TestCase, generators as gs};
            use pretty_assertions::assert_eq;

            use super::*;
            use $crate::keys::KEY_RANDOM_LEN;

            // The explicit test cases name these, as an attribute cannot take a
            // macro variable.
            const SAMPLE: &str = $sample;
            const PREFIX: &str = $name::PREFIX;

            fn sample() -> String {
                SAMPLE.to_owned()
            }

            fn wrong_prefix() -> String {
                SAMPLE.replacen("bencher", "Bencher", 1)
            }

            fn of_len(len: usize) -> String {
                format!("{PREFIX}{}", "A".repeat(len))
            }

            fn ends_in_bang() -> String {
                format!("{}!", of_len(KEY_RANDOM_LEN - 1))
            }

            fn key() -> impl gs::PrintableGenerator<String> {
                hegel::one_of!(
                    gs::just(sample()),
                    gs::text()
                        .alphabet($crate::keys::tests::ALPHANUMERIC)
                        .min_size(KEY_RANDOM_LEN)
                        .max_size(KEY_RANDOM_LEN)
                        .map(|body| format!("{PREFIX}{body}")),
                )
            }

            #[hegel::test]
            fn property_accepts_the_prefix_and_an_alphanumeric_body(tc: TestCase) {
                let key = tc.draw(key());
                let parsed: $name = key.parse().unwrap();
                assert_eq!(parsed.as_ref(), key);

                let json = serde_json::to_string(&parsed).unwrap();
                assert_eq!(json, format!("\"{key}\""));
                assert_eq!(serde_json::from_str::<$name>(&json).unwrap(), parsed);
                assert_eq!(String::from(parsed.clone()), key);

                let mut sanitized = parsed;
                $crate::Sanitize::sanitize(&mut sanitized);
                assert_eq!(sanitized.as_ref(), $name::SANITIZED);
            }

            #[hegel::test]
            #[hegel::explicit_test_case(key = sample(), broken = String::new())]
            #[hegel::explicit_test_case(key = sample(), broken = wrong_prefix())]
            #[hegel::explicit_test_case(key = sample(), broken = of_len(KEY_RANDOM_LEN - 1))]
            #[hegel::explicit_test_case(key = sample(), broken = of_len(KEY_RANDOM_LEN + 1))]
            #[hegel::explicit_test_case(key = sample(), broken = ends_in_bang())]
            fn property_rejects_a_broken_key_without_quoting_it(tc: TestCase) {
                let key = tc.draw(key());
                let broken = tc.draw($crate::keys::tests::broken(
                    key,
                    $crate::keys::tests::ALPHANUMERIC,
                ));
                let err = broken.parse::<$name>().unwrap_err();
                let body = broken.get($name::PREFIX.len()..).unwrap_or_default();
                $crate::keys::tests::assert_never_quoted(&err, body);
                serde_json::from_str::<$name>(&serde_json::to_string(&broken).unwrap())
                    .unwrap_err();
            }

            #[cfg(feature = "server")]
            #[test]
            fn generate_makes_distinct_valid_keys() {
                let (first, second) = ($name::generate(), $name::generate());
                assert!($name::is_valid(first.as_ref()), "{first}");
                assert!($name::is_valid(second.as_ref()), "{second}");
                assert_ne!(first, second);
            }
        }
    };
}

/// Emit the impl blocks for a key-hash newtype (`From<&KeyType>`, `FromStr`,
/// `AsRef<str>`, plus the diesel `typed_string!` impls when the `db` feature is
/// on). The `pub struct $name(String);` declaration stays explicit in the
/// caller so the conditional diesel derives apply at the AST level.
macro_rules! api_key_hash_impl {
    (
        $name:ident,
        $key_ty:ident,
        error = $err:ident $(,)?
    ) => {
        #[cfg(feature = "db")]
        $crate::typed_string!($name);

        #[cfg(feature = "server")]
        impl ::core::convert::From<&$crate::$key_ty> for $name {
            fn from(key: &$crate::$key_ty) -> Self {
                Self($crate::keys::sha256_hex(
                    <$crate::$key_ty as ::core::convert::AsRef<str>>::as_ref(key).as_bytes(),
                ))
            }
        }

        impl ::core::str::FromStr for $name {
            type Err = $crate::ValidError;

            fn from_str(hash: &str) -> ::core::result::Result<Self, Self::Err> {
                if $crate::keys::is_valid_sha256_hex(hash) {
                    ::core::result::Result::Ok(Self(hash.to_owned()))
                } else {
                    ::core::result::Result::Err($crate::ValidError::$err(hash.to_owned()))
                }
            }
        }

        impl ::core::convert::AsRef<str> for $name {
            fn as_ref(&self) -> &str {
                &self.0
            }
        }
    };
}

/// Emit the standard `mod tests` block for a hash type defined via
/// [`api_key_hash_impl!`] over the [`api_key_impl!`] key type `$key_ty`.
macro_rules! api_key_hash_tests {
    ($name:ident, $key_ty:ident $(,)?) => {
        #[cfg(test)]
        mod tests {
            use hegel::{TestCase, generators as gs};
            use pretty_assertions::assert_eq;

            use super::*;

            fn hex() -> impl gs::PrintableGenerator<String> {
                gs::text()
                    .alphabet($crate::keys::tests::HEX)
                    .min_size($crate::keys::SHA256_HEX_LEN)
                    .max_size($crate::keys::SHA256_HEX_LEN)
            }

            #[hegel::test]
            #[hegel::explicit_test_case(hex = "0123456789abcdef".repeat(4))]
            #[hegel::explicit_test_case(hex = "0123456789ABCDEF".repeat(4))]
            fn property_accepts_64_hex_digits(tc: TestCase) {
                let hex = tc.draw(hex());
                let hash: $name = hex.parse().unwrap();
                assert_eq!(hash.as_ref(), hex);
                assert_eq!(hash.to_string(), hex);
            }

            #[hegel::test]
            #[hegel::explicit_test_case(hex = "a".repeat(64), broken = String::new())]
            #[hegel::explicit_test_case(hex = "a".repeat(64), broken = "a".repeat(63))]
            #[hegel::explicit_test_case(hex = "a".repeat(64), broken = "a".repeat(65))]
            #[hegel::explicit_test_case(hex = "a".repeat(64), broken = "g".repeat(64))]
            fn property_rejects_anything_else(tc: TestCase) {
                let hex = tc.draw(hex());
                let broken = tc.draw($crate::keys::tests::broken(hex, $crate::keys::tests::HEX));
                broken.parse::<$name>().unwrap_err();
            }

            #[cfg(feature = "server")]
            #[hegel::test]
            fn property_hashes_each_key_to_its_own_digest(tc: TestCase) {
                let draw_key = || {
                    let body = tc.draw(
                        gs::text()
                            .alphabet($crate::keys::tests::ALPHANUMERIC)
                            .min_size($crate::keys::KEY_RANDOM_LEN)
                            .max_size($crate::keys::KEY_RANDOM_LEN),
                    );
                    format!("{}{body}", $crate::$key_ty::PREFIX)
                        .parse::<$crate::$key_ty>()
                        .unwrap()
                };
                let (key, other) = (draw_key(), draw_key());
                tc.assume(key != other);

                let hash = $name::from(&key);
                hash.as_ref().parse::<$name>().unwrap();
                assert_eq!(hash, $name::from(&key));
                assert_ne!(hash, $name::from(&other));
            }
        }
    };
}

pub(crate) use api_key_hash_impl;
pub(crate) use api_key_hash_tests;
pub(crate) use api_key_impl;
pub(crate) use api_key_tests;

#[cfg(test)]
pub(crate) mod tests {
    use hegel::{Generator as _, TestCase, generators as gs};

    pub(crate) const ALPHANUMERIC: &str =
        "0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
    pub(crate) const HEX: &str = "0123456789ABCDEFabcdef";

    /// `valid` broken one way: cut short, grown by characters from `alphabet`,
    /// or with one character swapped for a different one from outside `alphabet`.
    #[hegel::composite]
    pub(crate) fn broken(tc: &TestCase, valid: String, alphabet: &'static str) -> String {
        let mut chars = valid.chars().collect::<Vec<_>>();
        match tc.draw_named("way", gs::integers::<u8>().max_value(2)) {
            0 => {
                let len = tc.draw_named("len", gs::integers().max_value(chars.len() - 1));
                chars.truncate(len);
            },
            1 => chars.extend(
                tc.draw_named("extra", gs::text().alphabet(alphabet).min_size(1))
                    .chars(),
            ),
            _ => {
                let at = tc.draw_named("at", gs::integers().max_value(chars.len() - 1));
                let replaced = chars[at];
                let character = tc.draw_named(
                    "character",
                    gs::characters().filter(move |character| {
                        *character != replaced && !alphabet.contains(*character)
                    }),
                );
                chars[at] = character;
            },
        }
        chars.into_iter().collect()
    }

    pub(crate) fn assert_never_quoted(err: &crate::ValidError, secret: &str) {
        for printed in [err.to_string(), format!("{err:?}")] {
            for part in secret.as_bytes().windows(6) {
                if let Ok(part) = std::str::from_utf8(part) {
                    assert!(!printed.contains(part), "{printed} quotes {part}");
                }
            }
        }
    }
}
