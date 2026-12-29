use bencher_valid::{DateTime, Jwt, NonEmpty};
#[cfg(feature = "schema")]
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::ProjectSlug;

/// What Docker signs in to the registry with, to push to one project's repositories.
#[typeshare::typeshare]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonRegistryCredential {
    /// The registry's host, with its port if it has one.
    pub registry: NonEmpty,
    pub username: ProjectSlug,
    pub password: Jwt,
    pub creation: DateTime,
    pub expiration: DateTime,
}
