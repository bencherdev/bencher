#[cfg(feature = "schema")]
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonApiVersion {
    pub version: String,
    /// Whether the server applies `settings.parameters` to benchmark results.
    #[serde(default)]
    pub run_parameters: bool,
}
