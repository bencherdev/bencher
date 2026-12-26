//! OCI Tags Endpoint
//!
//! - GET /v2/<name>/tags/list - List tags for a repository

use bencher_oci_storage::OciError;
use bencher_schema::context::ApiContext;
use dropshot::{Body, HttpError, RequestContext};
use http::Response;
use serde::{Deserialize, Serialize};

use crate::auth::{check_oci_bandwidth, record_oci_bandwidth, validate_pull_access};
use crate::error::storage_error;
use crate::response::{APPLICATION_JSON, oci_cors_headers};
use crate::route::RepositoryPath;

/// Query parameters for tags list pagination
#[derive(Debug, Deserialize)]
pub struct TagsQuery {
    /// Number of tags to return (default: 100)
    pub n: Option<u32>,
    /// Last tag from previous response (for pagination)
    pub last: Option<String>,
}

/// Response for tags list
#[derive(Debug, Serialize)]
pub struct TagsListResponse {
    /// Repository name
    pub name: String,
    /// List of tags
    pub tags: Vec<String>,
}

/// Default number of tags to return when n is not specified
const DEFAULT_PAGE_SIZE: u32 = 100;

/// Maximum page size to prevent excessive resource usage
const MAX_PAGE_SIZE: u32 = 10_000;

/// List tags for a repository
///
/// Returns a list of the repository's own tags with optional pagination.
/// When more results are available, a `Link` header is included with a URL to fetch
/// the next page of results per the OCI Distribution Spec.
pub(crate) async fn tags_list(
    rqctx: RequestContext<ApiContext>,
    repository: RepositoryPath,
    query: TagsQuery,
) -> Result<Response<Body>, HttpError> {
    let context = rqctx.context();

    // Authenticate (public tokens restricted to unclaimed projects) and resolve project
    let name_str = repository.to_string();
    let project = validate_pull_access(&rqctx, &repository).await?;
    let project_uuid = project.uuid;

    // Check bandwidth limit before transfer
    let org_uuid = check_oci_bandwidth(context, &project).await?;

    // Get storage
    let storage = context.oci_storage();

    // Determine page size, clamped to [1, MAX_PAGE_SIZE]
    let page_size = query.n.unwrap_or(DEFAULT_PAGE_SIZE).clamp(1, MAX_PAGE_SIZE) as usize;

    // Validate the `last` cursor if provided
    let last_tag = if let Some(last) = &query.last {
        let _tag: bencher_oci_storage::Tag = last.parse().map_err(|_err| {
            crate::error::into_http_error(OciError::TagInvalid { tag: last.clone() })
        })?;
        Some(last.as_str())
    } else {
        None
    };

    // List tags with pagination handled at storage layer
    let result = storage
        .list_tags(
            repository.in_project(&project_uuid),
            Some(page_size),
            last_tag,
        )
        .await
        .map_err(storage_error)?;

    // Record metric
    #[cfg(feature = "otel")]
    bencher_otel::ApiMeter::increment(bencher_otel::ApiCounter::OciTagsList);

    let tags = result.tags;
    let has_more = result.has_more;

    // Check if we need to add Link header for pagination
    let link_header = if has_more {
        tags.last().map(|last_tag| {
            let n = page_size;
            format!(
                "</v2/{}/tags/list?n={}&last={}>; rel=\"next\"",
                name_str,
                n,
                urlencoding::encode(last_tag)
            )
        })
    } else {
        None
    };

    // Build response body
    let response_body = TagsListResponse {
        name: name_str,
        tags,
    };

    let body = serde_json::to_vec(&response_body)
        .map_err(|e| HttpError::for_internal_error(format!("Failed to serialize tags: {e}")))?;

    // Record bandwidth usage
    record_oci_bandwidth(context, org_uuid, body.len() as u64);

    // Build response with OCI-compliant headers
    let mut builder = oci_cors_headers(
        Response::builder()
            .status(http::StatusCode::OK)
            .header(http::header::CONTENT_TYPE, APPLICATION_JSON)
            .header(http::header::CONTENT_LENGTH, body.len()),
        &[http::Method::GET],
    );

    // Add Link header for pagination if there are more results
    if let Some(link) = link_header {
        builder = builder.header(http::header::LINK, link);
        builder = builder.header(http::header::ACCESS_CONTROL_EXPOSE_HEADERS, "Link");
    }

    let response = builder
        .body(Body::from(body))
        .map_err(|e| HttpError::for_internal_error(format!("Failed to build response: {e}")))?;

    Ok(response)
}
