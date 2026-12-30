#![expect(
    clippy::multiple_inherent_impl,
    reason = "test helpers extend types across modules"
)]
//! Test utilities for Bencher API tests.
//!
//! This crate provides helpers for testing Bencher API endpoints:
//! - [`TestServer`]: Spins up a full Dropshot server with in-memory `SQLite`
//! - [`TestUser`], [`TestOrg`], [`TestProject`]: Test data types
//! - Seed helpers for creating test data
//!
//! # Example
//!
//! ```ignore
//! use bencher_api_tests::TestServer;
//!
//! #[tokio::test]
//! async fn test_my_endpoint() {
//!     let server = TestServer::new().await;
//!     let user = server.signup("Test User", "test@example.com").await;
//!
//!     let resp = server.client
//!         .get(server.api_url("/v0/my/endpoint"))
//!         .header(bencher_json::AUTHORIZATION, bencher_json::bearer_header(&user.token))
//!         .send()
//!         .await
//!         .unwrap();
//!
//!     assert!(resp.status().is_success());
//! }
//! ```

// Needed for distroless builds
use libsqlite3_sys as _;
// Needed for plus feature propagation
use bencher_config as _;

#[cfg(feature = "plus")]
mod callbacks;
mod context;
#[cfg(feature = "plus")]
pub mod github;
#[cfg(feature = "plus")]
pub mod helpers;
#[cfg(feature = "plus")]
pub mod license;
mod log;
#[cfg(feature = "plus")]
pub mod oci;
#[cfg(feature = "plus")]
pub mod profiles;
pub mod raw;
mod seed;

#[cfg(feature = "plus")]
pub use bencher_billing::stripe_stub;
#[cfg(feature = "plus")]
pub use bencher_callback::CallbackRequest;
#[cfg(feature = "plus")]
pub use bencher_schema::context::{ArtifactLimit, ArtifactLimits};
#[cfg(feature = "plus")]
pub use callbacks::RecordingSender;
#[cfg(feature = "plus")]
pub use context::{TestCloud, TestServerOptions};
pub use context::{TestServer, WriterHold};
#[cfg(feature = "plus")]
pub use license::TestClock;
pub use log::LogCapture;
#[cfg(feature = "plus")]
pub use seed::TestProjectKey;
pub use seed::{TEST_USER_KEY_NAME, TestOrg, TestProject, TestUser, bearer, session_cookie};
