use bencher_valid::Sanitize;
#[cfg(feature = "schema")]
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

mod console;
mod database;
mod logging;
mod plus;
mod security;
mod server;
mod smtp;

pub use console::JsonConsole;
pub use database::JsonDatabase;
pub use logging::{IfExists, JsonLogging, LogLevel, ServerLog};
#[cfg(feature = "plus")]
pub use plus::{
    JsonGitHub, JsonGitHubApp, JsonGoogle, JsonMcp, JsonOAuthServer, JsonOAuthServerClient,
    JsonPlus, JsonRegistry, JsonRunners,
    cloud::{
        JsonCloud,
        billing::{JsonBilling, JsonEnterpriseProduct, JsonProduct, JsonProducts},
        index::{JsonBingIndex, JsonGoogleIndex, JsonIndex},
        otel::{JsonOtel, OtelProtocol},
        turnstile::JsonTurnstile,
    },
    disaster_recovery::{JsonCheckpoint, JsonDisasterRecovery, JsonReplica},
    rate_limiting::{
        JsonOciBandwidth, JsonProjectRateLimiter, JsonPublicRateLimiter, JsonRateLimiting,
        JsonRateLimits, JsonRunnerRateLimiter, JsonUserRateLimiter,
    },
    registry::{
        DEFAULT_CHUNK_SIZE, DEFAULT_MAX_BODY_SIZE, DEFAULT_MAX_UPLOAD_MEMORY,
        DEFAULT_UPLOAD_TIMEOUT_SECS, MAX_CHUNK_SIZE, MIN_CHUNK_SIZE, RegistryStorage,
    },
    runners::{DEFAULT_HEARTBEAT_TIMEOUT_SECS, DEFAULT_JOB_TIMEOUT_GRACE_PERIOD_SECS},
    stats::JsonStats,
};
pub use security::JsonSecurity;
pub use server::{JsonServer, JsonTls};
pub use smtp::JsonSmtp;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonConfig {
    pub console: JsonConsole,
    pub security: JsonSecurity,
    pub server: JsonServer,
    pub logging: JsonLogging,
    pub database: JsonDatabase,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub smtp: Option<JsonSmtp>,
    #[cfg(feature = "plus")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plus: Option<JsonPlus>,
}

impl Sanitize for JsonConfig {
    fn sanitize(&mut self) {
        self.security.sanitize();
        self.smtp.sanitize();
        #[cfg(feature = "plus")]
        self.plus.sanitize();
    }
}
