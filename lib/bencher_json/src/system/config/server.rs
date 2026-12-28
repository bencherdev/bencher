use std::{fmt, net::SocketAddr, path::PathBuf};

use bencher_valid::Sanitize;
#[cfg(feature = "schema")]
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonServer {
    pub bind_address: SocketAddr,
    pub request_body_max_bytes: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tls: Option<JsonTls>,
}

impl Sanitize for JsonServer {
    fn sanitize(&mut self) {
        let Self {
            bind_address: _,
            request_body_max_bytes: _,
            tls,
        } = self;
        tls.sanitize();
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum JsonTls {
    AsFile {
        cert_file: PathBuf,
        key_file: PathBuf,
    },
    AsBytes {
        certs: Vec<u8>,
        key: Vec<u8>,
    },
}

impl fmt::Debug for JsonTls {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AsFile {
                cert_file,
                key_file,
            } => f
                .debug_struct("AsFile")
                .field("cert_file", cert_file)
                .field("key_file", key_file)
                .finish(),
            Self::AsBytes { certs, key: _ } => f
                .debug_struct("AsBytes")
                .field("certs", certs)
                .finish_non_exhaustive(),
        }
    }
}

impl Sanitize for JsonTls {
    fn sanitize(&mut self) {
        match self {
            Self::AsFile {
                cert_file: _,
                key_file: _,
            } => {},
            Self::AsBytes { certs: _, key } => key.clear(),
        }
    }
}
