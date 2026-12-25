#![cfg(feature = "plus")]

use bencher_json::{BareMetalAmount, JsonBareMetalAlert};

const TIER_INT: i32 = 0;
const AMOUNT_INT: i32 = 1;
const NEVER_INT: i32 = 2;

/// A plan's choice of [`JsonBareMetalAlert`], as stored. Its amount is a column of its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, diesel::FromSqlRow, diesel::AsExpression)]
#[diesel(sql_type = diesel::sql_types::Integer)]
pub enum BareMetalAlert {
    Tier,
    Amount,
    Never,
}

#[derive(Debug, thiserror::Error)]
pub enum BareMetalAlertError {
    #[error("Invalid bare metal alert value: {0}")]
    Invalid(i32),
    #[error("Bare metal alert ({0:?}) with amount ({1:?})")]
    Mismatch(BareMetalAlert, Option<BareMetalAmount>),
}

impl BareMetalAlert {
    /// The alert's 2 columns.
    pub fn columns(alert: JsonBareMetalAlert) -> (Self, Option<BareMetalAmount>) {
        match alert {
            JsonBareMetalAlert::Tier => (Self::Tier, None),
            JsonBareMetalAlert::Amount(amount) => (Self::Amount, Some(amount)),
            JsonBareMetalAlert::Never => (Self::Never, None),
        }
    }

    pub fn into_json(
        self,
        amount: Option<BareMetalAmount>,
    ) -> Result<JsonBareMetalAlert, BareMetalAlertError> {
        match (self, amount) {
            (Self::Tier, None) => Ok(JsonBareMetalAlert::Tier),
            (Self::Amount, Some(amount)) => Ok(JsonBareMetalAlert::Amount(amount)),
            (Self::Never, None) => Ok(JsonBareMetalAlert::Never),
            (Self::Tier | Self::Never, Some(_)) | (Self::Amount, None) => {
                Err(BareMetalAlertError::Mismatch(self, amount))
            },
        }
    }
}

impl<DB> diesel::serialize::ToSql<diesel::sql_types::Integer, DB> for BareMetalAlert
where
    DB: diesel::backend::Backend,
    i32: diesel::serialize::ToSql<diesel::sql_types::Integer, DB>,
{
    fn to_sql<'b>(
        &'b self,
        out: &mut diesel::serialize::Output<'b, '_, DB>,
    ) -> diesel::serialize::Result {
        match self {
            Self::Tier => TIER_INT.to_sql(out),
            Self::Amount => AMOUNT_INT.to_sql(out),
            Self::Never => NEVER_INT.to_sql(out),
        }
    }
}

impl<DB> diesel::deserialize::FromSql<diesel::sql_types::Integer, DB> for BareMetalAlert
where
    DB: diesel::backend::Backend,
    i32: diesel::deserialize::FromSql<diesel::sql_types::Integer, DB>,
{
    fn from_sql(bytes: DB::RawValue<'_>) -> diesel::deserialize::Result<Self> {
        match i32::from_sql(bytes)? {
            TIER_INT => Ok(Self::Tier),
            AMOUNT_INT => Ok(Self::Amount),
            NEVER_INT => Ok(Self::Never),
            value => Err(Box::new(BareMetalAlertError::Invalid(value))),
        }
    }
}
