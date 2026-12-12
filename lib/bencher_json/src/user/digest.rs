#[cfg(feature = "schema")]
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// How often a user gets the alert digest: the email that lists their new alerts.
#[typeshare::typeshare]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[cfg_attr(feature = "db", derive(diesel::FromSqlRow, diesel::AsExpression))]
#[cfg_attr(feature = "db", diesel(sql_type = diesel::sql_types::Integer))]
#[serde(rename_all = "snake_case")]
#[repr(i32)]
pub enum AlertDigest {
    /// Each day at the user's digest hour.
    #[default]
    Daily = DAILY_INT,
    Never = NEVER_INT,
}

const DAILY_INT: i32 = 0;
const NEVER_INT: i32 = 1;

#[cfg(feature = "db")]
mod alert_digest {
    use super::{AlertDigest, DAILY_INT, NEVER_INT};

    #[derive(Debug, thiserror::Error)]
    pub enum AlertDigestError {
        #[error("Invalid alert digest value: {0}")]
        Invalid(i32),
    }

    impl<DB> diesel::serialize::ToSql<diesel::sql_types::Integer, DB> for AlertDigest
    where
        DB: diesel::backend::Backend,
        i32: diesel::serialize::ToSql<diesel::sql_types::Integer, DB>,
    {
        fn to_sql<'b>(
            &'b self,
            out: &mut diesel::serialize::Output<'b, '_, DB>,
        ) -> diesel::serialize::Result {
            match self {
                Self::Daily => DAILY_INT.to_sql(out),
                Self::Never => NEVER_INT.to_sql(out),
            }
        }
    }

    impl<DB> diesel::deserialize::FromSql<diesel::sql_types::Integer, DB> for AlertDigest
    where
        DB: diesel::backend::Backend,
        i32: diesel::deserialize::FromSql<diesel::sql_types::Integer, DB>,
    {
        fn from_sql(bytes: DB::RawValue<'_>) -> diesel::deserialize::Result<Self> {
            match i32::from_sql(bytes)? {
                DAILY_INT => Ok(Self::Daily),
                NEVER_INT => Ok(Self::Never),
                value => Err(Box::new(AlertDigestError::Invalid(value))),
            }
        }
    }
}
