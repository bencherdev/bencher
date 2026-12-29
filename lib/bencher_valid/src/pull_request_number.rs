use derive_more::Display;
#[cfg(feature = "schema")]
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::ValidError;

/// The database stores a number as a signed 64-bit integer.
const MAX_PULL_REQUEST_NUMBER: u64 = i64::MAX as u64;

/// The number of a GitHub pull request or of a GitLab merge request.
#[derive(Debug, Display, Clone, Copy, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[cfg_attr(feature = "db", derive(diesel::FromSqlRow, diesel::AsExpression))]
#[cfg_attr(feature = "db", diesel(sql_type = diesel::sql_types::BigInt))]
#[serde(try_from = "u64")]
pub struct PullRequestNumber(u64);

impl TryFrom<u64> for PullRequestNumber {
    type Error = ValidError;

    fn try_from(number: u64) -> Result<Self, Self::Error> {
        is_valid_pull_request_number(number)
            .then_some(Self(number))
            .ok_or(ValidError::PullRequestNumber(number))
    }
}

impl From<PullRequestNumber> for u64 {
    fn from(number: PullRequestNumber) -> Self {
        number.0
    }
}

#[cfg(feature = "db")]
impl<DB> diesel::serialize::ToSql<diesel::sql_types::BigInt, DB> for PullRequestNumber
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

#[cfg(feature = "db")]
impl<DB> diesel::deserialize::FromSql<diesel::sql_types::BigInt, DB> for PullRequestNumber
where
    DB: diesel::backend::Backend,
    i64: diesel::deserialize::FromSql<diesel::sql_types::BigInt, DB>,
{
    fn from_sql(bytes: DB::RawValue<'_>) -> diesel::deserialize::Result<Self> {
        Ok(u64::try_from(i64::from_sql(bytes)?)?.try_into()?)
    }
}

fn is_valid_pull_request_number(number: u64) -> bool {
    (1..=MAX_PULL_REQUEST_NUMBER).contains(&number)
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::PullRequestNumber;

    // Kills a number that the database cannot store, or a 0, which numbers no pull request, taken
    // from Rust or from JSON, and a bound that refuses the first or the last number.
    #[test]
    fn a_number_is_positive_and_fits_the_database() {
        const MAX: u64 = i64::MAX as u64;
        for number in [1, 1842, MAX] {
            let parsed: PullRequestNumber = serde_json::from_str(&number.to_string()).unwrap();
            assert_eq!(u64::from(parsed), number);
        }
        for number in [0, MAX + 1, u64::MAX] {
            PullRequestNumber::try_from(number).unwrap_err();
            serde_json::from_str::<PullRequestNumber>(&number.to_string()).unwrap_err();
        }
    }
}
