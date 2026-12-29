use derive_more::Display;
#[cfg(feature = "schema")]
use schemars::JsonSchema;
use std::{fmt, str::FromStr};

use serde::{Deserialize, Serialize};

use crate::{ValidError, secret::SANITIZED_SECRET};

// Metered
#[typeshare::typeshare]
#[derive(Display, Clone, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[cfg_attr(feature = "db", derive(diesel::FromSqlRow, diesel::AsExpression))]
#[cfg_attr(feature = "db", diesel(sql_type = diesel::sql_types::Text))]
pub struct MeteredPlanId(String);

#[cfg(feature = "db")]
crate::typed_string!(MeteredPlanId);

// The ID is Stripe's, and an answer that quotes a plan's row does not name it.
impl fmt::Debug for MeteredPlanId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("MeteredPlanId")
            .field(&SANITIZED_SECRET)
            .finish()
    }
}

impl FromStr for MeteredPlanId {
    type Err = ValidError;

    fn from_str(plan_id: &str) -> Result<Self, Self::Err> {
        Ok(Self(plan_id.to_owned()))
    }
}

impl AsRef<str> for MeteredPlanId {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl From<MeteredPlanId> for String {
    fn from(plan_id: MeteredPlanId) -> Self {
        plan_id.0
    }
}

// License
#[typeshare::typeshare]
#[derive(Display, Clone, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[cfg_attr(feature = "db", derive(diesel::FromSqlRow, diesel::AsExpression))]
#[cfg_attr(feature = "db", diesel(sql_type = diesel::sql_types::Text))]
pub struct LicensedPlanId(String);

#[cfg(feature = "db")]
crate::typed_string!(LicensedPlanId);

// The same as for a `MeteredPlanId`.
impl fmt::Debug for LicensedPlanId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("LicensedPlanId")
            .field(&SANITIZED_SECRET)
            .finish()
    }
}

impl FromStr for LicensedPlanId {
    type Err = ValidError;

    fn from_str(plan_id: &str) -> Result<Self, Self::Err> {
        Ok(Self(plan_id.to_owned()))
    }
}

impl AsRef<str> for LicensedPlanId {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl From<LicensedPlanId> for String {
    fn from(plan_id: LicensedPlanId) -> Self {
        plan_id.0
    }
}
