use std::sync::LazyLock;
use std::{
    env::VarError,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    num::NonZeroU32,
    ops::Deref,
};

use bencher_json::{
    BENCHER_API_PORT, JsonConfig, Sanitize as _,
    system::config::{
        JsonConsole, JsonDatabase, JsonLogging, JsonSecurity, JsonServer, LogLevel, ServerLog,
    },
};
use bencher_token::DEFAULT_SECRET_KEY;
use slog::{Logger, error, info};
use url::Url;
// Needed for the tests, which use them only with Bencher Plus
#[cfg(all(test, not(feature = "plus")))]
use diesel_migrations as _;
#[cfg(all(test, not(feature = "plus")))]
use tempfile as _;

mod config_tx;
mod plus;
#[cfg(test)]
mod test_log;

#[cfg(feature = "plus")]
pub use config_tx::spawn_job_recovery;
pub use config_tx::{ConfigTx, ConfigTxError};
#[cfg(feature = "plus")]
pub use plus::{Plus, PlusError};

pub const API_NAME: &str = "Bencher API";

pub const BENCHER_CONFIG: &str = "BENCHER_CONFIG";
pub const BENCHER_CONFIG_PATH: &str = "BENCHER_CONFIG_PATH";
#[cfg(feature = "plus")]
pub const INTERNAL_CONSOLE_URL: &str = "INTERNAL_CONSOLE_URL";

#[cfg(debug_assertions)]
const DEFAULT_CONFIG_PATH: &str = "etc/bencher.json";
#[cfg(not(debug_assertions))]
const DEFAULT_CONFIG_PATH: &str = "/etc/bencher/bencher.json";
const DEFAULT_IP: IpAddr = IpAddr::V4(Ipv4Addr::UNSPECIFIED);

// 4 mebibytes or 4_194_304 bytes (OCI distribution-spec recommended manifest limit)
pub const DEFAULT_MAX_BODY_SIZE: usize = 1 << 22;
#[cfg(debug_assertions)]
const DEFAULT_DB_PATH: &str = "data/bencher.db";
#[cfg(not(debug_assertions))]
const DEFAULT_DB_PATH: &str = "/var/lib/bencher/data/bencher.db";
pub const DEFAULT_SMTP_PORT: u16 = 587;

#[cfg(debug_assertions)]
const DEFAULT_LOG_LEVEL: LogLevel = LogLevel::Debug;
#[cfg(not(debug_assertions))]
const DEFAULT_LOG_LEVEL: LogLevel = LogLevel::Info;

const DEFAULT_BUSY_TIMEOUT: u32 = 5_000;

// 64 MiB, in KiB. Large report deletions and ingests dirty far more pages
// than the SQLite default (2 MiB); a bigger writer cache avoids re-reading
// evicted pages mid-operation.
const DEFAULT_CACHE_SIZE: NonZeroU32 = match NonZeroU32::new(0x1_0000) {
    Some(cache_size) => cache_size,
    None => panic!("default cache size is zero"),
};

const DEFAULT_CONSOLE_URL_STR: &str = "http://localhost:3000";
#[expect(clippy::panic, reason = "compile-time constant URL must be valid")]
static DEFAULT_CONSOLE_URL: LazyLock<Url> = LazyLock::new(|| {
    DEFAULT_CONSOLE_URL_STR.parse().unwrap_or_else(|e| {
        panic!("Failed to parse default console URL \"{DEFAULT_CONSOLE_URL_STR}\": {e}")
    })
});

static DEFAULT_BIND_ADDRESS: LazyLock<SocketAddr> =
    LazyLock::new(|| SocketAddr::new(DEFAULT_IP, BENCHER_API_PORT));

#[derive(Debug, Clone)]
pub struct Config(JsonConfig);

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("Failed to parse config string: {0}")]
    ParseStr(ParseError),
    #[error("Failed to open config file ({0}): {1}")]
    OpenFile(String, std::io::Error),
    #[error("Failed to parse config file ({0}): {1}")]
    ParseFile(String, ParseError),
    #[error("Failed to write config file ({0}): {1}")]
    WriteFile(String, std::io::Error),
    #[error("Failed to serialize default config: {0}")]
    SerializeDefault(serde_json::Error),
}

/// Where a config does not parse, and why, but never the value there, which can be a secret.
#[derive(Debug, Clone, thiserror::Error)]
#[error("`{path}`: {reason}")]
pub struct ParseError {
    path: String,
    reason: String,
}

impl From<serde_path_to_error::Error<serde_json::Error>> for ParseError {
    fn from(error: serde_path_to_error::Error<serde_json::Error>) -> Self {
        let path = error.path().to_string();
        let error = error.into_inner();
        let reason = error.to_string();
        // Every other error about the data quotes a value.
        let names_a_field = ["missing field `", "duplicate field `"]
            .into_iter()
            .any(|named| reason.starts_with(named));
        let reason = if names_a_field || !error.is_data() {
            reason
        } else {
            format!(
                "invalid value at line {} column {}",
                error.line(),
                error.column()
            )
        };
        Self { path, reason }
    }
}

impl Config {
    pub async fn load_or_default(log: &Logger) -> Result<Self, ConfigError> {
        if let Some(config) = Self::load_env(log).await? {
            return Ok(config);
        }

        if let Some(config) = Self::load_file(log).await? {
            return Ok(config);
        }

        let config = Self::default();
        info!(log, "Using default config: {}", config.sanitized());
        let config_str = if cfg!(debug_assertions) {
            serde_json::to_string_pretty(&config.0)
        } else {
            serde_json::to_string(&config.0)
        }
        .map_err(|e| {
            let err = ConfigError::SerializeDefault(e);
            error!(log, "{err}");
            debug_assert!(false, "{err}");
            err
        })?;
        Self::write(log, config_str.as_bytes()).await?;

        Ok(config)
    }

    pub async fn load_env(log: &Logger) -> Result<Option<Self>, ConfigError> {
        // If the env var is set then failing to read or parse the config is an error
        // However, if it isn't set then just return None
        let config_str = match std::env::var(BENCHER_CONFIG) {
            Ok(config_str) => config_str,
            Err(e) => {
                let reason = match e {
                    VarError::NotPresent => "environment variable not found",
                    // The error quotes the variable, which is the config.
                    VarError::NotUnicode(_) => "environment variable is not valid Unicode",
                };
                info!(
                    log,
                    "Failed to find \"{BENCHER_CONFIG}\" environment variable: {reason}"
                );
                return Ok(None);
            },
        };

        let config = Self::parse(config_str.as_bytes()).map_err(|e| {
            error!(
                log,
                "Failed to parse config string from \"{BENCHER_CONFIG}\": {e}"
            );
            ConfigError::ParseStr(e)
        })?;
        info!(
            log,
            "Loaded config from env var \"{BENCHER_CONFIG}\": {}",
            config.sanitized()
        );

        #[cfg(debug_assertions)]
        Self::write(log, config_str.as_bytes()).await?;

        Ok(Some(config))
    }

    pub async fn load_file(log: &Logger) -> Result<Option<Self>, ConfigError> {
        // If the env var is set then failing to read or parse the config is an error
        // However, if it isn't set then just try the default path
        // If there is a file to read at the default path, then that config is expected to parse
        // Otherwise, just return None if there is no file to read a the default path
        let (path, config_file) = match std::env::var(BENCHER_CONFIG_PATH) {
            Ok(path) => {
                let config_file = tokio::fs::read(&path).await.map_err(|e| {
                    error!(log, "Failed to open config file at {path}: {e}");
                    ConfigError::OpenFile(path.clone(), e)
                })?;
                (path, config_file)
            },
            Err(e) => {
                info!(
                    log,
                    "Failed to find \"{BENCHER_CONFIG_PATH}\" environment variable defaulting to \"{DEFAULT_CONFIG_PATH}\": {e}"
                );
                let config_file = match tokio::fs::read(DEFAULT_CONFIG_PATH).await {
                    Ok(config_file) => config_file,
                    Err(e) => {
                        info!(
                            log,
                            "Failed to open config file at default path \"{DEFAULT_CONFIG_PATH}\": {e}"
                        );
                        return Ok(None);
                    },
                };
                (DEFAULT_CONFIG_PATH.into(), config_file)
            },
        };

        let config = Self::parse(&config_file).map_err(|e| {
            error!(log, "Failed to parse config file at {path}: {e}");
            ConfigError::ParseFile(path.clone(), e)
        })?;
        info!(
            log,
            "Loaded config from file {path}: {}",
            config.sanitized()
        );

        Ok(Some(config))
    }

    fn parse(config: &[u8]) -> Result<Self, ParseError> {
        let mut deserializer = serde_json::Deserializer::from_slice(config);
        let json_config = serde_path_to_error::deserialize(&mut deserializer)?;
        deserializer.end().map_err(|e| ParseError {
            path: ".".to_owned(),
            reason: e.to_string(),
        })?;
        Ok(Self(json_config))
    }

    /// The config for the log, which holds no secret.
    fn sanitized(&self) -> serde_json::Value {
        let mut json_config = self.0.clone();
        json_config.sanitize();
        serde_json::json!(json_config)
    }

    pub async fn write<C>(log: &Logger, config: C) -> Result<(), ConfigError>
    where
        C: AsRef<[u8]>,
    {
        let path = std::env::var(BENCHER_CONFIG_PATH).unwrap_or_else(|e| {
            info!(log, "Failed to find \"{BENCHER_CONFIG_PATH}\" environment variable defaulting to \"{DEFAULT_CONFIG_PATH}\": {e}");
            DEFAULT_CONFIG_PATH.into()
        });

        tokio::fs::write(&path, config).await.map_err(|e| {
            error!(log, "Failed to write config file at {path}: {e}");
            ConfigError::WriteFile(path, e)
        })
    }

    pub fn into_inner(self) -> JsonConfig {
        self.0
    }
}

impl Default for Config {
    fn default() -> Self {
        Self(JsonConfig {
            console: JsonConsole {
                url: DEFAULT_CONSOLE_URL.clone().into(),
            },
            security: JsonSecurity {
                issuer: Some(DEFAULT_CONSOLE_URL.to_string()),
                secret_key: DEFAULT_SECRET_KEY.clone(),
                relay_secret: None,
            },
            server: JsonServer {
                bind_address: *DEFAULT_BIND_ADDRESS,
                request_body_max_bytes: DEFAULT_MAX_BODY_SIZE,
                tls: None,
            },
            database: JsonDatabase {
                file: DEFAULT_DB_PATH.into(),
                busy_timeout: None,
                cache_size: None,
            },
            smtp: None,
            logging: JsonLogging {
                name: API_NAME.into(),
                log: ServerLog::StderrTerminal {
                    level: DEFAULT_LOG_LEVEL,
                },
            },
            #[cfg(feature = "plus")]
            plus: None,
        })
    }
}

impl From<Config> for JsonConfig {
    fn from(config: Config) -> Self {
        config.0
    }
}

impl From<JsonConfig> for Config {
    fn from(json: JsonConfig) -> Self {
        Self(json)
    }
}

impl Deref for Config {
    type Target = JsonConfig;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

#[cfg(test)]
mod tests {
    use super::{Config, ConfigError, test_log::Lines};

    const MARKER: &str = "secret-marker";

    // Kills an error that holds the config it could not parse, or the value that it could not read
    // there, since the server prints it as text and as `Debug`.
    #[test]
    fn a_parse_error_holds_no_value() {
        let default = serde_json::to_value(Config::default().into_inner()).unwrap();
        let with = |section: &str, key: &str, value: serde_json::Value| {
            let mut config = default.clone();
            config[section][key] = value;
            config.to_string()
        };
        let whole = with("security", "issuer", MARKER.into());
        let mut keyless = default.clone();
        keyless["security"] = serde_json::json!({ "issuer": MARKER });
        for (config, place) in [
            // A value of the wrong type
            (
                with("server", "request_body_max_bytes", MARKER.into()),
                "server.request_body_max_bytes",
            ),
            (
                with("security", "secret_key", 5_318_008.into()),
                "security.secret_key",
            ),
            (with("server", "tls", MARKER.into()), "server.tls"),
            (
                with(
                    "server",
                    "tls",
                    serde_json::json!({ "type": "as_bytes", "certs": [], "key": MARKER }),
                ),
                "server.tls",
            ),
            // A value of the right type that is not valid
            (with("console", "url", MARKER.into()), "console.url"),
            (
                with("logging", "log", serde_json::json!({ MARKER: {} })),
                "logging.log",
            ),
            // No secret key
            (keyless.to_string(), "missing field `secret_key`"),
            // No JSON
            (whole.trim_end_matches('}').to_owned(), "EOF"),
            (format!("{whole},"), "trailing characters"),
        ] {
            let error = Config::parse(config.as_bytes()).err().unwrap();
            for error in [
                ConfigError::ParseStr(error.clone()),
                ConfigError::ParseFile("bencher.json".to_owned(), error),
            ] {
                for text in [error.to_string(), format!("{error:?}")] {
                    assert!(text.contains(place), "{place} is not in {text}");
                    assert!(!text.contains(MARKER), "{text}");
                    assert!(!text.contains("5318008"), "{text}");
                }
            }
        }
    }

    // Kills a log of a variable that is not Unicode, which the error of its read quotes whole.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_config_that_is_not_unicode_stays_out_of_the_log() {
        use std::{ffi::OsString, os::unix::ffi::OsStringExt as _};

        let mut config = MARKER.as_bytes().to_vec();
        config.push(0xff);
        #[expect(unsafe_code, reason = "the config is read from the environment")]
        // SAFETY: nextest runs every test in its own process, so no other thread reads the environment.
        unsafe {
            std::env::set_var(super::BENCHER_CONFIG, OsString::from_vec(config));
        }
        let lines = Lines::default();

        let config = Config::load_env(&lines.logger()).await.unwrap();

        assert!(config.is_none());

        let messages = lines.messages();
        assert_eq!(messages.len(), 1, "{messages:?}");
        assert!(messages[0].contains("not valid Unicode"), "{messages:?}");
        assert!(!messages[0].contains(MARKER), "{messages:?}");
    }

    #[test]
    fn a_config_parses() {
        let config = serde_json::to_value(Config::default().into_inner()).unwrap();
        let read = Config::parse(config.to_string().as_bytes()).unwrap();
        assert_eq!(serde_json::to_value(read.into_inner()).unwrap(), config);
    }
}
