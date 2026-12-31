//! OCI Upload Session Endpoints
//!
//! Handles upload session operations at `/v2/<name>/blobs/{ref}/{session_id}`.
//! The `ref` parameter must be "uploads" for these endpoints.
//!
//! - GET - Get upload status
//! - PATCH - Upload chunk
//! - PUT - Complete upload
//! - DELETE - Cancel upload
//!
//! # Chunked Upload Flow
//!
//! For large blobs that would exceed server memory limits with monolithic uploads,
//! use the chunked upload flow:
//!
//! 1. Start a session: `POST /v2/{name}/blobs/uploads` (requires authentication)
//! 2. Upload chunks: `PATCH /v2/{name}/blobs/uploads/{session_id}` (repeated)
//! 3. Complete: `PUT /v2/{name}/blobs/uploads/{session_id}?digest=sha256:...`
//!
//! Each request body streams into a multipart upload in parts as it arrives, so
//! memory is bounded by the server's part buffers rather than the blob size, and
//! each request commits once, at its end. Clients can use any chunk size they prefer.
//!
//! # Authentication
//!
//! These endpoints do NOT require Bearer token authentication.
//! The session ID itself serves as authentication - it can only be obtained
//! by authenticating to POST /v2/{name}/blobs/uploads/, and session IDs
//! are unguessable UUIDs. This matches OCI spec behavior and is required
//! for conformance test compatibility.

use crate::auth::{
    apply_public_rate_limit, check_upload_bandwidth, record_oci_bandwidth, resolve_project,
};
use crate::blobs::UPLOADS_REF;
use crate::error::storage_error;
use crate::response::{DOCKER_CONTENT_DIGEST, DOCKER_UPLOAD_UUID, oci_cors_headers};
use crate::route::RepositoryPath;
use bencher_endpoint::StreamingBody;
use bencher_json::ProjectUuid;
use bencher_json::oci::{OCI_ERROR_BLOB_UPLOAD_INVALID, OCI_ERROR_BLOB_UPLOAD_UNKNOWN};
use bencher_oci_storage::{
    Digest, OciStorageError, PhaseOutcome, UploadId, UploadPhase, UploadPhaseTimer, UploadSession,
    UploadWriteError,
};
use bencher_schema::{context::ApiContext, model::project::QueryProject};
use dropshot::{Body, ClientErrorStatusCode, HttpError, RequestContext};
use http::Response;
use serde::Deserialize;

/// Query parameters for upload completion
#[derive(Debug, Deserialize)]
pub struct UploadCompleteQuery {
    /// Expected digest of the complete blob
    pub digest: String,
}

/// Validate that the reference is "uploads"
fn validate_uploads_ref(reference: &str) -> Result<(), HttpError> {
    if reference != UPLOADS_REF {
        return Err(HttpError::for_client_error(
            Some(OCI_ERROR_BLOB_UPLOAD_UNKNOWN.to_owned()),
            ClientErrorStatusCode::NOT_FOUND,
            format!("Invalid path: expected 'uploads', got '{reference}'"),
        ));
    }
    Ok(())
}

/// Format a Range header value for upload progress.
///
/// Per OCI spec, Range is `0-0` when empty, or `0-{size-1}` when data exists.
fn format_upload_range(size: u64) -> String {
    if size > 0 {
        format!("0-{}", size - 1)
    } else {
        "0-0".to_owned()
    }
}

/// A failed upload request, with a failure of its request body kept apart.
pub(crate) enum UploadError {
    /// The request body failed part way, as it does when the client goes away.
    Body(HttpError),
    Request(HttpError),
}

impl From<HttpError> for UploadError {
    fn from(error: HttpError) -> Self {
        Self::Request(error)
    }
}

impl From<UploadError> for HttpError {
    fn from(error: UploadError) -> Self {
        match error {
            UploadError::Body(error) | UploadError::Request(error) => error,
        }
    }
}

impl From<UploadWriteError<HttpError>> for UploadError {
    fn from(error: UploadWriteError<HttpError>) -> Self {
        match error {
            UploadWriteError::Body(error) => Self::Body(error),
            UploadWriteError::Storage(error) => Self::Request(storage_error(error)),
        }
    }
}

/// The upload that a request names, and its project
///
/// The session ID is the credential, so no answer before it is verified depends on the project.
/// A missing project has no session, so it answers as a project without this one.
async fn open_session(
    context: &ApiContext,
    repository: &RepositoryPath,
    upload_id: &UploadId,
) -> Result<(QueryProject, UploadSession), HttpError> {
    let project = resolve_project(context, &repository.project).await.ok();
    let project_uuid = project
        .as_ref()
        .map_or_else(ProjectUuid::new, |project| project.uuid);
    let session = context
        .oci_storage()
        .upload_session(upload_id, &project_uuid)
        .await
        .map_err(storage_error)?;
    project
        .map(|project| (project, session))
        .ok_or_else(|| storage_error(OciStorageError::UploadNotFound(upload_id.to_string())))
}

/// Get upload status
pub(crate) async fn upload_status(
    rqctx: RequestContext<ApiContext>,
    repository: RepositoryPath,
    reference: &str,
    session_id: &str,
) -> Result<Response<Body>, HttpError> {
    let context = rqctx.context();
    validate_uploads_ref(reference)?;

    // No Bearer auth required - session ID serves as authentication
    // (obtained only via authenticated POST to start upload)

    // Apply public rate limiting based on IP
    apply_public_rate_limit(&rqctx.log, context, &rqctx)?;

    let repository_name = repository.to_string();

    // Parse upload ID
    let upload_id: UploadId = crate::error::parse_upload_id(session_id)?;

    // Load the upload, which must belong to this project
    let (_project, session) = open_session(context, &repository, &upload_id).await?;
    let size = session.offset();

    // Build 204 No Content response with Range header (OCI spec)
    let location = format!("/v2/{repository_name}/blobs/uploads/{upload_id}");

    let response = oci_cors_headers(
        Response::builder()
            .status(http::StatusCode::NO_CONTENT)
            .header(http::header::LOCATION, location)
            .header(http::header::RANGE, format_upload_range(size))
            .header(DOCKER_UPLOAD_UUID, upload_id.to_string()),
        &[http::Method::GET],
    )
    .body(Body::empty())
    .map_err(|e| HttpError::for_internal_error(format!("Failed to build response: {e}")))?;

    Ok(response)
}

/// Upload a chunk of data
///
/// Appends a chunk of data to an in-progress upload session. This is the recommended
/// approach for large blobs, as the chunk streams into storage as it arrives rather
/// than buffering the entire blob in memory.
///
/// Clients can call this endpoint multiple times to upload a blob in pieces, then
/// call `PUT /v2/<name>/blobs/uploads/{session_id}?digest=...` to complete the upload.
///
/// The `Content-Range` header is optional but recommended - if provided, the server
/// validates that the chunk starts at the expected offset.
pub(crate) async fn upload_chunk(
    rqctx: RequestContext<ApiContext>,
    repository: RepositoryPath,
    reference: &str,
    session_id: &str,
    body: StreamingBody,
) -> Result<Response<Body>, HttpError> {
    let phase = UploadPhaseTimer::new(UploadPhase::Patch);
    finish_phase(
        phase,
        append_chunk(&rqctx, &repository, reference, session_id, body).await,
    )
}

async fn append_chunk(
    rqctx: &RequestContext<ApiContext>,
    repository: &RepositoryPath,
    reference: &str,
    session_id: &str,
    body: StreamingBody,
) -> Result<Response<Body>, UploadError> {
    let context = rqctx.context();
    validate_uploads_ref(reference)?;

    // No Bearer auth required - session ID serves as authentication
    // (obtained only via authenticated POST to start upload)

    // Apply public rate limiting based on IP
    apply_public_rate_limit(&rqctx.log, context, rqctx)?;

    let repository_name = repository.to_string();

    // Parse upload ID
    let upload_id: UploadId = crate::error::parse_upload_id(session_id)?;

    // Load the upload, which must belong to this project, for its committed size
    let (project, session) = open_session(context, repository, &upload_id).await?;
    let current_size = session.offset();

    // Check bandwidth limit before transfer
    let (org_uuid, owner) = check_upload_bandwidth(context, &project).await?;

    // Get storage
    let storage = context.oci_storage();

    // Checked before the body is read, so a chunk that does not fit leaves the upload as it is.
    let expected_len = if let Some(content_range) =
        rqctx.request.headers().get(http::header::CONTENT_RANGE)
        && let Ok(content_range) = content_range.to_str()
    {
        chunk_len(content_range, current_size).map_err(|DoesNotContinue| {
            range_not_satisfiable(
                &repository_name,
                &upload_id,
                current_size,
                format!(
                    "Content-Range {content_range} does not continue the upload at {current_size}"
                ),
            )
        })?
    } else {
        None
    };

    let body = body.read(rqctx).await?;

    // Stream body to storage (storage enforces max_body_size incrementally)
    let appended = storage
        .append_upload_body(session, owner, body.into_stream())
        .await?;
    let new_size = appended.offset;

    // Record bandwidth usage for this chunk, with what the upload stored again for it
    let stored = appended.received.saturating_add(appended.restored);
    record_oci_bandwidth(context, org_uuid, stored);

    // Post-stream validation: verify bytes received matches Content-Range expected length.
    // Note: Data has already been appended to the upload session at this point.
    // This is intentional — the Range header in the 416 response reflects the
    // actual upload state, allowing the client to resume from the correct offset.
    // This matches spec-compliant registries (Zot, olareg) per OCI distribution-spec.
    // A chunk that lost the commit to another request is not in the upload, and the
    // Range header gives the size the other request committed.
    let length_mismatch = expected_len.is_some_and(|expected| appended.received != expected);
    if !appended.committed || length_mismatch {
        let message = if let Some(expected) = expected_len
            && appended.committed
        {
            format!(
                "Received {} bytes, but Content-Range has {expected}",
                appended.received
            )
        } else {
            format!("Another request committed the upload first, at {new_size} bytes")
        };
        return Err(range_not_satisfiable(&repository_name, &upload_id, new_size, message).into());
    }

    // Build 202 Accepted response
    let location = format!("/v2/{repository_name}/blobs/uploads/{upload_id}");

    let response = oci_cors_headers(
        Response::builder()
            .status(http::StatusCode::ACCEPTED)
            .header(http::header::LOCATION, location)
            .header(http::header::RANGE, format_upload_range(new_size))
            .header(DOCKER_UPLOAD_UUID, upload_id.to_string()),
        &[http::Method::PATCH],
    )
    .body(Body::empty())
    .map_err(|e| HttpError::for_internal_error(format!("Failed to build response: {e}")))?;

    Ok(response)
}

/// A `Content-Range` that names no chunk at the end of the upload.
#[derive(Debug, PartialEq, Eq)]
struct DoesNotContinue;

/// The length that a chunk's `Content-Range` gives it, which has to start at the upload's `offset`.
/// A header with no `-` gives none, and is ignored.
///
/// It is the standard `bytes start-end/total`, whose total may be `*`, or the `start-end` of the OCI
/// spec.
fn chunk_len(content_range: &str, offset: u64) -> Result<Option<u64>, DoesNotContinue> {
    let range = content_range
        .strip_prefix("bytes ")
        .unwrap_or(content_range);
    let range = range.split_once('/').map_or(range, |(range, _)| range);
    let Some((start, end)) = range.split_once('-') else {
        return Ok(None);
    };
    let (Ok(start), Ok(end)) = (start.parse::<u64>(), end.parse::<u64>()) else {
        return Err(DoesNotContinue);
    };
    if start != offset {
        return Err(DoesNotContinue);
    }
    end.checked_sub(start)
        .and_then(|last| last.checked_add(1))
        .map(Some)
        .ok_or(DoesNotContinue)
}

/// A 416 for a chunk that does not fit its Content-Range or that lost the commit to another
/// request, with the upload's Location and Range per the OCI spec, so the client can resume
/// from what the upload holds.
fn range_not_satisfiable(
    repository_name: &str,
    upload_id: &UploadId,
    size: u64,
    message: String,
) -> HttpError {
    let headers = match oci_cors_headers(
        Response::builder()
            .header(
                http::header::LOCATION,
                format!("/v2/{repository_name}/blobs/uploads/{upload_id}"),
            )
            .header(http::header::RANGE, format_upload_range(size))
            .header(DOCKER_UPLOAD_UUID, upload_id.to_string()),
        &[http::Method::PATCH],
    )
    .body(())
    {
        Ok(response) => response.into_parts().0.headers,
        Err(e) => return HttpError::for_internal_error(format!("Failed to build response: {e}")),
    };
    HttpError {
        status_code: ClientErrorStatusCode::RANGE_NOT_SATISFIABLE.into(),
        error_code: Some(OCI_ERROR_BLOB_UPLOAD_INVALID.to_owned()),
        external_message: message.clone(),
        internal_message: message,
        headers: Some(Box::new(headers)),
    }
}

/// Complete an upload (with digest verification)
pub(crate) async fn upload_complete(
    rqctx: RequestContext<ApiContext>,
    repository: RepositoryPath,
    reference: &str,
    session_id: &str,
    query: UploadCompleteQuery,
    body: StreamingBody,
) -> Result<Response<Body>, HttpError> {
    let phase = UploadPhaseTimer::new(UploadPhase::Finalize);
    finish_phase(
        phase,
        complete_upload(&rqctx, &repository, reference, session_id, query, body).await,
    )
}

async fn complete_upload(
    rqctx: &RequestContext<ApiContext>,
    repository: &RepositoryPath,
    reference: &str,
    session_id: &str,
    query: UploadCompleteQuery,
    body: StreamingBody,
) -> Result<Response<Body>, UploadError> {
    let context = rqctx.context();
    validate_uploads_ref(reference)?;

    // No Bearer auth required - session ID serves as authentication
    // (obtained only via authenticated POST to start upload)

    // Apply public rate limiting based on IP
    apply_public_rate_limit(&rqctx.log, context, rqctx)?;

    let repository_name = repository.to_string();

    // Parse upload ID and expected digest
    let upload_id: UploadId = crate::error::parse_upload_id(session_id)?;
    let expected_digest: Digest = crate::error::parse_digest(&query.digest)?;

    // Load the upload, which must belong to this project
    let (project, session) = open_session(context, repository, &upload_id).await?;

    // Check bandwidth limit before transfer
    let (org_uuid, owner) = check_upload_bandwidth(context, &project).await?;

    // Get storage
    let storage = context.oci_storage();

    let body = body.read(rqctx).await?;

    // Stream optional final data to storage and complete with digest verification.
    // On error, cancel the upload session to avoid orphaned state: a session
    // past its digest check is left for a retry to finish, and a session whose
    // body stalled, or found too many others on their way, is left for the
    // client to send the same request again.
    let completed = match storage
        .complete_upload_body(session, owner, &expected_digest, body.into_stream())
        .await
    {
        Ok(completed) => completed,
        Err(e) => {
            let status = match &e {
                UploadWriteError::Body(e) => e.status_code.as_status(),
                UploadWriteError::Storage(e) => e.status_code(),
            };
            let is_sent_again = matches!(
                status,
                http::StatusCode::REQUEST_TIMEOUT | http::StatusCode::SERVICE_UNAVAILABLE
            );
            // Best-effort cleanup of the orphaned upload session
            if !is_sent_again && let Err(cancel_err) = storage.cancel_upload(&upload_id).await {
                slog::info!(rqctx.log, "Failed to cancel upload session on error"; "upload_id" => %upload_id, "error" => %cancel_err);
            }
            return Err(e.into());
        },
    };
    let actual_digest: Digest = completed.digest;

    // Record bandwidth usage for the final chunk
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

/// Cancel an upload
pub(crate) async fn upload_cancel(
    rqctx: RequestContext<ApiContext>,
    repository: RepositoryPath,
    reference: &str,
    session_id: &str,
) -> Result<Response<Body>, HttpError> {
    let context = rqctx.context();
    validate_uploads_ref(reference)?;

    // No Bearer auth required - session ID serves as authentication
    // (obtained only via authenticated POST to start upload)

    // Apply public rate limiting based on IP
    apply_public_rate_limit(&rqctx.log, context, &rqctx)?;

    // Parse upload ID
    let upload_id: UploadId = crate::error::parse_upload_id(session_id)?;

    // Validate upload belongs to this project
    let (_project, _session) = open_session(context, &repository, &upload_id).await?;

    // Cancel the upload
    context
        .oci_storage()
        .cancel_upload(&upload_id)
        .await
        .map_err(storage_error)?;

    // OCI spec requires 202 Accepted for DELETE (or 204 No Content)
    let response = oci_cors_headers(
        Response::builder().status(http::StatusCode::ACCEPTED),
        &[http::Method::DELETE],
    )
    .body(Body::empty())
    .map_err(|e| HttpError::for_internal_error(format!("Failed to build response: {e}")))?;

    Ok(response)
}

/// Records an upload phase with the outcome of its response, and hands the response on.
pub(crate) fn finish_phase(
    phase: UploadPhaseTimer,
    response: Result<Response<Body>, UploadError>,
) -> Result<Response<Body>, HttpError> {
    let outcome = match &response {
        Ok(response) => {
            if response.status().is_success() {
                PhaseOutcome::Ok
            } else {
                PhaseOutcome::Error
            }
        },
        Err(UploadError::Body(_)) => PhaseOutcome::Aborted,
        Err(UploadError::Request(_)) => PhaseOutcome::Error,
    };
    phase.finish(outcome);
    response.map_err(HttpError::from)
}

#[cfg(test)]
mod tests {
    use hegel::TestCase;
    use hegel::generators as gs;

    use super::{DoesNotContinue, chunk_len};

    const MAX: u64 = u64::MAX;

    // Kills a chunk taken where the upload does not end, one whose range ends before it starts, a
    // length that is off by 1, a length past 64 bits, and a form of the header that reads otherwise.
    #[hegel::test]
    #[hegel::explicit_test_case(offset = 0_u64, start = 0_u64, end = MAX, form = "{}")]
    #[hegel::explicit_test_case(offset = 0_u64, start = 0_u64, end = MAX - 1, form = "{}")]
    #[hegel::explicit_test_case(offset = 9_u64, start = 9_u64, end = 8_u64, form = "{}")]
    #[hegel::explicit_test_case(offset = 9_u64, start = 9_u64, end = 9_u64, form = "bytes {}/*")]
    #[hegel::explicit_test_case(offset = 9_u64, start = 8_u64, end = 20_u64, form = "{}")]
    #[hegel::explicit_test_case(offset = 9_u64, start = 10_u64, end = 20_u64, form = "{}")]
    fn property_a_chunk_has_the_length_of_its_range_at_the_end_of_the_upload(tc: TestCase) {
        let number = || {
            hegel::one_of!(
                gs::integers::<u64>().max_value(3),
                gs::integers::<u64>(),
                gs::integers::<u64>().min_value(MAX - 3)
            )
        };
        let offset = tc.draw(number());
        let start = tc.draw(hegel::one_of!(gs::just(offset), number()));
        let end = tc.draw(number());
        let form = tc.draw(gs::sampled_from(vec![
            "{}",
            "{}/20",
            "bytes {}",
            "bytes {}/*",
            "bytes {}/20",
        ]));

        let content_range = form.replace("{}", &format!("{start}-{end}"));
        let len = u64::try_from(i128::from(end) - i128::from(start) + 1);
        let expected = match len {
            Ok(len) if start == offset && len > 0 => Ok(Some(len)),
            Ok(_) | Err(_) => Err(DoesNotContinue),
        };
        assert_eq!(
            chunk_len(&content_range, offset),
            expected,
            "{content_range} at {offset}"
        );
    }

    // Kills a range of which only 1 side has to be a number, and a refusal of a header that names no
    // range, which was always taken.
    #[test]
    fn a_range_is_2_numbers() {
        for content_range in ["garbage-value", "0-abc", "abc-10", "0-", "-10", "-"] {
            assert_eq!(
                chunk_len(content_range, 0),
                Err(DoesNotContinue),
                "{content_range}"
            );
        }
        for content_range in ["", "10", "garbage", "bytes */10"] {
            assert_eq!(chunk_len(content_range, 0), Ok(None), "{content_range}");
        }
    }
}
