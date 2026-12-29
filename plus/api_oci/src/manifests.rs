//! OCI Manifest Endpoints
//!
//! - HEAD /v2/<name>/manifests/<reference> - Check manifest existence
//! - GET /v2/<name>/manifests/<reference> - Download manifest
//! - PUT /v2/<name>/manifests/<reference> - Upload manifest
//! - DELETE /v2/<name>/manifests/<reference> - Delete manifest
//!
//! Manifests belong to the project, so a digest resolves through every repository of it.
//! Tags belong to the repository, and so does the link that a push writes as its hold.

use std::pin::pin;

use bencher_endpoint::StreamingBody;
use bencher_json::oci::Manifest;
use bencher_oci_storage::{
    Digest, MAX_CONCURRENCY, OciError, OciStorage, ProjectUuid, Reference, Repository,
};
use bencher_schema::context::ApiContext;
use bytes::{Bytes, BytesMut};
use dropshot::{Body, HttpError, RequestContext};
use futures::stream::{self, TryStreamExt as _};
use http::Response;

use crate::auth::{
    check_oci_bandwidth, record_oci_bandwidth, require_push_access, resolve_project,
    validate_pull_access, validate_push_access,
};
use crate::error::storage_error;
use crate::response::{DOCKER_CONTENT_DIGEST, OCI_SUBJECT, oci_cors_headers};
use crate::route::RepositoryPath;

/// Parse a reference string, returning the correct OCI error code on failure.
///
/// Per the OCI Distribution Spec, an invalid digest should return `DIGEST_INVALID`
/// and an invalid tag should return `TAG_INVALID` — not `MANIFEST_UNKNOWN` (which
/// is a 404 for a well-formed reference that simply doesn't exist).
fn parse_reference(reference: &str) -> Result<Reference, HttpError> {
    reference.parse().map_err(|_err| {
        if reference.contains(':') {
            crate::error::into_http_error(OciError::DigestInvalid {
                digest: reference.to_owned(),
            })
        } else {
            crate::error::into_http_error(OciError::TagInvalid {
                tag: reference.to_owned(),
            })
        }
    })
}

/// Parse a reference for pull (HEAD/GET) operations.
///
/// For read operations, an unparseable reference simply means the manifest doesn't
/// exist — return 404 `MANIFEST_UNKNOWN` instead of 400 `TAG_INVALID`/`DIGEST_INVALID`.
/// This matches OCI Distribution Spec conformance expectations.
fn parse_reference_for_pull(reference: &str) -> Result<Reference, HttpError> {
    reference.parse().map_err(|_err| {
        crate::error::into_http_error(OciError::ManifestUnknown {
            reference: reference.to_owned(),
        })
    })
}

/// Resolve a reference (tag or digest) to a digest: a tag in its repository, a digest in its project
async fn resolve_reference(
    storage: &OciStorage,
    repository: Repository<'_>,
    reference: &Reference,
) -> Result<Digest, HttpError> {
    match reference {
        Reference::Digest(d) => Ok(d.clone()),
        Reference::Tag(t) => storage
            .resolve_tag(repository, t)
            .await
            .map_err(storage_error),
    }
}

/// Check if a manifest exists
pub(crate) async fn manifest_exists(
    rqctx: RequestContext<ApiContext>,
    repository: RepositoryPath,
    reference: String,
) -> Result<Response<Body>, HttpError> {
    let context = rqctx.context();

    // Authenticate (optional for unclaimed projects) and resolve project
    let project = validate_pull_access(&rqctx, &repository).await?;
    let project_uuid = project.uuid;

    // Check bandwidth limit before the read
    let org_uuid = check_oci_bandwidth(context, &project).await?;

    // Parse reference (pull operation: unparseable → 404 MANIFEST_UNKNOWN)
    let reference = parse_reference_for_pull(&reference)?;

    // Get storage
    let storage = context.oci_storage();

    // Resolve the reference to a digest
    let digest =
        resolve_reference(storage, repository.in_project(&project_uuid), &reference).await?;

    // Get manifest to check existence and get size
    let manifest = storage
        .get_manifest_by_digest(&project_uuid, &digest)
        .await
        .map_err(storage_error)?;

    // Record bandwidth usage: the answer has no body, but its media type takes the whole manifest
    record_oci_bandwidth(context, org_uuid, manifest.len() as u64);

    // Determine content type from typed manifest
    let parsed = Manifest::from_bytes(&manifest).map_err(|e| {
        HttpError::for_internal_error(format!("Failed to parse stored manifest: {e}"))
    })?;
    let content_type = parsed.media_type().to_owned();

    // Build response with OCI-compliant headers (no body for HEAD)
    let response = oci_cors_headers(
        Response::builder()
            .status(http::StatusCode::OK)
            .header(http::header::CONTENT_TYPE, content_type)
            .header(http::header::CONTENT_LENGTH, manifest.len())
            .header(DOCKER_CONTENT_DIGEST, digest.to_string()),
        &[http::Method::HEAD, http::Method::GET],
    )
    .body(Body::empty())
    .map_err(|e| HttpError::for_internal_error(format!("Failed to build response: {e}")))?;

    Ok(response)
}

/// Download a manifest
pub(crate) async fn manifest_get(
    rqctx: RequestContext<ApiContext>,
    repository: RepositoryPath,
    reference: String,
) -> Result<Response<Body>, HttpError> {
    let context = rqctx.context();

    // Authenticate (public tokens restricted to unclaimed projects) and resolve project
    let project = validate_pull_access(&rqctx, &repository).await?;
    let project_uuid = project.uuid;

    // Check bandwidth limit before transfer
    let org_uuid = check_oci_bandwidth(context, &project).await?;

    // Parse reference (pull operation: unparseable → 404 MANIFEST_UNKNOWN)
    let reference = parse_reference_for_pull(&reference)?;

    // Get storage
    let storage = context.oci_storage();

    // Resolve the reference to a digest
    let digest =
        resolve_reference(storage, repository.in_project(&project_uuid), &reference).await?;

    // Get manifest content
    let manifest = storage
        .get_manifest_by_digest(&project_uuid, &digest)
        .await
        .map_err(storage_error)?;

    // Record bandwidth usage
    record_oci_bandwidth(context, org_uuid, manifest.len() as u64);

    // Record metric
    #[cfg(feature = "otel")]
    bencher_otel::ApiMeter::increment(bencher_otel::ApiCounter::OciManifestPull);

    // Determine content type from typed manifest
    let parsed = Manifest::from_bytes(&manifest).map_err(|e| {
        HttpError::for_internal_error(format!("Failed to parse stored manifest: {e}"))
    })?;
    let content_type = parsed.media_type().to_owned();

    // Build response with OCI-compliant headers
    let response = oci_cors_headers(
        Response::builder()
            .status(http::StatusCode::OK)
            .header(http::header::CONTENT_TYPE, content_type)
            .header(http::header::CONTENT_LENGTH, manifest.len())
            .header(DOCKER_CONTENT_DIGEST, digest.to_string()),
        &[http::Method::GET],
    )
    .body(Body::from(manifest))
    .map_err(|e| HttpError::for_internal_error(format!("Failed to build response: {e}")))?;

    Ok(response)
}

/// Upload a manifest
///
/// Authentication is optional for unclaimed projects.
/// If the project's organization is claimed, valid authentication with Create permission is required.
/// If the project doesn't exist and a slug is used, the project will be created automatically.
pub(crate) async fn manifest_put(
    rqctx: RequestContext<ApiContext>,
    repository: RepositoryPath,
    reference: String,
    body: StreamingBody,
) -> Result<Response<Body>, HttpError> {
    let context = rqctx.context();

    // Validate push access and get or create the project
    let push_access = validate_push_access(&rqctx.log, &rqctx, &repository).await?;
    let repository_name = repository.with_project(&push_access.project.slug);
    let project_uuid = push_access.project.uuid;

    // Check bandwidth limit before transfer
    let org_uuid = check_oci_bandwidth(context, &push_access.project).await?;

    // Parse reference
    let reference = parse_reference(&reference)?;

    let body = read_body(&rqctx, body).await?;
    let body_bytes = body.as_ref();

    // Get storage and enforce max body size
    let storage = context.oci_storage();
    let max = storage.max_body_size();
    if body_bytes.len() as u64 > max {
        return Err(crate::error::payload_too_large(
            body_bytes.len() as u64,
            max,
        ));
    }

    // Determine tag from reference (if it's a tag)
    let tag = match &reference {
        Reference::Tag(t) => Some(t),
        Reference::Digest(_) => None,
    };

    // Parse and validate manifest using typed schemas
    let parsed_manifest = Manifest::from_bytes(body_bytes).map_err(|e| {
        crate::error::into_http_error(OciError::ManifestInvalid(format!("Invalid manifest: {e}")))
    })?;

    // Validate Content-Type header matches manifest mediaType if present
    if let Some(content_type) = rqctx.request.headers().get(http::header::CONTENT_TYPE)
        && let Ok(ct_str) = content_type.to_str()
    {
        let manifest_media_type = parsed_manifest.media_type();
        let ct_base = ct_str.split(';').next().unwrap_or(ct_str).trim();
        if ct_base != manifest_media_type {
            return Err(crate::error::into_http_error(OciError::ManifestInvalid(
                format!(
                    "Content-Type '{ct_str}' does not match manifest mediaType '{manifest_media_type}'"
                ),
            )));
        }
    }

    slog::debug!(
        &rqctx.log,
        "Verifying manifest references";
        "manifest_type" => parsed_manifest.media_type()
    );
    verify_referenced_blobs(storage, &project_uuid, &parsed_manifest).await?;

    // Extract subject digest from manifest if present (for OCI-Subject header)
    let subject_digest = parsed_manifest.subject().map(|s| s.digest.clone());

    // Pre-compute digest from body bytes to verify against URL digest BEFORE storing
    let content_digest = Digest::from_sha256_bytes(body_bytes);
    if let Reference::Digest(ref_digest) = &reference
        && ref_digest != &content_digest
    {
        return Err(crate::error::into_http_error(OciError::DigestInvalid {
            digest: format!(
                "URL digest {ref_digest} does not match content digest {content_digest}"
            ),
        }));
    }

    // Store the manifest, passing the already-parsed manifest to avoid re-parsing
    let digest = storage
        .put_manifest(
            repository.in_project(&project_uuid),
            body.clone(),
            tag,
            &parsed_manifest,
        )
        .await
        .map_err(storage_error)?;

    // Record bandwidth usage
    record_oci_bandwidth(context, org_uuid, body_bytes.len() as u64);

    // Record metric
    #[cfg(feature = "otel")]
    bencher_otel::ApiMeter::increment(bencher_otel::ApiCounter::OciManifestPush);

    // Build 201 Created response with Location and Docker-Content-Digest headers
    let location = format!("/v2/{repository_name}/manifests/{digest}");

    let mut builder = oci_cors_headers(
        Response::builder()
            .status(http::StatusCode::CREATED)
            .header(http::header::LOCATION, location)
            .header(DOCKER_CONTENT_DIGEST, digest.to_string()),
        &[http::Method::PUT],
    );

    // Add OCI-Subject header if manifest has a subject field
    if let Some(subject) = subject_digest {
        builder = builder.header(OCI_SUBJECT, subject);
    }

    let response = builder
        .body(Body::empty())
        .map_err(|e| HttpError::for_internal_error(format!("Failed to build response: {e}")))?;

    Ok(response)
}

/// Reads a manifest's body, up to the server's request body limit
async fn read_body(
    rqctx: &RequestContext<ApiContext>,
    body: StreamingBody,
) -> Result<Bytes, HttpError> {
    let max = rqctx.server.config.default_request_body_max_bytes;
    let body = body.read(rqctx).await?;
    let mut stream = pin!(body.into_stream());
    let mut bytes = BytesMut::new();
    while let Some(chunk) = stream.try_next().await? {
        if bytes.len().saturating_add(chunk.len()) > max {
            return Err(HttpError::for_bad_request(
                None,
                format!("request body exceeded maximum size of {max} bytes"),
            ));
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes.freeze())
}

/// Verify that all blobs referenced by a manifest exist in storage
///
/// Only checks OCI Image Manifests and Docker Manifest V2 (which have config/layers).
/// Image indices and manifest lists reference other manifests, not blobs.
/// Checks all blobs in parallel for improved performance.
async fn verify_referenced_blobs(
    storage: &OciStorage,
    repository: &ProjectUuid,
    manifest: &Manifest,
) -> Result<(), HttpError> {
    enum RefKind<'a> {
        Blob(&'a str),
        Manifest(&'a str),
    }

    let refs: Vec<RefKind<'_>> = match manifest {
        Manifest::OciImageManifest(m) => {
            let mut r = vec![RefKind::Blob(m.config.digest.as_str())];
            r.extend(m.layers.iter().map(|l| RefKind::Blob(l.digest.as_str())));
            r
        },
        Manifest::DockerManifestV2(m) => {
            let mut r = vec![RefKind::Blob(m.config.digest.as_str())];
            r.extend(m.layers.iter().map(|l| RefKind::Blob(l.digest.as_str())));
            r
        },
        Manifest::OciImageIndex(index) => index
            .manifests
            .iter()
            .map(|m| RefKind::Manifest(m.digest.as_str()))
            .collect(),
        Manifest::DockerManifestList(list) => list
            .manifests
            .iter()
            .map(|m| RefKind::Manifest(m.digest.as_str()))
            .collect(),
    };

    let parsed_refs: Vec<(Digest, String, bool)> = refs
        .iter()
        .map(|r| {
            let (digest_str, is_manifest) = match r {
                RefKind::Blob(d) => (*d, false),
                RefKind::Manifest(d) => (*d, true),
            };
            digest_str
                .parse::<Digest>()
                .map(|parsed| (parsed, digest_str.to_owned(), is_manifest))
                .map_err(|_e| {
                    crate::error::into_http_error(OciError::DigestInvalid {
                        digest: digest_str.to_owned(),
                    })
                })
        })
        .collect::<Result<_, _>>()?;

    let concurrency = std::thread::available_parallelism()
        .map_or(1, std::num::NonZeroUsize::get)
        .clamp(1, MAX_CONCURRENCY);

    stream::iter(parsed_refs.into_iter().map(Ok))
        .try_for_each_concurrent(
            concurrency,
            |(digest, digest_str, is_manifest)| async move {
                let exists = if is_manifest {
                    storage
                        .manifest_exists(repository, &digest)
                        .await
                        .map_err(storage_error)?
                } else {
                    storage
                        .blob_exists(repository, &digest)
                        .await
                        .map_err(storage_error)?
                };
                if !exists {
                    return Err(crate::error::into_http_error(
                        OciError::ManifestBlobUnknown { digest: digest_str },
                    ));
                }
                Ok(())
            },
        )
        .await?;

    Ok(())
}

/// Delete a manifest
///
/// A delete by tag removes the repository's tag. A delete by digest removes the repository's
/// hold on the manifest, and the manifest itself only when no repository of the project holds it.
pub(crate) async fn manifest_delete(
    rqctx: RequestContext<ApiContext>,
    repository: RepositoryPath,
    reference: String,
) -> Result<Response<Body>, HttpError> {
    let context = rqctx.context();

    // Authenticate and apply rate limiting (delete requires push permission)
    require_push_access(&rqctx, &repository).await?;

    // Resolve project for stable storage paths
    let project = resolve_project(context, &repository.project).await?;
    let project_uuid = project.uuid;
    let repository = repository.in_project(&project_uuid);

    // Get storage
    let storage = context.oci_storage();

    // Parse reference - can be either a digest or a tag
    let reference = parse_reference(&reference)?;

    // Resolve the digest for the response header before deleting
    let digest = resolve_reference(storage, repository, &reference).await?;

    match &reference {
        Reference::Digest(digest) => {
            storage
                .delete_manifest(repository, digest)
                .await
                .map_err(storage_error)?;
        },
        Reference::Tag(tag) => {
            // Delete by tag - delete the tag link only (manifest may still exist)
            storage
                .delete_tag(repository, tag)
                .await
                .map_err(storage_error)?;
        },
    }

    // OCI spec requires 202 Accepted for DELETE
    let response = oci_cors_headers(
        Response::builder()
            .status(http::StatusCode::ACCEPTED)
            .header(DOCKER_CONTENT_DIGEST, digest.to_string()),
        &[http::Method::DELETE],
    )
    .body(Body::empty())
    .map_err(|e| HttpError::for_internal_error(format!("Failed to build response: {e}")))?;

    Ok(response)
}
