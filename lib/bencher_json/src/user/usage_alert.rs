#[cfg(feature = "schema")]
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// When a user gets usage alerts: the emails that tell an organization's Leaders that its usage
/// nears or passes a price tier or the bare metal amount.
#[typeshare::typeshare]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[cfg_attr(feature = "db", derive(diesel::FromSqlRow, diesel::AsExpression))]
#[cfg_attr(feature = "db", diesel(sql_type = diesel::sql_types::Integer))]
#[serde(rename_all = "snake_case")]
#[repr(i32)]
pub enum UsageAlert {
    /// As soon as usage nears or passes a price tier or the bare metal amount.
    #[default]
    Immediate = IMMEDIATE_INT,
    Never = NEVER_INT,
}

const IMMEDIATE_INT: i32 = 0;
const NEVER_INT: i32 = 1;

#[cfg(feature = "db")]
mod db {
    use super::{IMMEDIATE_INT, NEVER_INT, UsageAlert};

    #[derive(Debug, thiserror::Error)]
    pub enum UsageAlertError {
        #[error("Invalid usage alert value: {0}")]
        Invalid(i32),
    }

    impl<DB> diesel::serialize::ToSql<diesel::sql_types::Integer, DB> for UsageAlert
    where
        DB: diesel::backend::Backend,
        i32: diesel::serialize::ToSql<diesel::sql_types::Integer, DB>,
    {
        fn to_sql<'b>(
            &'b self,
            out: &mut diesel::serialize::Output<'b, '_, DB>,
        ) -> diesel::serialize::Result {
            match self {
                Self::Immediate => IMMEDIATE_INT.to_sql(out),
                Self::Never => NEVER_INT.to_sql(out),
            }
        }
    }

    impl<DB> diesel::deserialize::FromSql<diesel::sql_types::Integer, DB> for UsageAlert
    where
        DB: diesel::backend::Backend,
        i32: diesel::deserialize::FromSql<diesel::sql_types::Integer, DB>,
    {
        fn from_sql(bytes: DB::RawValue<'_>) -> diesel::deserialize::Result<Self> {
            match i32::from_sql(bytes)? {
                IMMEDIATE_INT => Ok(Self::Immediate),
                NEVER_INT => Ok(Self::Never),
                value => Err(Box::new(UsageAlertError::Invalid(value))),
            }
        }
    }
}
