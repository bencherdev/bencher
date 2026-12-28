#![expect(clippy::multiple_inherent_impl, reason = "impl across features")]

use std::collections::HashMap;

#[cfg(all(test, not(feature = "server")))]
use hegel as _;
#[cfg(feature = "schema")]
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
#[cfg(all(test, not(feature = "client")))]
use tempfile as _;

#[cfg(feature = "client")]
mod client;
#[cfg(all(feature = "client", feature = "plus"))]
pub use client::remote::{GitCheckout, GitCheckoutError, GitRemote};
#[cfg(feature = "server")]
mod server;

const BENCHER_DEV: &str = "bencher.dev";
const VERSION: &str = "v0";

#[typeshare::typeshare]
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct RunContext(pub HashMap<String, String>);

impl RunContext {
    fn key(path: &str) -> String {
        format!("{BENCHER_DEV}/{VERSION}{path}")
    }
}

struct ContextPath;

impl ContextPath {
    pub const REPO_NAME: &str = "/repo/name";
    pub const REPO_HASH: &str = "/repo/hash";
    pub const BRANCH_REF: &str = "/branch/ref";
    pub const BRANCH_REF_NAME: &str = "/branch/ref/name";
    pub const BRANCH_HASH: &str = "/branch/hash";
    pub const TESTBED_OS: &str = "/testbed/os";
    pub const TESTBED_FINGERPRINT: &str = "/testbed/fingerprint";
    pub const CI_REPOSITORY: &str = "/ci/repository";
    pub const CI_PULL_REQUEST: &str = "/ci/pull_request";
}
