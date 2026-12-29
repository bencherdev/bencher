#[cfg(feature = "schema")]
use schemars::JsonSchema;

use serde::{Deserialize, Serialize};

/// The short-lived token that a job in CI gets for its project.
#[typeshare::typeshare]
#[derive(Clone, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(try_from = "String")]
pub struct CiToken(String);

crate::keys::api_key_impl!(CiToken, prefix = "bencher_ci_", error = CiToken);

crate::keys::api_key_tests!(
    CiToken,
    sample = "bencher_ci_aB3xY9mN2pQ7rS4tU8vW1zK5jL0fGh",
);
