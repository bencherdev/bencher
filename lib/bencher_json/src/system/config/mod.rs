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

/// The log and the config endpoint show the config after this. A section names each of its fields,
/// so a new one does not compile until someone decides whether it is a secret, and where a whole
/// section is left out, a comment says why. A URL loses its user name and password.
impl Sanitize for JsonConfig {
    fn sanitize(&mut self) {
        let Self {
            console: JsonConsole { url: console_url },
            security,
            server,
            logging:
                JsonLogging {
                    name: _,
                    log:
                        ServerLog::StderrTerminal { level: _ }
                        | ServerLog::File {
                            level: _,
                            path: _,
                            if_exists: _,
                        },
                },
            database:
                JsonDatabase {
                    file: _,
                    busy_timeout: _,
                    cache_size: _,
                },
            smtp,
            #[cfg(feature = "plus")]
            plus,
        } = self;
        console_url.sanitize();
        security.sanitize();
        server.sanitize();
        smtp.sanitize();
        #[cfg(feature = "plus")]
        plus.sanitize();
    }
}

#[cfg(all(test, feature = "plus"))]
mod tests {
    use bencher_valid::Sanitize as _;
    use pretty_assertions::assert_eq;

    use super::JsonConfig;

    /// A config with every section, whose every secret holds `MARKER`, but for the TLS key. So do the
    /// user name and the password of each URL, but for the OAuth ones, which do not parse with them.
    fn config() -> serde_json::Value {
        let url = |host: &str| format!("https://MARKER:MARKER@{host}.example.com");
        serde_json::json!({
            "console": { "url": url("console") },
            "security": {
                "issuer": url("issuer"),
                "secret_key": "MARKER 1",
                "relay_secret": "MARKER 2",
            },
            "server": {
                "bind_address": "0.0.0.0:61016",
                "request_body_max_bytes": 1024,
                "tls": { "type": "as_bytes", "certs": [1, 2], "key": [3, 4] },
            },
            "logging": { "name": "bencher_api", "log": { "stderr_terminal": { "level": "info" } } },
            "database": { "file": "/var/lib/bencher/data/bencher.db" },
            "smtp": {
                "hostname": "smtp.example.com",
                "username": "muriel",
                "secret": "MARKER 3",
                "from_name": "Muriel",
                "from_email": "muriel@example.com",
            },
            "plus": {
                "rate_limiting": { "window": 60 },
                "github": {
                    "server_url": url("github"),
                    "client_id": "github",
                    "client_secret": "MARKER 4",
                    "app": {
                        "slug": "bencher-test",
                        "private_key": "MARKER 5",
                        "webhook_secret": "MARKER 6",
                    },
                },
                "google": { "client_id": "google", "client_secret": "MARKER 7" },
                "disaster_recovery": { "replica": {
                    "scheme": "s3",
                    "bucket": "backup",
                    "endpoint": url("backup"),
                    "access_key_id": "backup",
                    "secret_access_key": "MARKER 8",
                } },
                "stats": { "offset": 0 },
                "cloud": {
                    "billing": {
                        "secret_key": "MARKER 9",
                        "products": {
                            "pro": { "id": "pro" },
                            "enterprise": { "id": "enterprise" },
                            "bare_metal": { "id": "bare_metal" },
                        },
                    },
                    "license_pem": "MARKER 10",
                    "sentry": "MARKER 11",
                    "otel": { "endpoint": url("otel"), "protocol": "grpc" },
                    "index": {
                        "bing": { "key": "public", "key_location": url("bing") },
                        "google": {
                            "private_key": "MARKER 12",
                            "client_email": "index@example.com",
                            "token_uri": url("google"),
                        },
                    },
                    "turnstile": { "secret": "MARKER 13" },
                },
                "registry": {
                    "url": url("registry"),
                    "storage": {
                        "scheme": "s3",
                        "bucket": "registry",
                        "endpoint": url("storage"),
                        "access_key_id": "registry",
                        "secret_access_key": "MARKER 14",
                    },
                },
                "runners": { "update_base_url": url("runner") },
                "mcp": { "openai_apps_challenge": "public" },
                "oauth": { "issuer": "https://api.example.com", "signing_key": "MARKER 15" },
            },
        })
    }

    // Kills a section that the log and the config endpoint show with its secret.
    #[test]
    fn sanitize_hides_every_secret() {
        let mut config: JsonConfig = serde_json::from_value(config()).unwrap();
        let read = serde_json::to_string(&config).unwrap();
        // 15 secrets, and 2 parts in each of 10 URLs
        assert_eq!(read.matches("MARKER").count(), 15 + 2 * 10, "{read}");

        config.sanitize();

        let shown = serde_json::to_value(&config).unwrap();
        assert!(!shown.to_string().contains("MARKER"), "{shown}");
        assert_eq!(
            shown["server"]["tls"],
            serde_json::json!({ "type": "as_bytes", "certs": [1, 2], "key": [] })
        );
        assert_eq!(
            shown["plus"]["registry"]["storage"]["endpoint"],
            "https://storage.example.com/"
        );
    }

    // `Vec<u8>` prints its bytes, so this kills a derived `Debug` on the TLS config.
    #[test]
    fn debug_hides_the_tls_key() {
        let config: JsonConfig = serde_json::from_value(config()).unwrap();
        let tls = config.server.tls.unwrap();
        assert_eq!(format!("{tls:?}"), "AsBytes { certs: [1, 2], .. }");
    }
}
