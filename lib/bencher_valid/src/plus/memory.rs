use derive_more::Display;
#[cfg(feature = "schema")]
use schemars::JsonSchema;
use std::fmt;

use serde::{
    Deserialize, Deserializer, Serialize,
    de::{self, Visitor},
};

use crate::ValidError;

const MIN_MEMORY: u64 = 1;
const MAX_MEMORY: u64 = i64::MAX as u64;

#[derive(Debug, Display, Clone, Copy, Eq, PartialEq, Hash, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[cfg_attr(feature = "db", derive(diesel::FromSqlRow, diesel::AsExpression))]
#[cfg_attr(feature = "db", diesel(sql_type = diesel::sql_types::BigInt))]
pub struct Memory(u64);

impl Memory {
    pub const MIN: Self = Self(MIN_MEMORY);
    pub const MAX: Self = Self(MAX_MEMORY);

    /// Convert bytes to mebibytes (MiB), rounding up.
    ///
    /// Returns `u64` since consumers like `create_ext4_with_size` expect `u64`.
    /// For Firecracker's `u32` fields, callers cast at the boundary.
    #[must_use]
    pub const fn to_mib(self) -> u64 {
        let bytes = self.0;
        if bytes == 0 {
            return 0;
        }
        bytes.div_ceil(1024 * 1024)
    }

    /// Create from a value in mebibytes (MiB).
    ///
    /// Returns `None` if the resulting byte value is outside the valid range.
    pub const fn from_mib(mib: u64) -> Option<Self> {
        let bytes = mib.saturating_mul(1024 * 1024);
        if is_valid_memory(bytes) {
            Some(Self(bytes))
        } else {
            None
        }
    }
}

impl TryFrom<u64> for Memory {
    type Error = ValidError;

    fn try_from(memory: u64) -> Result<Self, Self::Error> {
        is_valid_memory(memory)
            .then_some(Self(memory))
            .ok_or(ValidError::Memory(memory))
    }
}

impl From<Memory> for u64 {
    fn from(memory: Memory) -> Self {
        memory.0
    }
}

impl<'de> Deserialize<'de> for Memory {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        deserializer.deserialize_u64(MemoryVisitor)
    }
}

struct MemoryVisitor;

impl Visitor<'_> for MemoryVisitor {
    type Value = Memory;

    fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
        formatter.write_str("a nonzero memory size in bytes")
    }

    fn visit_u32<E>(self, v: u32) -> Result<Self::Value, E>
    where
        E: de::Error,
    {
        self.visit_u64(u64::from(v))
    }

    fn visit_u64<E>(self, v: u64) -> Result<Self::Value, E>
    where
        E: de::Error,
    {
        v.try_into().map_err(E::custom)
    }
}

#[cfg(feature = "db")]
mod db {
    use super::Memory;

    impl<DB> diesel::serialize::ToSql<diesel::sql_types::BigInt, DB> for Memory
    where
        DB: diesel::backend::Backend,
        for<'a> i64: diesel::serialize::ToSql<diesel::sql_types::BigInt, DB>
            + Into<<DB::BindCollector<'a> as diesel::query_builder::BindCollector<'a, DB>>::Buffer>,
    {
        fn to_sql<'b>(
            &'b self,
            out: &mut diesel::serialize::Output<'b, '_, DB>,
        ) -> diesel::serialize::Result {
            #[expect(
                clippy::cast_possible_wrap,
                reason = "validated max is i64::MAX, cast is safe"
            )]
            let val = self.0 as i64;
            out.set_value(val);
            Ok(diesel::serialize::IsNull::No)
        }
    }

    impl<DB> diesel::deserialize::FromSql<diesel::sql_types::BigInt, DB> for Memory
    where
        DB: diesel::backend::Backend,
        i64: diesel::deserialize::FromSql<diesel::sql_types::BigInt, DB>,
    {
        fn from_sql(bytes: DB::RawValue<'_>) -> diesel::deserialize::Result<Self> {
            #[expect(
                clippy::cast_sign_loss,
                reason = "memory stored as i64 but CHECK constraint ensures > 0"
            )]
            let memory = i64::from_sql(bytes)? as u64;
            memory.try_into().map_err(Into::into)
        }
    }
}

pub const fn is_valid_memory(memory: u64) -> bool {
    memory >= MIN_MEMORY && memory <= MAX_MEMORY
}

#[cfg(test)]
mod tests {
    use hegel::{TestCase, generators as gs};
    use pretty_assertions::assert_eq;

    use super::Memory;

    /// The largest size the database can hold, a signed 64 bit integer.
    const MAX_BYTES: u64 = i64::MAX.unsigned_abs();
    /// The largest whole number of MiB at most [`MAX_BYTES`].
    const MAX_MIB: u64 = MAX_BYTES >> 20;
    const MIB: u128 = 1 << 20;

    #[hegel::test]
    #[hegel::explicit_test_case(bytes = 0u64)]
    #[hegel::explicit_test_case(bytes = 1u64)]
    #[hegel::explicit_test_case(bytes = MAX_BYTES)]
    #[hegel::explicit_test_case(bytes = MAX_BYTES + 1)]
    #[hegel::explicit_test_case(bytes = u64::MAX)]
    fn property_valid_from_one_byte_to_i64_max(tc: TestCase) {
        let bytes = tc.draw(gs::integers::<u64>());
        let valid = (1..=MAX_BYTES).contains(&bytes);
        assert_eq!(Memory::try_from(bytes).is_ok(), valid, "{bytes}");
        let parsed = serde_json::from_str::<Memory>(&bytes.to_string());
        assert_eq!(parsed.is_ok(), valid, "{bytes}");
        if let Ok(size) = parsed {
            assert_eq!(u64::from(size), bytes);
            assert_eq!(serde_json::to_string(&size).unwrap(), bytes.to_string());
        }
    }

    #[hegel::test]
    #[hegel::explicit_test_case(bytes = 1u64)]
    #[hegel::explicit_test_case(bytes = 512u64 << 20)]
    #[hegel::explicit_test_case(bytes = (512u64 << 20) + 1)]
    #[hegel::explicit_test_case(bytes = MAX_BYTES)]
    fn property_to_mib_rounds_up(tc: TestCase) {
        let bytes = tc.draw(gs::integers::<u64>().min_value(1).max_value(MAX_BYTES));
        let mib = u128::from(Memory::try_from(bytes).unwrap().to_mib());
        let bytes = u128::from(bytes);
        assert!(mib * MIB >= bytes, "{bytes} rounds down to {mib} MiB");
        assert!(
            mib > 0 && (mib - 1) * MIB < bytes,
            "{bytes} rounds past {mib} MiB"
        );
    }

    #[hegel::test]
    #[hegel::explicit_test_case(mib = 0u64)]
    #[hegel::explicit_test_case(mib = 2048u64)]
    #[hegel::explicit_test_case(mib = MAX_MIB)]
    #[hegel::explicit_test_case(mib = MAX_MIB + 1)]
    #[hegel::explicit_test_case(mib = u64::MAX)]
    fn property_from_mib_inverts_to_mib(tc: TestCase) {
        let mib = tc.draw(gs::integers::<u64>());
        let size = Memory::from_mib(mib);
        assert_eq!(size.is_some(), (1..=MAX_MIB).contains(&mib), "{mib} MiB");
        if let Some(size) = size {
            assert_eq!(u128::from(u64::from(size)), u128::from(mib) * MIB);
            assert_eq!(size.to_mib(), mib);
        }
    }
}
