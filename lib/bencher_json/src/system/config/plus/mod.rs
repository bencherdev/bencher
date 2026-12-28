#![cfg(feature = "plus")]

use bencher_valid::Sanitize;
#[cfg(feature = "schema")]
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub mod cloud;
pub mod disaster_recovery;
pub mod github;
pub mod google;
pub mod mcp;
pub mod oauth;
pub mod rate_limiting;
pub mod registry;
pub mod runners;
pub mod stats;

pub use cloud::JsonCloud;
pub use disaster_recovery::JsonDisasterRecovery;
pub use github::{JsonGitHub, JsonGitHubApp};
pub use google::JsonGoogle;
pub use mcp::JsonMcp;
pub use oauth::{JsonOAuthServer, JsonOAuthServerClient};
pub use rate_limiting::JsonRateLimiting;
pub use registry::JsonRegistry;
pub use runners::JsonRunners;
pub use stats::JsonStats;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonPlus {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rate_limiting: Option<JsonRateLimiting>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub github: Option<JsonGitHub>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub google: Option<JsonGoogle>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub disaster_recovery: Option<JsonDisasterRecovery>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stats: Option<JsonStats>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cloud: Option<JsonCloud>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub registry: Option<JsonRegistry>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub runners: Option<JsonRunners>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mcp: Option<JsonMcp>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub oauth: Option<JsonOAuthServer>,
}

impl Sanitize for JsonPlus {
    fn sanitize(&mut self) {
        let Self {
            // Numbers only: a `Copy` type holds no text.
            rate_limiting: _,
            github,
            google,
            disaster_recovery,
            stats:
                None
                | Some(JsonStats {
                    offset: _,
                    enabled: _,
                }),
            cloud,
            registry,
            runners,
            mcp:
                None
                | Some(JsonMcp {
                    // The server publishes it.
                    openai_apps_challenge: _,
                }),
            oauth,
        } = self;
        github.sanitize();
        google.sanitize();
        disaster_recovery.sanitize();
        cloud.sanitize();
        registry.sanitize();
        runners.sanitize();
        oauth.sanitize();
    }
}
