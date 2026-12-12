use derive_more::Display;
#[cfg(feature = "schema")]
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::str::FromStr;

use crate::ValidError;

const MAX_HOUR: u8 = 23;

/// An hour of the day, from 0 to 23.
#[typeshare::typeshare]
#[derive(Debug, Display, Clone, Copy, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(try_from = "u8")]
#[cfg_attr(feature = "db", derive(diesel::FromSqlRow, diesel::AsExpression))]
#[cfg_attr(feature = "db", diesel(sql_type = diesel::sql_types::Integer))]
pub struct Hour(u8);

impl TryFrom<u8> for Hour {
    type Error = ValidError;

    fn try_from(hour: u8) -> Result<Self, Self::Error> {
        (hour <= MAX_HOUR)
            .then_some(Self(hour))
            .ok_or(ValidError::Hour(hour))
    }
}

#[cfg(feature = "server")]
impl Hour {
    /// The hour a 24 hour clock shows.
    pub(crate) fn of_clock(hour: i8) -> Self {
        Self(hour.unsigned_abs().min(MAX_HOUR))
    }
}

impl From<Hour> for u8 {
    fn from(hour: Hour) -> Self {
        hour.0
    }
}

impl FromStr for Hour {
    type Err = ValidError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::try_from(u8::from_str(s).map_err(ValidError::HourStr)?)
    }
}

#[cfg(feature = "db")]
mod db {
    use super::Hour;

    impl<DB> diesel::serialize::ToSql<diesel::sql_types::Integer, DB> for Hour
    where
        DB: diesel::backend::Backend,
        for<'a> i32: diesel::serialize::ToSql<diesel::sql_types::Integer, DB>
            + Into<<DB::BindCollector<'a> as diesel::query_builder::BindCollector<'a, DB>>::Buffer>,
    {
        fn to_sql<'b>(
            &'b self,
            out: &mut diesel::serialize::Output<'b, '_, DB>,
        ) -> diesel::serialize::Result {
            out.set_value(i32::from(self.0));
            Ok(diesel::serialize::IsNull::No)
        }
    }

    impl<DB> diesel::deserialize::FromSql<diesel::sql_types::Integer, DB> for Hour
    where
        DB: diesel::backend::Backend,
        i32: diesel::deserialize::FromSql<diesel::sql_types::Integer, DB>,
    {
        fn from_sql(bytes: DB::RawValue<'_>) -> diesel::deserialize::Result<Self> {
            u8::try_from(i32::from_sql(bytes)?)?
                .try_into()
                .map_err(Into::into)
        }
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::Hour;

    #[test]
    fn hour_is_of_the_day() {
        for hour in [0, 1, 12, 23] {
            assert_eq!(u8::from(Hour::try_from(hour).unwrap()), hour);
        }
        for hour in [24, 25, u8::MAX] {
            Hour::try_from(hour).unwrap_err();
        }
        for json in ["24", "-1", "1.5", "\"7\""] {
            serde_json::from_str::<Hour>(json).unwrap_err();
        }
        assert_eq!(serde_json::from_str::<Hour>("7").unwrap(), Hour(7));
    }
}
