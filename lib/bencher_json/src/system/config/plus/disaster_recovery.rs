use std::path::PathBuf;

use bencher_valid::{Sanitize, Secret, sanitize_url};
#[cfg(feature = "schema")]
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
// https://litestream.io/reference/config/
pub struct JsonDisasterRecovery {
    /// Disaster recovery replica
    pub replica: JsonReplica,
    /// Snapshot configuration
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snapshot: Option<JsonSnapshot>,
    /// Validation configuration
    #[serde(skip_serializing_if = "Option::is_none")]
    pub validation: Option<JsonValidation>,
    /// Checkpoint configuration
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checkpoint: Option<JsonCheckpoint>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonSnapshot {
    /// How often new snapshots are created
    #[serde(skip_serializing_if = "Option::is_none")]
    pub interval: Option<String>,
    /// How long snapshot & WAL files are kept
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retention: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonValidation {
    /// How often to restore and validate replica data
    #[serde(skip_serializing_if = "Option::is_none")]
    pub interval: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonCheckpoint {
    /// How often to perform a non-blocking PASSIVE checkpoint
    #[serde(skip_serializing_if = "Option::is_none")]
    pub interval: Option<String>,
    /// Minimum WAL pages before a PASSIVE checkpoint triggers
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_page_count: Option<u64>,
    /// Page threshold for blocking TRUNCATE checkpoint (0 uses Litestream's default of 121,359 pages)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub truncate_page_n: Option<u64>,
}

impl JsonCheckpoint {
    /// Defers to Litestream's default of 121,359 pages.
    pub const TRUNCATE_DEFAULT: u64 = 0;
}

impl Sanitize for JsonDisasterRecovery {
    fn sanitize(&mut self) {
        let Self {
            replica,
            snapshot:
                None
                | Some(JsonSnapshot {
                    interval: _,
                    retention: _,
                }),
            validation: None | Some(JsonValidation { interval: _ }),
            checkpoint:
                None
                | Some(JsonCheckpoint {
                    interval: _,
                    min_page_count: _,
                    truncate_page_n: _,
                }),
        } = self;
        replica.sanitize();
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(tag = "scheme", rename_all = "snake_case")]
pub enum JsonReplica {
    // https://litestream.io/reference/config/#file-replica
    File {
        path: PathBuf,
        #[serde(skip_serializing_if = "Option::is_none")]
        sync_interval: Option<String>,
    },
    // https://litestream.io/guides/s3/
    S3 {
        bucket: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        path: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        endpoint: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        region: Option<String>,
        access_key_id: String,
        secret_access_key: Secret,
        #[serde(skip_serializing_if = "Option::is_none")]
        sync_interval: Option<String>,
    },
}

impl Sanitize for JsonReplica {
    fn sanitize(&mut self) {
        match self {
            Self::File {
                path: _,
                sync_interval: _,
            } => {},
            Self::S3 {
                bucket: _,
                path: _,
                endpoint,
                region: _,
                access_key_id: _,
                secret_access_key,
                sync_interval: _,
            } => {
                if let Some(endpoint) = endpoint {
                    sanitize_url(endpoint);
                }
                secret_access_key.sanitize();
            },
        }
    }
}

#[cfg(feature = "db")]
mod db {
    use std::path::PathBuf;

    use bencher_valid::{Secret, without_credentials};
    use serde::Serialize;

    use crate::system::config::LogLevel;

    use super::{JsonCheckpoint, JsonDisasterRecovery, JsonReplica, JsonSnapshot, JsonValidation};

    impl JsonDisasterRecovery {
        pub fn into_litestream_config(
            self,
            path: PathBuf,
            log_level: LogLevel,
        ) -> Result<String, serde_json::Error> {
            let Self {
                replica,
                snapshot,
                validation,
                checkpoint,
            } = self;
            let replica = LitestreamReplica::from(replica);
            let snapshot = snapshot.map(LitestreamSnapshot::from);
            let validation = validation.map(LitestreamValidation::from);
            let (min_checkpoint_page_count, checkpoint_interval, truncate_page_n) = checkpoint
                .map_or((None, None, JsonCheckpoint::TRUNCATE_DEFAULT), |c| {
                    let JsonCheckpoint {
                        interval,
                        min_page_count,
                        truncate_page_n,
                    } = c;
                    (
                        min_page_count,
                        interval,
                        truncate_page_n.unwrap_or(JsonCheckpoint::TRUNCATE_DEFAULT),
                    )
                });
            let dbs = vec![LitestreamDb {
                path,
                replica,
                min_checkpoint_page_count,
                checkpoint_interval,
                truncate_page_n,
            }];
            let logging = Some(LitestreamLogging {
                level: Some(log_level.into()),
            });
            let litestream = Litestream {
                dbs,
                snapshot,
                validation,
                logging,
            };
            serde_json::to_string_pretty(&litestream)
        }
    }

    #[derive(Debug, Clone, Serialize)]
    #[serde(rename_all = "kebab-case")]
    pub struct Litestream {
        pub dbs: Vec<LitestreamDb>,
        #[serde(skip_serializing_if = "Option::is_none")]
        pub snapshot: Option<LitestreamSnapshot>,
        #[serde(skip_serializing_if = "Option::is_none")]
        pub validation: Option<LitestreamValidation>,
        #[serde(skip_serializing_if = "Option::is_none")]
        pub logging: Option<LitestreamLogging>,
    }

    #[derive(Debug, Clone, Serialize)]
    #[serde(rename_all = "kebab-case")]
    pub struct LitestreamSnapshot {
        #[serde(skip_serializing_if = "Option::is_none")]
        pub interval: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        pub retention: Option<String>,
    }

    #[derive(Debug, Clone, Serialize)]
    #[serde(rename_all = "kebab-case")]
    pub struct LitestreamValidation {
        #[serde(skip_serializing_if = "Option::is_none")]
        pub interval: Option<String>,
    }

    #[derive(Debug, Clone, Serialize)]
    #[serde(rename_all = "kebab-case")]
    pub struct LitestreamDb {
        pub path: PathBuf,
        pub replica: LitestreamReplica,
        #[serde(skip_serializing_if = "Option::is_none")]
        pub min_checkpoint_page_count: Option<u64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        pub checkpoint_interval: Option<String>,
        pub truncate_page_n: u64,
    }

    #[derive(Debug, Clone, Serialize)]
    #[serde(
        tag = "type",
        rename_all = "kebab-case",
        rename_all_fields = "kebab-case"
    )]
    pub enum LitestreamReplica {
        File {
            path: PathBuf,
            #[serde(skip_serializing_if = "Option::is_none")]
            sync_interval: Option<String>,
        },
        S3 {
            bucket: String,
            #[serde(skip_serializing_if = "Option::is_none")]
            path: Option<String>,
            #[serde(skip_serializing_if = "Option::is_none")]
            endpoint: Option<String>,
            #[serde(skip_serializing_if = "Option::is_none")]
            region: Option<String>,
            access_key_id: String,
            secret_access_key: Secret,
            #[serde(skip_serializing_if = "Option::is_none")]
            sync_interval: Option<String>,
        },
    }

    impl From<JsonReplica> for LitestreamReplica {
        fn from(replica: JsonReplica) -> Self {
            match replica {
                JsonReplica::File {
                    path,
                    sync_interval,
                } => Self::File {
                    path,
                    sync_interval,
                },
                JsonReplica::S3 {
                    bucket,
                    path,
                    endpoint,
                    region,
                    access_key_id,
                    secret_access_key,
                    sync_interval,
                } => Self::S3 {
                    bucket,
                    path,
                    // Litestream logs its endpoint, and signs its requests with the access key.
                    endpoint: endpoint.map(without_credentials),
                    region,
                    access_key_id,
                    secret_access_key,
                    sync_interval,
                },
            }
        }
    }

    impl From<JsonSnapshot> for LitestreamSnapshot {
        fn from(snapshot: JsonSnapshot) -> Self {
            let JsonSnapshot {
                interval,
                retention,
            } = snapshot;
            Self {
                interval,
                retention,
            }
        }
    }

    impl From<JsonValidation> for LitestreamValidation {
        fn from(validation: JsonValidation) -> Self {
            let JsonValidation { interval } = validation;
            Self { interval }
        }
    }

    #[derive(Debug, Clone, Serialize)]
    #[serde(rename_all = "kebab-case")]
    pub struct LitestreamLogging {
        #[serde(skip_serializing_if = "Option::is_none")]
        pub level: Option<LitestreamLevel>,
    }

    #[derive(Debug, Clone, Serialize)]
    #[serde(rename_all = "kebab-case")]
    pub enum LitestreamLevel {
        Debug,
        Info,
        Warn,
        Error,
    }

    impl From<LogLevel> for LitestreamLevel {
        fn from(level: LogLevel) -> Self {
            match level {
                LogLevel::Trace | LogLevel::Debug => Self::Debug,
                LogLevel::Info => Self::Info,
                LogLevel::Warn => Self::Warn,
                LogLevel::Error | LogLevel::Critical => Self::Error,
            }
        }
    }

    #[test]
    fn into_litestream_config() {
        let json_disaster_recovery = JsonDisasterRecovery {
            replica: JsonReplica::S3 {
                bucket: "bucket".to_owned(),
                path: Some("/path/to/backup".to_owned()),
                endpoint: None,
                region: None,
                access_key_id: "access_key_id".to_owned(),
                secret_access_key: "secret_access_key".parse().unwrap(),
                sync_interval: None,
            },
            snapshot: None,
            validation: None,
            checkpoint: None,
        };
        let path = PathBuf::from("/path/to/db");
        let log_level = LogLevel::Info;
        let litestream_config = json_disaster_recovery
            .into_litestream_config(path, log_level)
            .unwrap();
        pretty_assertions::assert_eq!(
            litestream_config,
            r#"{
  "dbs": [
    {
      "path": "/path/to/db",
      "replica": {
        "type": "s3",
        "bucket": "bucket",
        "path": "/path/to/backup",
        "access-key-id": "access_key_id",
        "secret-access-key": "secret_access_key"
      },
      "truncate-page-n": 0
    }
  ],
  "logging": {
    "level": "info"
  }
}"#
        );
    }

    #[test]
    fn into_litestream_config_with_snapshot_and_validation() {
        let json_disaster_recovery = JsonDisasterRecovery {
            replica: JsonReplica::S3 {
                bucket: "bucket".to_owned(),
                path: Some("/path/to/backup".to_owned()),
                endpoint: None,
                region: None,
                access_key_id: "access_key_id".to_owned(),
                secret_access_key: "secret_access_key".parse().unwrap(),
                sync_interval: None,
            },
            snapshot: Some(JsonSnapshot {
                interval: Some("1h".to_owned()),
                retention: Some("24h".to_owned()),
            }),
            validation: Some(JsonValidation {
                interval: Some("6h".to_owned()),
            }),
            checkpoint: None,
        };
        let path = PathBuf::from("/path/to/db");
        let log_level = LogLevel::Info;
        let litestream_config = json_disaster_recovery
            .into_litestream_config(path, log_level)
            .unwrap();
        pretty_assertions::assert_eq!(
            litestream_config,
            r#"{
  "dbs": [
    {
      "path": "/path/to/db",
      "replica": {
        "type": "s3",
        "bucket": "bucket",
        "path": "/path/to/backup",
        "access-key-id": "access_key_id",
        "secret-access-key": "secret_access_key"
      },
      "truncate-page-n": 0
    }
  ],
  "snapshot": {
    "interval": "1h",
    "retention": "24h"
  },
  "validation": {
    "interval": "6h"
  },
  "logging": {
    "level": "info"
  }
}"#
        );
    }

    #[test]
    fn into_litestream_config_with_checkpoint_config() {
        let json_disaster_recovery = JsonDisasterRecovery {
            replica: JsonReplica::S3 {
                bucket: "bucket".to_owned(),
                path: Some("/path/to/backup".to_owned()),
                endpoint: None,
                region: None,
                access_key_id: "access_key_id".to_owned(),
                secret_access_key: "secret_access_key".parse().unwrap(),
                sync_interval: None,
            },
            snapshot: None,
            validation: None,
            checkpoint: Some(JsonCheckpoint {
                interval: Some("5m".to_owned()),
                min_page_count: Some(2000),
                truncate_page_n: Some(121_359),
            }),
        };
        let path = PathBuf::from("/path/to/db");
        let log_level = LogLevel::Info;
        let litestream_config = json_disaster_recovery
            .into_litestream_config(path, log_level)
            .unwrap();
        pretty_assertions::assert_eq!(
            litestream_config,
            r#"{
  "dbs": [
    {
      "path": "/path/to/db",
      "replica": {
        "type": "s3",
        "bucket": "bucket",
        "path": "/path/to/backup",
        "access-key-id": "access_key_id",
        "secret-access-key": "secret_access_key"
      },
      "min-checkpoint-page-count": 2000,
      "checkpoint-interval": "5m",
      "truncate-page-n": 121359
    }
  ],
  "logging": {
    "level": "info"
  }
}"#
        );
    }

    // Kills a config that gives Litestream the user name or the password of its endpoint, and one
    // that changes an endpoint without them.
    #[test]
    fn litestream_gets_no_endpoint_credentials() {
        for (configured, given) in [
            (
                "https://muriel:hunter2@s3.example.com",
                "https://s3.example.com/",
            ),
            ("https://s3.example.com", "https://s3.example.com"),
            ("localhost:9000", "localhost:9000"),
        ] {
            let LitestreamReplica::S3 { endpoint, .. } = JsonReplica::S3 {
                bucket: "bucket".to_owned(),
                path: None,
                endpoint: Some(configured.to_owned()),
                region: None,
                access_key_id: "access_key_id".to_owned(),
                secret_access_key: "secret_access_key".parse().unwrap(),
                sync_interval: None,
            }
            .into() else {
                panic!("expected S3")
            };
            assert_eq!(endpoint.as_deref(), Some(given));
        }
    }

    #[test]
    fn into_litestream_config_file() {
        let json_disaster_recovery = JsonDisasterRecovery {
            replica: JsonReplica::File {
                path: PathBuf::from("/path/to/replica"),
                sync_interval: Some("5s".to_owned()),
            },
            snapshot: None,
            validation: None,
            checkpoint: None,
        };
        let path = PathBuf::from("/path/to/db");
        let log_level = LogLevel::Info;
        let litestream_config = json_disaster_recovery
            .into_litestream_config(path, log_level)
            .unwrap();
        pretty_assertions::assert_eq!(
            litestream_config,
            r#"{
  "dbs": [
    {
      "path": "/path/to/db",
      "replica": {
        "type": "file",
        "path": "/path/to/replica",
        "sync-interval": "5s"
      },
      "truncate-page-n": 0
    }
  ],
  "logging": {
    "level": "info"
  }
}"#
        );
    }

    #[test]
    fn sanitize_file() {
        use bencher_valid::Sanitize as _;
        let mut replica = JsonReplica::File {
            path: PathBuf::from("/path/to/replica"),
            sync_interval: None,
        };
        replica.sanitize();
        let JsonReplica::File { path, .. } = replica else {
            panic!("expected File")
        };
        assert_eq!(path, PathBuf::from("/path/to/replica"));
    }

    #[test]
    fn sanitize_s3() {
        use bencher_valid::Sanitize as _;
        let mut replica = JsonReplica::S3 {
            bucket: "mybucket".to_owned(),
            path: None,
            endpoint: None,
            region: None,
            access_key_id: "access_key_id".to_owned(),
            secret_access_key: "my_secret".parse().unwrap(),
            sync_interval: None,
        };
        replica.sanitize();
        let JsonReplica::S3 {
            secret_access_key, ..
        } = replica
        else {
            panic!("expected S3")
        };
        assert_eq!(secret_access_key.as_ref(), "************");
    }
}

#[cfg(test)]
mod tests {
    use crate::system::config::plus::JsonPlus;

    use super::{JsonDisasterRecovery, JsonReplica};

    #[test]
    fn deserialize_s3() {
        let plus: JsonPlus = serde_json::from_str(
            r#"{
                "disaster_recovery": {
                    "replica": {
                        "scheme": "s3",
                        "bucket": "bucket",
                        "access_key_id": "access_key_id",
                        "secret_access_key": "secret_access_key"
                    }
                }
            }"#,
        )
        .unwrap();
        let replica = plus.disaster_recovery.unwrap().replica;
        let JsonReplica::S3 { bucket, .. } = replica else {
            panic!("expected S3")
        };
        assert_eq!(bucket, "bucket");
    }

    #[test]
    fn deserialize_sftp_rejected() {
        let error = serde_json::from_str::<JsonDisasterRecovery>(
            r#"{
                "replica": {
                    "scheme": "sftp",
                    "host": "example.com",
                    "port": 22,
                    "user": "user"
                }
            }"#,
        )
        .unwrap_err();
        assert!(
            error.to_string().contains("unknown variant `sftp`"),
            "{error}"
        );
    }

    #[test]
    fn deserialize_litestream_ignored() {
        let plus: JsonPlus = serde_json::from_str(
            r#"{
                "litestream": {
                    "replica": {
                        "scheme": "file",
                        "path": "/path/to/replica"
                    }
                }
            }"#,
        )
        .unwrap();
        assert!(plus.disaster_recovery.is_none());
    }
}
