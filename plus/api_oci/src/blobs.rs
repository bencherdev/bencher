//! OCI Blob Endpoints
//!
//! Handles both blob operations and upload start at `/v2/<name>/blobs/{ref}`:
//! - GET/HEAD/DELETE when `ref` is a digest (e.g., "sha256:abc...") - blob operations
//! - POST/PUT when `ref` is "uploads" - upload start operations
//!
//! Blobs belong to the project, so every repository of a project shares them.
//!
//! # Streaming Uploads
//!
//! All blob upload endpoints use `StreamingBody` to stream request data directly
//! to storage without buffering the entire body in memory. Per-endpoint
//! `request_body_max_bytes` is set to 10 GiB; the cumulative size limit is
//! enforced by `OciStorage::max_body_size()` at the storage layer.
//!
//! For large blobs, clients can also use chunked uploads:
//!
//! 1. `POST /v2/{name}/blobs/uploads` - Start an upload session
//! 2. `PATCH /v2/{name}/blobs/uploads/{session_id}` - Upload chunks (repeated)
//! 3. `PUT /v2/{name}/blobs/uploads/{session_id}?digest=...` - Complete the upload
//!
//! See the `uploads` module for chunked upload endpoints.

use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Instant;

use bencher_endpoint::StreamingBody;
use bencher_oci_storage::{BlobBody, Digest, OciError, PullTimer, UploadPhase, UploadPhaseTimer};
use bencher_schema::context::ApiContext;
use bytes::Bytes;
use dropshot::{Body, ClientErrorStatusCode, HttpError, RequestContext};
use http::Response;
use hyper::body::{Frame, SizeHint};
use serde::Deserialize;

/// Path segment distinguishing upload endpoints from blob digest endpoints.
pub const UPLOADS_REF: &str = "uploads";

use crate::auth::{
    check_oci_bandwidth, check_upload_bandwidth, record_oci_bandwidth, require_push_access,
    resolve_project, validate_pull_access, validate_push_access,
};
use crate::error::storage_error;
use crate::response::{
    APPLICATION_OCTET_STREAM, DOCKER_CONTENT_DIGEST, DOCKER_UPLOAD_UUID, oci_cors_headers,
};
use crate::route::RepositoryPath;
use crate::uploads::{UploadError, finish_phase};

/// Query parameters for upload start (optional mount)
#[derive(Debug, Deserialize)]
pub struct UploadStartQuery {
    /// Digest of blob to mount from another repository
    pub digest: Option<String>,
    /// Source repository for cross-repo mount
    pub from: Option<String>,
}

/// Query parameters for monolithic upload
#[derive(Debug, Deserialize)]
pub struct MonolithicUploadQuery {
    /// Expected digest of the complete blob
    pub digest: String,
}

/// Check if a blob exists
pub(crate) async fn blob_exists(
    rqctx: RequestContext<ApiContext>,
    repository: RepositoryPath,
    reference: String,
) -> Result<Response<Body>, HttpError> {
    let context = rqctx.context();

    // "uploads" is not a valid digest - return appropriate error
    if reference == UPLOADS_REF {
        return Err(HttpError::for_client_error(
            None,
            ClientErrorStatusCode::METHOD_NOT_ALLOWED,
            "HEAD not supported for uploads endpoint".to_owned(),
        ));
    }

    // Authenticate (optional for unclaimed projects) and resolve project
    let project = validate_pull_access(&rqctx, &repository).await?;
    let project_uuid = project.uuid;

    // Parse digest
    let digest: Digest = crate::error::parse_digest(&reference)?;

    // Get storage
    let storage = context.oci_storage();

    // Check if blob exists and get size
    let size = storage
        .get_blob_size(&project_uuid, &digest)
        .await
        .map_err(storage_error)?;

    // Build response with OCI-compliant headers (no body for HEAD)
    let response = oci_cors_headers(
        Response::builder()
            .status(http::StatusCode::OK)
            .header(http::header::CONTENT_TYPE, APPLICATION_OCTET_STREAM)
            .header(http::header::CONTENT_LENGTH, size)
            .header(DOCKER_CONTENT_DIGEST, digest.to_string()),
        &[http::Method::HEAD, http::Method::GET],
    )
    .body(Body::empty())
    .map_err(|e| HttpError::for_internal_error(format!("Failed to build response: {e}")))?;

    Ok(response)
}

/// Download a blob (GET)
///
/// Streams the blob content rather than loading it entirely into memory,
/// making this suitable for large container image layers.
pub(crate) async fn blob_get(
    rqctx: RequestContext<ApiContext>,
    repository: RepositoryPath,
    reference: String,
) -> Result<Response<Body>, HttpError> {
    let start = Instant::now();
    let context = rqctx.context();

    // "uploads" is not a valid digest - return appropriate error
    if reference == UPLOADS_REF {
        return Err(HttpError::for_client_error(
            None,
            ClientErrorStatusCode::METHOD_NOT_ALLOWED,
            "GET not supported for uploads endpoint without session ID".to_owned(),
        ));
    }

    // Authenticate (public tokens restricted to unclaimed projects) and resolve project
    let project = validate_pull_access(&rqctx, &repository).await?;
    let project_uuid = project.uuid;

    // Check bandwidth limit before transfer
    let org_uuid = check_oci_bandwidth(context, &project).await?;

    // Parse digest
    let digest: Digest = crate::error::parse_digest(&reference)?;

    // Get storage
    let storage = context.oci_storage();

    // Get blob as streaming body
    let (blob_body, size) = storage
        .get_blob_stream(&project_uuid, &digest)
        .await
        .map_err(storage_error)?;

    // Record bandwidth usage
    record_oci_bandwidth(context, org_uuid, size);

    // Record metric
    #[cfg(feature = "otel")]
    bencher_otel::ApiMeter::increment(bencher_otel::ApiCounter::OciBlobPull);
    let pull = PullTimer::new(start, size);

    // Build response with OCI-compliant headers and streaming body
    let response = oci_cors_headers(
        Response::builder()
            .status(http::StatusCode::OK)
            .header(http::header::CONTENT_TYPE, APPLICATION_OCTET_STREAM)
            .header(http::header::CONTENT_LENGTH, size)
            .header(DOCKER_CONTENT_DIGEST, digest.to_string()),
        &[http::Method::GET],
    )
    .body(Body::wrap(PullBody {
        body: blob_body,
        pull,
    }))
    .map_err(|e| HttpError::for_internal_error(format!("Failed to build response: {e}")))?;

    Ok(response)
}

/// Delete a blob (DELETE)
pub(crate) async fn blob_delete(
    rqctx: RequestContext<ApiContext>,
    repository: RepositoryPath,
    reference: String,
) -> Result<Response<Body>, HttpError> {
    let context = rqctx.context();

    // "uploads" is not a valid digest - return appropriate error
    if reference == UPLOADS_REF {
        return Err(HttpError::for_client_error(
            None,
            ClientErrorStatusCode::METHOD_NOT_ALLOWED,
            "DELETE not supported for uploads endpoint without session ID".to_owned(),
        ));
    }

    // Authenticate and apply rate limiting (delete requires push permission)
    require_push_access(&rqctx, &repository).await?;

    // Resolve project for stable storage paths
    let project = resolve_project(context, &repository.project).await?;
    let project_uuid = project.uuid;

    // Parse digest
    let digest: Digest = crate::error::parse_digest(&reference)?;

    // Get storage
    let storage = context.oci_storage();

    // Verify blob exists before deleting (S3 silently succeeds for missing objects)
    let exists = storage
        .blob_exists(&project_uuid, &digest)
        .await
        .map_err(storage_error)?;
    if !exists {
        return Err(crate::error::into_http_error(OciError::BlobUnknown {
            digest: digest.to_string(),
        }));
    }

    // Delete the blob
    storage
        .delete_blob(&project_uuid, &digest)
        .await
        .map_err(storage_error)?;

    // OCI spec requires 202 Accepted for DELETE
    let response = oci_cors_headers(
        Response::builder().status(http::StatusCode::ACCEPTED),
        &[http::Method::DELETE],
    )
    .body(Body::empty())
    .map_err(|e| HttpError::for_internal_error(format!("Failed to build response: {e}")))?;

    Ok(response)
}

/// Start a new blob upload (POST to /v2/<name>/blobs/uploads)
///
/// Authentication is optional for unclaimed projects.
/// If the project's organization is claimed, valid authentication with Create permission is required.
/// If the project doesn't exist and a slug is used, the project will be created automatically.
pub(crate) async fn upload_start(
    rqctx: RequestContext<ApiContext>,
    repository: RepositoryPath,
    reference: &str,
    query: UploadStartQuery,
) -> Result<Response<Body>, HttpError> {
    let context = rqctx.context();

    // POST is only valid when ref is "uploads"
    if reference != UPLOADS_REF {
        return Err(HttpError::for_client_error(
            None,
            ClientErrorStatusCode::METHOD_NOT_ALLOWED,
            "POST only supported for uploads endpoint".to_owned(),
        ));
    }

    // Validate push access and get or create the project
    let push_access = validate_push_access(&rqctx.log, &rqctx, &repository).await?;
    let repository_name = repository.with_project(&push_access.project.slug);
    let project_uuid = push_access.project.uuid;

    // Get storage
    let storage = context.oci_storage();

    // Check bandwidth limit before any potential data transfer (mount)
    let org_uuid = check_oci_bandwidth(context, &push_access.project).await?;

    // Handle cross-repository mount if requested
    if let (Some(digest_str), Some(from_name)) = (&query.digest, &query.from) {
        let digest: Digest = crate::error::parse_digest(digest_str)?;
        let from_repo: RepositoryPath = from_name.parse().map_err(|_err| {
            crate::error::into_http_error(OciError::NameInvalid {
                name: from_name.clone(),
            })
        })?;

        // Only attempt mount if caller has pull access to source repository.
        // If pull access is denied, fall through to normal upload
        // to avoid revealing whether the source repository exists.
        if let Ok(from_project) = validate_pull_access(&rqctx, &from_repo).await {
            // Try to mount the blob — fall through on failure
            if let Ok(true) = storage
                .mount_blob(&from_project.uuid, &project_uuid, &digest)
                .await
            {
                // Record bandwidth for the mounted blob
                if let Ok(size) = storage.get_blob_size(&project_uuid, &digest).await {
                    record_oci_bandwidth(context, org_uuid, size);
                }

                // Mount successful - return 201 Created
                let location = format!("/v2/{repository_name}/blobs/{digest}");
                let response = oci_cors_headers(
                    Response::builder()
                        .status(http::StatusCode::CREATED)
                        .header(http::header::LOCATION, location)
                        .header(DOCKER_CONTENT_DIGEST, digest.to_string()),
                    &[http::Method::POST],
                )
                .body(Body::empty())
                .map_err(|e| {
                    HttpError::for_internal_error(format!("Failed to build response: {e}"))
                })?;
                return Ok(response);
            }
        } else {
            slog::info!(rqctx.log, "Cross-repository mount access denied, falling through to upload";
                "from_repo" => %from_repo, "to_repo" => %repository, "digest" => %digest);
            #[cfg(feature = "sentry")]
            sentry::capture_message(
                &format!(
                    "OCI cross-repo mount denied: from={from_repo} to={repository} digest={digest}"
                ),
                sentry::Level::Warning,
            );
        }
    }

    // Start a new upload session
    let upload_id = storage
        .start_upload(&project_uuid)
        .await
        .map_err(storage_error)?;

    // Build 202 Accepted response
    let location = format!("/v2/{repository_name}/blobs/uploads/{upload_id}");
    let response = oci_cors_headers(
        Response::builder()
            .status(http::StatusCode::ACCEPTED)
            .header(http::header::LOCATION, location)
            .header(http::header::RANGE, "0-0")
            .header(DOCKER_UPLOAD_UUID, upload_id.to_string()),
        &[http::Method::POST],
    )
    .body(Body::empty())
    .map_err(|e| HttpError::for_internal_error(format!("Failed to build response: {e}")))?;

    Ok(response)
}

/// Monolithic upload (PUT to /v2/<name>/blobs/uploads?digest=...)
///
/// Uploads a complete blob in a single request. The request body is streamed
/// to storage incrementally, so memory usage is bounded by the server's part buffers
/// rather than the total blob size.
///
/// # Authentication
///
/// Authentication is optional for unclaimed projects.
/// If the project's organization is claimed, valid authentication with Create permission is required.
/// If the project doesn't exist and a slug is used, the project will be created automatically.
pub(crate) async fn upload_monolithic(
    rqctx: RequestContext<ApiContext>,
    repository: RepositoryPath,
    reference: &str,
    query: MonolithicUploadQuery,
    body: StreamingBody,
) -> Result<Response<Body>, HttpError> {
    let phase = UploadPhaseTimer::new(UploadPhase::Finalize);
    finish_phase(
        phase,
        put_blob(&rqctx, &repository, reference, query, body).await,
    )
}

async fn put_blob(
    rqctx: &RequestContext<ApiContext>,
    repository: &RepositoryPath,
    reference: &str,
    query: MonolithicUploadQuery,
    body: StreamingBody,
) -> Result<Response<Body>, UploadError> {
    let context = rqctx.context();

    // PUT with digest query param is only valid when ref is "uploads"
    if reference != UPLOADS_REF {
        return Err(HttpError::for_client_error(
            None,
            ClientErrorStatusCode::METHOD_NOT_ALLOWED,
            "PUT only supported for uploads endpoint".to_owned(),
        )
        .into());
    }

    // Validate push access and get or create the project
    let push_access = validate_push_access(&rqctx.log, rqctx, repository).await?;
    let repository_name = repository.with_project(&push_access.project.slug);
    let project_uuid = push_access.project.uuid;

    // Check bandwidth limit before transfer
    let (org_uuid, owner) = check_upload_bandwidth(context, &push_access.project).await?;

    // Get storage
    let storage = context.oci_storage();

    // Parse digest
    let expected_digest: Digest = crate::error::parse_digest(&query.digest)?;

    let body = body.read(rqctx).await?;

    // Start upload, stream data, and complete in one operation
    let upload_id = storage
        .start_upload(&project_uuid)
        .await
        .map_err(storage_error)?;
    let session = storage
        .upload_session(&upload_id, &project_uuid)
        .await
        .map_err(storage_error)?;

    // Stream body to storage (storage enforces max_body_size incrementally)
    let completed = match storage
        .complete_upload_body(session, owner, &expected_digest, body.into_stream())
        .await
    {
        Ok(completed) => completed,
        Err(e) => {
            // Best-effort cleanup of the orphaned upload session
            if let Err(cancel_err) = storage.cancel_upload(&upload_id).await {
                slog::info!(rqctx.log, "Failed to cancel upload session on error"; "upload_id" => %upload_id, "error" => %cancel_err);
            }
            return Err(UploadError::from(e));
        },
    };
    let actual_digest: Digest = completed.digest;

    // Record bandwidth usage
    record_oci_bandwidth(context, org_uuid, completed.received);

    // Record metric
    #[cfg(feature = "otel")]
    bencher_otel::ApiMeter::increment(bencher_otel::ApiCounter::OciBlobPush);

    // Build 201 Created response
    let location = format!("/v2/{repository_name}/blobs/{actual_digest}");
    let response = oci_cors_headers(
        Response::builder()
            .status(http::StatusCode::CREATED)
            .header(http::header::LOCATION, location)
            .header(DOCKER_CONTENT_DIGEST, actual_digest.to_string()),
        &[http::Method::PUT],
    )
    .body(Body::empty())
    .map_err(|e| HttpError::for_internal_error(format!("Failed to build response: {e}")))?;

    Ok(response)
}

/// A blob GET body that records its pull when it is dropped.
struct PullBody {
    body: BlobBody,
    pull: PullTimer,
}

impl hyper::body::Body for PullBody {
    type Data = Bytes;
    type Error = <BlobBody as hyper::body::Body>::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Self::Error>>> {
        let polled = Pin::new(&mut self.body).poll_frame(cx);
        if let Poll::Ready(Some(Ok(frame))) = &polled
            && let Some(data) = frame.data_ref()
        {
            self.pull.sent(data.len());
        }
        polled
    }

    fn is_end_stream(&self) -> bool {
        self.body.is_end_stream()
    }

    fn size_hint(&self) -> SizeHint {
        self.body.size_hint()
    }
}
