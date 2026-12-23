use derive_more::Display;

#[derive(Display, Clone, Eq, PartialEq, Hash)]
#[cfg_attr(
    feature = "db",
    derive(diesel::FromSqlRow, diesel::AsExpression),
    diesel(sql_type = diesel::sql_types::Text)
)]
pub struct UserKeyHash(String);

crate::keys::api_key_hash_impl!(UserKeyHash, UserKey, error = UserKeyHash);

// Every hash type expands the same macro, so its tests run on this one.
#[cfg(test)]
mod tests {
    use hegel::{TestCase, generators as gs};
    use pretty_assertions::assert_eq;

    use super::UserKeyHash;
    use crate::keys::{
        SHA256_HEX_LEN,
        tests::{HEX, broken},
    };
    #[cfg(feature = "server")]
    use crate::{
        UserKey,
        keys::{KEY_RANDOM_LEN, tests::ALPHANUMERIC},
    };

    fn hex() -> impl gs::PrintableGenerator<String> {
        gs::text()
            .alphabet(HEX)
            .min_size(SHA256_HEX_LEN)
            .max_size(SHA256_HEX_LEN)
    }

    #[hegel::test]
    #[hegel::explicit_test_case(hex = "0123456789abcdef".repeat(4))]
    #[hegel::explicit_test_case(hex = "0123456789ABCDEF".repeat(4))]
    fn property_accepts_64_hex_digits(tc: TestCase) {
        let hex = tc.draw(hex());
        let hash: UserKeyHash = hex.parse().unwrap();
        assert_eq!(hash.as_ref(), hex);
        assert_eq!(hash.to_string(), hex);
        assert_eq!(format!("{hash:?}"), "UserKeyHash(************)");
    }

    #[hegel::test]
    #[hegel::explicit_test_case(hex = "a".repeat(64), broken = String::new())]
    #[hegel::explicit_test_case(hex = "a".repeat(64), broken = "a".repeat(63))]
    #[hegel::explicit_test_case(hex = "a".repeat(64), broken = "a".repeat(65))]
    #[hegel::explicit_test_case(hex = "a".repeat(64), broken = "g".repeat(64))]
    fn property_rejects_anything_else(tc: TestCase) {
        let hex = tc.draw(hex());
        let broken = tc.draw(broken(hex, HEX));
        broken.parse::<UserKeyHash>().unwrap_err();
    }

    #[cfg(feature = "server")]
    #[hegel::test]
    fn property_hashes_each_key_to_its_own_digest(tc: TestCase) {
        let draw_key = || {
            let body = tc.draw(
                gs::text()
                    .alphabet(ALPHANUMERIC)
                    .min_size(KEY_RANDOM_LEN)
                    .max_size(KEY_RANDOM_LEN),
            );
            format!("{}{body}", UserKey::PREFIX)
                .parse::<UserKey>()
                .unwrap()
        };
        let (key, other) = (draw_key(), draw_key());
        tc.assume(key != other);

        let hash = UserKeyHash::from(&key);
        hash.as_ref().parse::<UserKeyHash>().unwrap();
        assert_eq!(hash, UserKeyHash::from(&key));
        assert_ne!(hash, UserKeyHash::from(&other));
    }
}
