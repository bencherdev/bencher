#![cfg(feature = "plus")]

use std::num::NonZeroU32;

#[cfg(feature = "schema")]
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use typeshare::typeshare;

/// The amount of bare metal in a billing period that sends an organization's Leaders a usage alert.
#[typeshare]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(rename_all = "snake_case", tag = "kind", content = "amount")]
pub enum JsonBareMetalAlert {
    /// The price of the plan's current tier of Benchmark Series.
    #[default]
    Tier,
    /// An amount of its own, in cents.
    Amount(BareMetalAmount),
    Never,
}

/// An amount of bare metal, in whole cents above zero.
#[typeshare(serialized_as = "u32")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[cfg_attr(feature = "db", derive(diesel::FromSqlRow, diesel::AsExpression))]
#[cfg_attr(feature = "db", diesel(sql_type = diesel::sql_types::BigInt))]
pub struct BareMetalAmount(NonZeroU32);

impl From<NonZeroU32> for BareMetalAmount {
    fn from(cents: NonZeroU32) -> Self {
        Self(cents)
    }
}

impl From<BareMetalAmount> for NonZeroU32 {
    fn from(amount: BareMetalAmount) -> Self {
        amount.0
    }
}

#[cfg(feature = "db")]
mod db {
    use std::num::NonZeroI64;

    use super::{BareMetalAmount, NonZeroU32};

    impl<DB> diesel::serialize::ToSql<diesel::sql_types::BigInt, DB> for BareMetalAmount
    where
        DB: diesel::backend::Backend,
        for<'a> i64: diesel::serialize::ToSql<diesel::sql_types::BigInt, DB>
            + Into<<DB::BindCollector<'a> as diesel::query_builder::BindCollector<'a, DB>>::Buffer>,
    {
        fn to_sql<'b>(
            &'b self,
            out: &mut diesel::serialize::Output<'b, '_, DB>,
        ) -> diesel::serialize::Result {
            out.set_value(NonZeroI64::from(self.0).get());
            Ok(diesel::serialize::IsNull::No)
        }
    }

    impl<DB> diesel::deserialize::FromSql<diesel::sql_types::BigInt, DB> for BareMetalAmount
    where
        DB: diesel::backend::Backend,
        i64: diesel::deserialize::FromSql<diesel::sql_types::BigInt, DB>,
    {
        fn from_sql(bytes: DB::RawValue<'_>) -> diesel::deserialize::Result<Self> {
            let cents = u32::try_from(i64::from_sql(bytes)?)?;
            Ok(Self(NonZeroU32::try_from(cents)?))
        }
    }
}
