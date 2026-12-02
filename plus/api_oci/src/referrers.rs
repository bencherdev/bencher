//! OCI Referrers API Endpoint
//!
//! - GET /v2/<name>/referrers/<digest> - List referrers to a manifest
//!
//! Returns an image index containing descriptors of manifests that reference
//! the specified digest via their `subject` field.

use bencher_json::oci::{OCI_IMAGE_INDEX_MEDIA_TYPE, OciImageIndex, OciManifestDescriptor};
use bencher_oci_storage::Digest;
use bencher_schema::context::ApiContext;
use dropshot::{Body, HttpError, RequestContext};
use http::Response;
use serde::Deserialize;

use crate::auth::validate_pull_access;
use crate::error::storage_error;
use crate::response::{OCI_FILTERS_APPLIED, oci_cors_headers};
use crate::route::RepositoryPath;

/// Query parameters for referrers endpoint
#[derive(Debug, Deserialize)]
pub struct ReferrersQuery {
    /// Filter by artifact type
    #[serde(rename = "artifactType")]
    pub artifact_type: Option<String>,
}

/// List referrers to a manifest
///
/// Returns an image index containing descriptors of all manifests that
/// reference the specified digest via their `subject` field. Referrers
/// belong to the project, so every repository of it lists the same ones.
pub(crate) async fn referrers_list(
    rqctx: RequestContext<ApiContext>,
    repository: RepositoryPath,
    digest: &str,
    query: ReferrersQuery,
) -> Result<Response<Body>, HttpError> {
    let context = rqctx.context();

    // Authenticate (public tokens restricted to unclaimed projects) and resolve project
    let project = validate_pull_access(&rqctx, &repository).await?;
    let project_uuid = project.uuid;

    // Parse digest
    let digest: Digest = crate::error::parse_digest(digest)?;

    // Get storage
    let storage = context.oci_storage();

    // Get referrers from storage
    let referrers = storage
        .list_referrers(&project_uuid, &digest, query.artifact_type.as_deref())
        .await
        .map_err(storage_error)?;

    // Build an OCI image index response
    // Per spec: returns application/vnd.oci.image.index.v1+json
    let index = OciImageIndex {
        schema_version: 2,
        media_type: Some(OCI_IMAGE_INDEX_MEDIA_TYPE.to_owned()),
        manifests: referrers
            .into_iter()
            .map(OciManifestDescriptor::from)
            .collect(),
        subject: None,
        annotations: None,
        artifact_type: None,
    };

    let body = serde_json::to_vec(&index)
        .map_err(|e| HttpError::for_internal_error(format!("Failed to serialize index: {e}")))?;

    // Build response with OCI-compliant headers
    let mut builder = oci_cors_headers(
        Response::builder()
            .status(http::StatusCode::OK)
            .header(http::header::CONTENT_TYPE, OCI_IMAGE_INDEX_MEDIA_TYPE)
            .header(http::header::CONTENT_LENGTH, body.len()),
        &[http::Method::GET],
    );

    // Only add OCI-Filters-Applied header when a filter was actually applied
    if query.artifact_type.is_some() {
        builder = builder.header(OCI_FILTERS_APPLIED, "artifactType");
    }

    let response = builder
        .body(Body::from(body))
        .map_err(|e| HttpError::for_internal_error(format!("Failed to build response: {e}")))?;

    Ok(response)
}
