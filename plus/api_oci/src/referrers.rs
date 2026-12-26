//! OCI Referrers API Endpoint
//!
//! - GET /v2/<name>/referrers/<digest> - List referrers to a manifest
//!
//! Returns an image index containing descriptors of manifests that reference
//! the specified digest via their `subject` field.

use bencher_json::oci::{OCI_IMAGE_INDEX_MEDIA_TYPE, OciImageIndex, OciManifestDescriptor};
use bencher_oci_storage::{Digest, ListReferrersResult};
use bencher_schema::context::ApiContext;
use dropshot::{Body, HttpError, RequestContext};
use http::Response;
use serde::Deserialize;

use crate::auth::{check_oci_bandwidth, record_oci_bandwidth, validate_pull_access};
use crate::error::storage_error;
use crate::response::{OCI_FILTERS_APPLIED, oci_cors_headers};
use crate::route::RepositoryPath;

/// Query parameters for referrers endpoint
#[derive(Debug, Deserialize)]
pub struct ReferrersQuery {
    /// Filter by artifact type
    #[serde(rename = "artifactType")]
    pub artifact_type: Option<String>,
    /// Last referrer the previous page read (for pagination)
    pub last: Option<String>,
}

/// List referrers to a manifest
///
/// Returns an image index containing descriptors of a page of the manifests that
/// reference the specified digest via their `subject` field. Referrers
/// belong to the project, so every repository of it lists the same ones.
/// When more follow, a `Link` header is included with a URL to fetch
/// the next page of results per the OCI Distribution Spec.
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

    // Check bandwidth limit before transfer
    let org_uuid = check_oci_bandwidth(context, &project).await?;

    // Parse digest and the `last` cursor if provided
    let digest: Digest = crate::error::parse_digest(digest)?;
    let ReferrersQuery {
        artifact_type,
        last,
    } = query;
    let last = last
        .as_deref()
        .map(crate::error::parse_digest)
        .transpose()?;

    // Get storage
    let storage = context.oci_storage();

    // Get a page of referrers from storage
    let ListReferrersResult {
        referrers,
        next,
        size,
    } = storage
        .list_referrers(
            &project_uuid,
            &digest,
            artifact_type.as_deref(),
            last.as_ref(),
        )
        .await
        .map_err(storage_error)?;

    // Record bandwidth usage: the stored bytes, since the filter drops referrers once they are read
    record_oci_bandwidth(context, org_uuid, size);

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
    if artifact_type.is_some() {
        builder = builder.header(OCI_FILTERS_APPLIED, "artifactType");
    }

    // Add Link header for pagination if there are more results
    if let Some(next) = next {
        let filter = artifact_type.map_or_default(|artifact_type| {
            format!("artifactType={}&", urlencoding::encode(&artifact_type))
        });
        let link = format!(
            "</v2/{repository}/referrers/{digest}?{filter}last={}>; rel=\"next\"",
            urlencoding::encode(next.as_str())
        );
        builder = builder.header(http::header::LINK, link);
        builder = builder.header(http::header::ACCESS_CONTROL_EXPOSE_HEADERS, "Link");
    }

    let response = builder
        .body(Body::from(body))
        .map_err(|e| HttpError::for_internal_error(format!("Failed to build response: {e}")))?;

    Ok(response)
}
