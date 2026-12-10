use derive_more::Display;
#[cfg(feature = "schema")]
use schemars::JsonSchema;
use std::str::FromStr;
#[cfg(feature = "wasm")]
use wasm_bindgen::prelude::wasm_bindgen;

use serde::{Deserialize, Serialize};

use crate::{MAX_LEN, ValidError, is_valid_len};

pub const BASE_36: &str = "0123456789abcdefghijklmnopqrstuvwxyz";

#[typeshare::typeshare]
#[derive(Debug, Display, Clone, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(try_from = "String")]
#[cfg_attr(feature = "db", derive(diesel::FromSqlRow, diesel::AsExpression))]
#[cfg_attr(feature = "db", diesel(sql_type = diesel::sql_types::Text))]
pub struct Slug(String);

#[cfg(feature = "db")]
crate::typed_string!(Slug);

impl From<uuid::Uuid> for Slug {
    fn from(uuid: uuid::Uuid) -> Self {
        Self(uuid.to_string())
    }
}

impl TryFrom<String> for Slug {
    type Error = ValidError;

    fn try_from(slug: String) -> Result<Self, Self::Error> {
        if is_valid_slug(&slug) {
            Ok(Self(slug))
        } else {
            Err(ValidError::Slug(slug))
        }
    }
}

impl FromStr for Slug {
    type Err = ValidError;

    fn from_str(slug: &str) -> Result<Self, Self::Err> {
        Self::try_from(slug.to_owned())
    }
}

impl AsRef<str> for Slug {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl From<Slug> for String {
    fn from(slug: Slug) -> Self {
        slug.0
    }
}

#[cfg_attr(feature = "wasm", wasm_bindgen)]
pub fn is_valid_slug(slug: &str) -> bool {
    is_valid_len(slug) && slug == slug::slugify(slug)
}

#[cfg_attr(feature = "wasm", wasm_bindgen)]
#[cfg_attr(
    not(feature = "wasm"),
    expect(dead_code, reason = "exported only for wasm")
)]
pub fn new_slug(slug: &str) -> Option<String> {
    Slug::new(slug).map(Into::into)
}

/// The slug the API makes for a new resource named `name` when that slug is free.
#[cfg(feature = "wasm")]
#[wasm_bindgen]
pub fn name_slug(name: &str) -> String {
    Slug::for_name(name).into()
}

impl Slug {
    pub const MAX_LEN: usize = MAX_LEN;

    #[cfg(any(feature = "server", feature = "wasm"))]
    const SUFFIX_LEN: usize = 8;
    #[cfg(feature = "server")]
    const RANDOM_ATTEMPTS: usize = 8;

    pub fn new<S>(input: S) -> Option<Self>
    where
        S: AsRef<str>,
    {
        let new_slug = slug::slugify(&input);
        if new_slug.len() > Self::MAX_LEN {
            Some(Self(slug::slugify(
                new_slug.chars().take(Self::MAX_LEN).collect::<String>(),
            )))
        } else if new_slug.is_empty() {
            None
        } else {
            Some(Self(new_slug))
        }
    }

    /// The plain slug if free, else one ending in a hash of `name`, else in random characters.
    #[cfg(feature = "server")]
    pub fn new_unique<N, F>(name: N, slug: Option<Self>, mut exists: F) -> Self
    where
        N: AsRef<str>,
        F: FnMut(&str) -> bool,
    {
        let name = name.as_ref();
        let base = slug.map_or_else(|| slug::slugify(name), String::from);
        if Self::is_plain(&base) && !exists(&base) {
            return Self(base);
        }
        let hash = Self::with_suffix(&base, &Self::hash_suffix(name));
        if !exists(hash.as_ref()) {
            return hash;
        }
        let mut random = hash;
        for _ in 0..Self::RANDOM_ATTEMPTS {
            random = Self::with_suffix(&base, &Self::base36_suffix(rand::random()));
            if !exists(random.as_ref()) {
                break;
            }
        }
        random
    }

    /// The slug `Self::new_unique` makes for `name` when that slug is free.
    #[cfg(any(feature = "server", feature = "wasm"))]
    pub fn for_name<N>(name: N) -> Self
    where
        N: AsRef<str>,
    {
        let name = name.as_ref();
        let base = slug::slugify(name);
        if Self::is_plain(&base) {
            Self(base)
        } else {
            Self::with_suffix(&base, &Self::hash_suffix(name))
        }
    }

    /// A base too long for a plain slug always ends in a hash, whichever long name came first.
    #[cfg(any(feature = "server", feature = "wasm"))]
    fn is_plain(base: &str) -> bool {
        !base.is_empty() && base.len() <= Self::MAX_LEN
    }

    #[cfg(any(feature = "server", feature = "wasm"))]
    fn with_suffix(base: &str, suffix: &str) -> Self {
        let prefix = slug::slugify(
            base.chars()
                .take(Self::MAX_LEN - 1 - Self::SUFFIX_LEN)
                .collect::<String>(),
        );
        if prefix.is_empty() {
            Self(suffix.to_owned())
        } else {
            Self(format!("{prefix}-{suffix}"))
        }
    }

    #[cfg(any(feature = "server", feature = "wasm"))]
    fn hash_suffix(name: &str) -> String {
        use sha2::Digest as _;
        let hash = sha2::Sha256::digest(name.as_bytes());
        let num = hash
            .iter()
            .take(8)
            .fold(0, |num, byte| (num << 8) | u64::from(*byte));
        Self::base36_suffix(num)
    }

    #[cfg(any(feature = "server", feature = "wasm"))]
    fn base36_suffix(mut num: u64) -> String {
        const RADIX: u32 = 36;
        let mut suffix = String::with_capacity(Self::SUFFIX_LEN);
        for _ in 0..Self::SUFFIX_LEN {
            let digit = num % u64::from(RADIX);
            if let Some(c) = u32::try_from(digit)
                .ok()
                .and_then(|digit| char::from_digit(digit, RADIX))
            {
                suffix.push(c);
            }
            num /= u64::from(RADIX);
        }
        suffix
    }
}

#[cfg(test)]
mod tests {
    use hegel::{TestCase, generators as gs};
    use pretty_assertions::assert_eq;

    use crate::tests::{LEN_64_STR, LEN_65_STR};

    use super::{Slug, is_valid_slug};

    /// A 96 byte benchmark name that once reached the slug validator.
    const REGRESSION_96: &str = "client-submit-serialize-deserialize-handle-client-submit-serialize-deserialize-handle-1996529012";

    /// The slug grammar: `[a-z0-9]+(-[a-z0-9]+)*`, at most [`Slug::MAX_LEN`] bytes.
    fn is_slug_grammar(slug: &str) -> bool {
        slug.len() <= Slug::MAX_LEN
            && slug.split('-').all(|part| {
                !part.is_empty()
                    && part
                        .bytes()
                        .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
            })
    }

    /// Slugs, long slugs, near misses, and any text at all.
    fn candidate() -> impl gs::PrintableGenerator<String> {
        hegel::one_of!(
            gs::from_regex("[a-z0-9]+(-[a-z0-9]+)*"),
            gs::from_regex("[a-z0-9]{1,8}(-[a-z0-9]{1,8}){6,9}"),
            gs::from_regex("[a-z0-9]{31}-[a-z0-9]{32,33}"),
            gs::text().alphabet("az09-A _.\u{e9}"),
            gs::text(),
        )
    }

    #[hegel::test]
    #[hegel::explicit_test_case(slug = "a-valid-slug".to_owned())]
    #[hegel::explicit_test_case(slug = "2nd-valid-slug".to_owned())]
    #[hegel::explicit_test_case(slug = LEN_64_STR.to_owned())]
    #[hegel::explicit_test_case(slug = "".to_owned())]
    #[hegel::explicit_test_case(slug = " a-valid-slug".to_owned())]
    #[hegel::explicit_test_case(slug = "a- valid-slug".to_owned())]
    #[hegel::explicit_test_case(slug = "a-valid-slug ".to_owned())]
    #[hegel::explicit_test_case(slug = " a-valid-slug ".to_owned())]
    #[hegel::explicit_test_case(slug = "-a-valid-slug".to_owned())]
    #[hegel::explicit_test_case(slug = "a-valid-slug-".to_owned())]
    #[hegel::explicit_test_case(slug = "-a-valid-slug-".to_owned())]
    #[hegel::explicit_test_case(slug = "a--valid-slug".to_owned())]
    #[hegel::explicit_test_case(slug = "a-Valid-slug".to_owned())]
    #[hegel::explicit_test_case(slug = LEN_65_STR.to_owned())]
    #[hegel::explicit_test_case(slug = REGRESSION_96.to_owned())]
    #[hegel::explicit_test_case(slug = "...".to_owned())]
    fn property_accepts_exactly_the_slug_grammar(tc: TestCase) {
        let slug = tc.draw(candidate());
        let valid = is_slug_grammar(&slug);
        assert_eq!(is_valid_slug(&slug), valid, "{slug}");
        assert_eq!(slug.parse::<Slug>().is_ok(), valid, "{slug}");

        let json = serde_json::to_string(&slug).unwrap();
        let parsed = serde_json::from_str::<Slug>(&json);
        assert_eq!(parsed.is_ok(), valid, "{slug}");
        if let Ok(parsed) = parsed {
            assert_eq!(parsed.as_ref(), slug);
            assert_eq!(serde_json::to_string(&parsed).unwrap(), json);
        }
    }

    #[hegel::test]
    fn property_new_makes_a_valid_slug(tc: TestCase) {
        let name = tc.draw(gs::text());
        if let Some(slug) = Slug::new(&name) {
            assert!(is_slug_grammar(slug.as_ref()), "{name} makes {slug}");
        } else {
            assert!(
                !name.chars().any(|c| c.is_ascii_alphanumeric()),
                "{name} makes no slug"
            );
        }
    }

    #[test]
    fn benchmark_name_issue_610() {
        assert!(Slug::new("...").is_none());
    }

    #[cfg(feature = "server")]
    #[test]
    fn new_unique_plain_when_free() {
        assert_eq!(new_unique("Bench One", None, &[]).as_ref(), "bench-one");
    }

    #[cfg(feature = "server")]
    #[test]
    fn new_unique_hash_when_plain_taken() {
        let hash = new_unique("Bench One", None, &["bench-one"]);
        assert_eq!(hash.as_ref(), "bench-one-6ndolscw");
        assert_eq!(hash, new_unique("Bench One", None, &["bench-one"]));
    }

    #[cfg(feature = "server")]
    #[test]
    fn new_unique_hash_is_of_the_name_as_given() {
        assert_ne!(
            new_unique("Bench One", None, &["bench-one"]),
            new_unique("bench-one", None, &["bench-one"])
        );
    }

    #[cfg(feature = "server")]
    #[test]
    fn new_unique_random_when_hash_taken() {
        let hash = new_unique("Bench One", None, &["bench-one"]);
        let random = new_unique("Bench One", None, &["bench-one", hash.as_ref()]);
        assert_suffixed(&random, "bench-one-");
        assert_ne!(random, hash);
    }

    #[cfg(feature = "server")]
    #[test]
    fn new_unique_retries_a_taken_random() {
        let mut checked = Vec::new();
        let slug = Slug::new_unique("Bench One", None, |slug| {
            checked.push(slug.to_owned());
            checked.len() < 4
        });
        assert_eq!(checked.len(), 4);
        assert_eq!(checked.last().map(String::as_str), Some(slug.as_ref()));
        assert_suffixed(&slug, "bench-one-");
    }

    #[cfg(feature = "server")]
    #[test]
    fn new_unique_when_every_candidate_is_taken() {
        let mut checks = 0;
        let slug = Slug::new_unique("Bench One", None, |_| {
            checks += 1;
            true
        });
        assert_eq!(checks, 1 + 1 + 8);
        assert_suffixed(&slug, "bench-one-");
    }

    #[cfg(feature = "server")]
    #[test]
    fn new_unique_random_retries_draw_distinct_values() {
        let mut checked = Vec::new();
        Slug::new_unique("Bench One", None, |slug| {
            checked.push(slug.to_owned());
            true
        });
        let randoms: std::collections::HashSet<&String> = checked.iter().skip(2).collect();
        assert_eq!(randoms.len(), 8, "{checked:?}");
    }

    #[cfg(feature = "server")]
    #[test]
    fn new_unique_random_draws_are_spread() {
        let draws: std::collections::HashSet<Slug> = std::iter::repeat_with(|| {
            new_unique("Bench One", None, &["bench-one", "bench-one-6ndolscw"])
        })
        .take(2000)
        .collect();
        assert_eq!(draws.len(), 2000);
    }

    #[cfg(feature = "server")]
    #[test]
    fn for_name_is_new_unique_when_free() {
        let long_non_ascii = "基准测试".repeat(5);
        assert!(slug::slugify(&long_non_ascii).len() > Slug::MAX_LEN);
        for name in ["Bench One", LONG_NAME, long_non_ascii.as_str(), "..."] {
            assert_eq!(
                Slug::for_name(name),
                Slug::new_unique(name, None, |_| false),
                "{name}"
            );
        }
    }

    #[cfg(any(feature = "server", feature = "wasm"))]
    #[test]
    fn for_name_hashes_past_max_len() {
        let max = "a".repeat(Slug::MAX_LEN);
        assert_eq!(Slug::for_name(&max).as_ref(), max);
        assert_eq!(
            Slug::for_name("a".repeat(Slug::MAX_LEN + 1)).as_ref(),
            format!("{}-puaf6stm", "a".repeat(55))
        );
    }

    #[cfg(any(feature = "server", feature = "wasm"))]
    #[test]
    fn for_name_hashes_a_name_with_no_slug() {
        assert_eq!(Slug::for_name("!!!").as_ref(), "v9pa6j4m");
    }

    #[cfg(feature = "server")]
    #[test]
    fn new_unique_always_hashes_a_long_name() {
        let plain = Slug::new(LONG_NAME).unwrap();
        let hash = new_unique(LONG_NAME, None, &[]);
        assert_ne!(hash, plain);
        assert_suffixed(&hash, &format!("{}-", prefix_55(plain.as_ref())));
        assert_eq!(hash, new_unique(LONG_NAME, None, &[]));

        let other_name = LONG_NAME.replace("0001", "0002");
        assert_eq!(Slug::new(&other_name).as_ref(), Some(&plain));
        assert_ne!(new_unique(&other_name, None, &[]), hash);
    }

    #[cfg(feature = "server")]
    #[test]
    fn new_unique_hashes_past_max_len() {
        let max = "a".repeat(Slug::MAX_LEN);
        assert_eq!(new_unique(&max, None, &[]).as_ref(), max);

        let over = "a".repeat(Slug::MAX_LEN + 1);
        let slug = new_unique(&over, None, &[]);
        assert_eq!(slug.as_ref().len(), Slug::MAX_LEN);
        assert_suffixed(&slug, &format!("{}-", "a".repeat(55)));
    }

    #[cfg(feature = "server")]
    #[test]
    fn new_unique_prefix_drops_a_trailing_dash() {
        let name = format!("{} {}", "a".repeat(54), "b".repeat(20));
        let slug = new_unique(&name, None, &[]);
        assert_suffixed(&slug, &format!("{}-", "a".repeat(54)));
    }

    #[cfg(feature = "server")]
    #[test]
    fn new_unique_explicit_slug() {
        assert_eq!(
            new_unique(LONG_NAME, Some("custom"), &[]).as_ref(),
            "custom"
        );

        let hash = new_unique("Bench One", Some("custom"), &["custom"]);
        assert_suffixed(&hash, "custom-");
        assert_ne!(hash, new_unique("Bench Two", Some("custom"), &["custom"]));

        let long = new_unique("Bench One", Some(LEN_64_STR), &[LEN_64_STR]);
        assert_suffixed(&long, &format!("{}-", prefix_55(LEN_64_STR)));
    }

    #[cfg(feature = "server")]
    #[test]
    fn new_unique_empty_slug() {
        let hash = new_unique("...", None, &[]);
        assert_suffixed(&hash, "");
        assert_eq!(hash, new_unique("...", None, &[]));
        assert_ne!(hash, new_unique("!!!", None, &[]));

        let random = new_unique("...", None, &[hash.as_ref()]);
        assert_suffixed(&random, "");
        assert_ne!(random, hash);
    }

    #[cfg(feature = "server")]
    const LONG_NAME: &str =
        "my_crate::module_000::submodule::another_level::nested_group::bench_fn_name_0001";

    #[cfg(feature = "server")]
    fn new_unique(name: &str, slug: Option<&str>, taken: &[&str]) -> Slug {
        let slug = slug.map(|slug| slug.parse().unwrap());
        Slug::new_unique(name, slug, |slug| taken.contains(&slug))
    }

    #[cfg(feature = "server")]
    fn assert_suffixed(slug: &Slug, prefix: &str) {
        let slug = slug.as_ref();
        assert!(is_valid_slug(slug), "{slug}");
        let suffix = slug.strip_prefix(prefix).unwrap();
        assert_eq!(suffix.len(), 8, "{slug}");
        assert!(
            suffix
                .bytes()
                .all(|b| b.is_ascii_digit() || b.is_ascii_lowercase()),
            "{slug}"
        );
    }

    #[cfg(feature = "server")]
    fn prefix_55(slug: &str) -> String {
        slug.chars().take(55).collect()
    }
}
