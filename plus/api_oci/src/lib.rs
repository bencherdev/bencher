#![cfg(feature = "plus")]
// Dev-dependencies are used in tests but not in the lib crate
#![cfg_attr(
    test,
    expect(
        unused_crate_dependencies,
        reason = "dev-dependencies used by integration tests"
    )
)]

//! Bencher OCI Registry API - A Bencher Plus Feature
//!
//! Implements the OCI Distribution Specification endpoints:
//! - GET `/v2/` - API version check
//! - `/v2/{name}/{path:.*}` - Every other endpoint, 1 wildcard route per method.
//!   A project holds any number of repositories, `<project>` and `<project>/<name>`,
//!   and the `route` module parses each request's repository and endpoint from its path.
//!
//! Note: The OCI token endpoint (`GET /v0/auth/oci/token`) is registered by `api_auth`.

mod auth;
mod base;
mod blobs;
mod error;
mod manifests;
mod referrers;
mod response;
mod route;
mod tags;
mod uploads;

/// Maximum request body size for OCI blob upload endpoints (10 GiB).
/// Per-request Dropshot limit; the total cumulative upload limit is enforced
/// by `OciStorage::max_body_size()` at the storage layer.
const OCI_REQUEST_BODY_MAX_BYTES: usize = 10 << 30;

use bencher_endpoint::Registrar;
use bencher_schema::context::ApiContext;
use dropshot::{ApiDescription, ApiDescriptionRegisterError};

/// OCI API registration
pub struct Api;

impl Registrar for Api {
    fn register(
        api_description: &mut ApiDescription<ApiContext>,
        _http_options: bool,
        #[cfg(feature = "plus")] _is_bencher_cloud: bool,
    ) -> Result<(), ApiDescriptionRegisterError> {
        // Base endpoint
        api_description.register(base::oci_base_options)?;
        api_description.register(base::oci_base)?;

        // Every endpoint under a project
        api_description.register(route::oci_options)?;
        api_description.register(route::oci_head)?;
        api_description.register(route::oci_get)?;
        api_description.register(route::oci_put)?;
        api_description.register(route::oci_post)?;
        api_description.register(route::oci_patch)?;
        api_description.register(route::oci_delete)?;

        Ok(())
    }
}

/// Public function to register OCI endpoints
pub fn register(api: &mut ApiDescription<ApiContext>) -> Result<(), ApiDescriptionRegisterError> {
    Api::register(
        api,
        true, // http_options
        #[cfg(feature = "plus")]
        false, // is_bencher_cloud - OCI endpoints don't need this distinction
    )
}
