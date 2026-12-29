//! The crate's integration tests, one module per area, in one test binary.

mod artifact_download;
mod artifacts;
mod auth;
mod ci_access;
mod enterprise;
mod init;
mod proxy;
mod run;
mod run_replay;
mod threshold_create;

/// The variable for a file of root certificates, and one that holds a single root. The CLI reads the
/// machine's roots for each request, and a debug build takes long over a few hundred of them.
pub const ROOT_CERTS: (&str, &str) = (
    "SSL_CERT_FILE",
    concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../lib/bencher_schema/src/context/messenger/test/smtp_cert.pem"
    ),
);
