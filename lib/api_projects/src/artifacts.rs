//! A report's artifacts: the upload of each output file, and its download.
//!
//! An upload starts with the file's iteration, path, and size, takes the file in chunks that
//! each start at the upload's offset, and finishes with the file's digest, which writes its row.
//! A chunk that fails part way leaves the upload as its last chunk left it, and the client reads
//! the offset and resends from there.

use bencher_endpoint::{
    CorsResponse, Delete, Endpoint, Get, Patch, Post, Put, ResponseCreated, ResponseDeleted,
    ResponseOk, StreamingBody, TypedBody,
};
use bencher_json::{
    ArtifactUuid, JobUuid, JsonArtifact, JsonArtifactFinish, JsonArtifactUpload, JsonNewArtifact,
    ProjectResourceId, ReportUuid,
};
use bencher_oci_storage::UploadOwner;
use bencher_rbac::project::Permission;
use bencher_schema::{
    actor_conn, auth_conn,
    context::ApiContext,
    error::{BencherResource, ErrorCode, api_error, internal_error},
    model::{
        project::{
            QueryProject,
            artifact::{
                self, ExecutionUpload, Finish, Ready, artifact_storage_error, artifact_write_error,
                report_session,
            },
        },
        user::{
            actor::{ApiActor, PubCiBearerToken, PubProjectBearerToken},
            public::PublicUser,
        },
    },
};
use dropshot::{Body, HttpError, Path, Query, RequestContext, endpoint};
use http::Response;
use schemars::JsonSchema;
use serde::Deserialize;

/// The largest chunk one request may carry, the largest part of an S3 multipart upload.
const CHUNK_MAX_BYTES: usize = 5 * 1024 * 1024 * 1024;

/// Registers the upload and download endpoints, with their preflights when `http_options`.
pub(crate) fn register(
    api_description: &mut dropshot::ApiDescription<ApiContext>,
    http_options: bool,
) -> Result<(), dropshot::ApiDescriptionRegisterError> {
    if http_options {
        api_description.register(proj_artifact_uploads_options)?;
        api_description.register(proj_artifact_upload_options)?;
        api_description.register(proj_artifact_options)?;
    }
    api_description.register(proj_artifact_upload_post)?;
    api_description.register(proj_artifact_upload_get)?;
    api_description.register(proj_artifact_upload_patch)?;
    api_description.register(proj_artifact_upload_put)?;
    api_description.register(proj_artifact_upload_delete)?;
    api_description.register(proj_artifact_get)
}

#[derive(Deserialize, JsonSchema)]
pub struct ProjArtifactUploadsParams {
    /// The slug or UUID for a project.
    pub project: ProjectResourceId,
    /// The UUID for a report.
    pub report: ReportUuid,
}

#[endpoint {
    method = OPTIONS,
    path = "/v0/projects/{project}/reports/{report}/uploads",
    tags = ["uploads"]
}]
pub async fn proj_artifact_uploads_options(
    _rqctx: RequestContext<ApiContext>,
    _path_params: Path<ProjArtifactUploadsParams>,
) -> Result<CorsResponse, HttpError> {
    Ok(Endpoint::cors(&[Post.into()]))
}

/// Start an artifact upload
///
/// Start the upload of an output file to store with a report.
/// The user must have `create` permissions for the project,
/// or provide a valid project key for the project.
/// The project's organization must be claimed.
/// The file goes up in chunks, each no larger than the `chunk_size` in the response,
/// and the upload finishes with the file's digest.
/// An upload that would take the run's artifacts over the plan's limit per run is refused.
#[endpoint {
    method = POST,
    path = "/v0/projects/{project}/reports/{report}/uploads",
    tags = ["uploads"]
}]
pub async fn proj_artifact_upload_post(
    rqctx: RequestContext<ApiContext>,
    bearer_token: PubCiBearerToken,
    path_params: Path<ProjArtifactUploadsParams>,
    body: TypedBody<JsonNewArtifact>,
) -> Result<ResponseCreated<JsonArtifactUpload>, HttpError> {
    let body = body.read(&rqctx).await?;
    let path_params = path_params.into_inner();
    let context = rqctx.context();
    let (query_project, execution) = upload_project(
        &rqctx,
        bearer_token,
        &path_params.project,
        path_params.report,
    )
    .await?;
    let new_artifact = body.into_inner();
    if let Some(execution) = &execution {
        execution.check_new(path_params.report, &new_artifact)?;
    }
    let json =
        artifact::start_upload(context, &query_project, path_params.report, new_artifact).await?;
    Ok(Post::auth_response_created(json))
}

#[derive(Deserialize, JsonSchema)]
pub struct ProjArtifactUploadParams {
    /// The slug or UUID for a project.
    pub project: ProjectResourceId,
    /// The UUID for a report.
    pub report: ReportUuid,
    /// The UUID for an upload, which becomes the artifact's UUID.
    pub upload: ArtifactUuid,
}

#[derive(Deserialize, JsonSchema)]
pub struct ProjArtifactChunkQuery {
    /// The byte of the file where the chunk starts, which must be the upload's offset.
    pub offset: u64,
}

#[endpoint {
    method = OPTIONS,
    path = "/v0/projects/{project}/reports/{report}/uploads/{upload}",
    tags = ["uploads"]
}]
pub async fn proj_artifact_upload_options(
    _rqctx: RequestContext<ApiContext>,
    _path_params: Path<ProjArtifactUploadParams>,
) -> Result<CorsResponse, HttpError> {
    Ok(Endpoint::cors(&[
        Get.into(),
        Patch.into(),
        Put.into(),
        Delete.into(),
    ]))
}

/// View an artifact upload
///
/// View where an artifact upload stands: the offset where its next chunk starts.
/// The user must have `create` permissions for the project,
/// or provide a valid project key for the project.
#[endpoint {
    method = GET,
    path = "/v0/projects/{project}/reports/{report}/uploads/{upload}",
    tags = ["uploads"]
}]
pub async fn proj_artifact_upload_get(
    rqctx: RequestContext<ApiContext>,
    bearer_token: PubCiBearerToken,
    path_params: Path<ProjArtifactUploadParams>,
) -> Result<ResponseOk<JsonArtifactUpload>, HttpError> {
    let path_params = path_params.into_inner();
    let query_project = upload_project_of(&rqctx, bearer_token, &path_params).await?;
    let json = artifact::upload_status(
        rqctx.context(),
        &query_project,
        path_params.report,
        path_params.upload,
    )
    .await?;
    Ok(Get::auth_response_ok(json))
}

/// Upload an artifact chunk
///
/// Append a chunk of the file to an artifact upload.
/// The chunk must start at the upload's offset, or it is refused with the status 416.
/// A chunk that fails part way leaves none of its bytes in the upload,
/// so view the upload for its offset and send the chunk that starts there.
/// The user must have `create` permissions for the project,
/// or provide a valid project key for the project.
#[endpoint {
    method = PATCH,
    path = "/v0/projects/{project}/reports/{report}/uploads/{upload}",
    tags = ["uploads"],
    request_body_max_bytes = CHUNK_MAX_BYTES,
}]
pub async fn proj_artifact_upload_patch(
    rqctx: RequestContext<ApiContext>,
    bearer_token: PubCiBearerToken,
    path_params: Path<ProjArtifactUploadParams>,
    query_params: Query<ProjArtifactChunkQuery>,
    body: StreamingBody,
) -> Result<ResponseOk<JsonArtifactUpload>, HttpError> {
    let path_params = path_params.into_inner();
    let context = rqctx.context();
    let query_project = upload_project_of(&rqctx, bearer_token, &path_params).await?;
    let ProjArtifactUploadParams { report, upload, .. } = path_params;
    let offset = query_params.into_inner().offset;
    let session = report_session(context, &query_project, report, upload).await?;
    if session.offset() != offset {
        return Err(api_error(
            ErrorCode::UploadOffsetMismatch,
            format!(
                "The chunk starts at byte {offset}, but upload ({upload}) holds {} bytes. Send the chunk that starts there.",
                session.offset()
            ),
        ));
    }
    let chunk_size = session.part_size();
    // The project's organization is claimed, as every artifact upload requires.
    let query_organization = query_project.organization(auth_conn!(context))?;
    let owner = UploadOwner::Organization(query_organization.uuid);
    let body = body.read(&rqctx).await?;
    let appended = context
        .oci_storage
        .append_upload_body(session, owner, body.into_stream())
        .await
        .map_err(artifact_write_error)?;
    if !appended.committed {
        return Err(api_error(
            ErrorCode::UploadOffsetMismatch,
            format!(
                "Another request appended to upload ({upload}) first, which now holds {} bytes. Send the chunk that starts there.",
                appended.offset
            ),
        ));
    }
    Ok(Patch::auth_response_ok(JsonArtifactUpload {
        upload,
        offset: appended.offset,
        chunk_size,
    }))
}

/// Finish an artifact upload
///
/// Finish an artifact upload that holds every byte it declared, with the digest of the file,
/// and store the artifact with its report.
/// At the finish, the organization's oldest artifacts are evicted
/// until its artifacts are under the plan's total limit.
/// A finish sent again returns the same artifact.
/// The user must have `create` permissions for the project,
/// or provide a valid project key for the project.
#[endpoint {
    method = PUT,
    path = "/v0/projects/{project}/reports/{report}/uploads/{upload}",
    tags = ["uploads"]
}]
pub async fn proj_artifact_upload_put(
    rqctx: RequestContext<ApiContext>,
    bearer_token: PubCiBearerToken,
    path_params: Path<ProjArtifactUploadParams>,
    body: TypedBody<JsonArtifactFinish>,
) -> Result<ResponseCreated<JsonArtifact>, HttpError> {
    let body = body.read(&rqctx).await?;
    let path_params = path_params.into_inner();
    let context = rqctx.context();
    let (query_project, execution) = upload_project(
        &rqctx,
        bearer_token,
        &path_params.project,
        path_params.report,
    )
    .await?;
    let ProjArtifactUploadParams { report, upload, .. } = path_params;
    let execution = if let Some(execution) = &execution {
        execution
            .check_upload(context, &query_project, report, upload)
            .await?;
        Some(execution.execution())
    } else {
        None
    };
    let JsonArtifactFinish { digest } = body.into_inner();
    let finished = finish_upload(
        &rqctx.log,
        context,
        &query_project,
        FinishedUpload {
            report,
            upload,
            execution,
        },
        digest,
    )
    .await;
    // A finish of the same upload at the same time may write the row first, and then this finish
    // finds its session gone or its insert refused, and answers with that row.
    let json = match finished {
        Ok(json) => json,
        Err(error) => artifact::finished_row(auth_conn!(context), &query_project, report, upload)?
            .ok_or(error)?,
    };
    Ok(Put::auth_response_created(json))
}

/// Completes the upload's bytes at their key, and writes its row.
async fn finish_upload(
    log: &slog::Logger,
    context: &ApiContext,
    query_project: &QueryProject,
    upload: FinishedUpload,
    digest: bencher_json::ArtifactDigest,
) -> Result<JsonArtifact, HttpError> {
    let FinishedUpload {
        report,
        upload,
        execution,
    } = upload;
    let finish = artifact::begin_finish(context, query_project, report, upload, execution).await?;
    let Ready {
        session,
        owner,
        finishing,
    } = match finish {
        Finish::Written(json) => return Ok(*json),
        Finish::Ready(ready) => *ready,
    };
    let storage_digest = digest
        .as_ref()
        .parse()
        .map_err(|e| api_error(ErrorCode::UploadInvalid, e))?;
    context
        .oci_storage
        .complete_upload_body(
            session,
            owner,
            &storage_digest,
            futures::stream::empty::<Result<_, HttpError>>(),
        )
        .await
        .map_err(artifact_write_error)?;
    artifact::end_finish(log, context, query_project, finishing, digest).await
}

/// An upload of a report to finish, and the execution whose runner sends it, for a remote job.
struct FinishedUpload {
    report: ReportUuid,
    upload: ArtifactUuid,
    execution: Option<JobUuid>,
}

/// Cancel an artifact upload
///
/// Cancel an artifact upload, and discard the bytes it holds.
/// The user must have `create` permissions for the project,
/// or provide a valid project key for the project.
#[endpoint {
    method = DELETE,
    path = "/v0/projects/{project}/reports/{report}/uploads/{upload}",
    tags = ["uploads"]
}]
pub async fn proj_artifact_upload_delete(
    rqctx: RequestContext<ApiContext>,
    bearer_token: PubProjectBearerToken,
    path_params: Path<ProjArtifactUploadParams>,
) -> Result<ResponseDeleted, HttpError> {
    let path_params = path_params.into_inner();
    let query_project = upload_project_of(&rqctx, bearer_token.into(), &path_params).await?;
    artifact::cancel_upload(
        rqctx.context(),
        &query_project,
        path_params.report,
        path_params.upload,
    )
    .await?;
    Ok(Delete::auth_response_deleted())
}

#[derive(Deserialize, JsonSchema)]
pub struct ProjArtifactParams {
    /// The slug or UUID for a project.
    pub project: ProjectResourceId,
    /// The UUID for a report.
    pub report: ReportUuid,
    /// The UUID for an artifact.
    pub artifact: ArtifactUuid,
}

#[endpoint {
    method = OPTIONS,
    path = "/v0/projects/{project}/reports/{report}/artifacts/{artifact}",
    tags = ["artifacts"]
}]
pub async fn proj_artifact_options(
    _rqctx: RequestContext<ApiContext>,
    _path_params: Path<ProjArtifactParams>,
) -> Result<CorsResponse, HttpError> {
    Ok(Endpoint::cors(&[Get.into()]))
}

/// Download an artifact
///
/// Download the bytes of an artifact of a report, as a file with the name of its path.
/// The caller must be authenticated.
/// If the project is public, then any user or valid token may download.
/// If the project is private, then the user must have `view` permissions for the project,
/// or provide a valid project key for the project.
/// An artifact that was evicted is refused with the status 410.
#[endpoint {
    method = GET,
    path = "/v0/projects/{project}/reports/{report}/artifacts/{artifact}",
    tags = ["artifacts"]
}]
pub async fn proj_artifact_get(
    rqctx: RequestContext<ApiContext>,
    bearer_token: PubProjectBearerToken,
    path_params: Path<ProjArtifactParams>,
) -> Result<Response<Body>, HttpError> {
    let path_params = path_params.into_inner();
    let context = rqctx.context();
    let api_actor =
        ApiActor::from_token(&rqctx.log, context, rqctx.request.headers(), bearer_token).await?;
    if !api_actor.is_auth() {
        return Err(api_error(
            ErrorCode::AuthenticationRequired,
            "Sign in or send an API token to download an artifact.",
        ));
    }
    let query_project = QueryProject::is_allowed_actor_pub(
        actor_conn!(context, &api_actor),
        &context.rbac,
        &context.rate_limiting,
        &path_params.project,
        &api_actor,
    )?;
    let row = artifact::get_artifact(
        auth_conn!(context),
        &query_project,
        path_params.report,
        path_params.artifact,
    )?;
    if let Some(evicted) = row.evicted {
        return Err(api_error(
            ErrorCode::ArtifactEvicted,
            format!(
                "Artifact ({}) was evicted at {evicted} to keep its organization under its plan's limit, and its bytes are gone.",
                row.uuid
            ),
        ));
    }
    let digest = row
        .digest
        .as_ref()
        .parse()
        .map_err(|e| api_error(ErrorCode::UploadInvalid, e))?;
    let (body, size) = context
        .oci_storage
        .get_artifact_stream(&query_project.uuid, &digest)
        .await
        .map_err(|error| {
            if let bencher_oci_storage::OciStorageError::BlobNotFound(_) = error {
                api_error(
                    ErrorCode::NotFound(BencherResource::Artifact),
                    format!("The bytes of artifact ({}) were not found.", row.uuid),
                )
            } else {
                artifact_storage_error(error)
            }
        })?;
    let disposition = content_disposition(row.path.file_name());
    Response::builder()
        .status(http::StatusCode::OK)
        .header(http::header::CONTENT_TYPE, "application/octet-stream")
        .header(http::header::CONTENT_LENGTH, size)
        .header(http::header::CONTENT_DISPOSITION, disposition)
        .header(http::header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
        .body(Body::wrap(body))
        .map_err(|e| internal_error(format!("Failed to build the response: {e}")))
}

/// An attachment named `file_name`: in ASCII, with `_` in place of any other letter and of a quote
/// or a backslash, and in UTF-8, percent encoded, for a client that reads it.
fn content_disposition(file_name: &str) -> String {
    let ascii: String = file_name
        .chars()
        .map(|c| {
            if c.is_ascii() && !c.is_ascii_control() && c != '"' && c != '\\' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let mut encoded = String::with_capacity(file_name.len());
    for byte in file_name.bytes() {
        if byte.is_ascii_alphanumeric() || b"!#$&+-.^_`|~".contains(&byte) {
            encoded.push(char::from(byte));
        } else {
            encoded.push('%');
            for nibble in [byte >> 4, byte & 0x0f] {
                if let Some(digit) = char::from_digit(u32::from(nibble), 16) {
                    encoded.push(digit.to_ascii_uppercase());
                }
            }
        }
    }
    format!("attachment; filename=\"{ascii}\"; filename*=UTF-8''{encoded}")
}

/// The project of a request about an upload that exists, which a runner's token may make only for
/// an upload of its own execution.
async fn upload_project_of(
    rqctx: &RequestContext<ApiContext>,
    bearer_token: PubCiBearerToken,
    path_params: &ProjArtifactUploadParams,
) -> Result<QueryProject, HttpError> {
    let (query_project, execution) = upload_project(
        rqctx,
        bearer_token,
        &path_params.project,
        path_params.report,
    )
    .await?;
    if let Some(execution) = execution {
        execution
            .check_upload(
                rqctx.context(),
                &query_project,
                path_params.report,
                path_params.upload,
            )
            .await?;
    }
    Ok(query_project)
}

/// The project of an upload request, whose organization must be claimed, and which the caller
/// may create reports in, or the project of the job of the execution whose runner's token the
/// request sends, with what that token may upload.
///
/// A job's CI token uploads only to a report of its own CI access.
///
/// The claim comes first, so that an upload to an unclaimed project says how to claim it, even
/// to a caller with no credential.
async fn upload_project(
    rqctx: &RequestContext<ApiContext>,
    bearer_token: PubCiBearerToken,
    project: &ProjectResourceId,
    report: ReportUuid,
) -> Result<(QueryProject, Option<ExecutionUpload>), HttpError> {
    let context = rqctx.context();
    if let Some(execution) =
        ExecutionUpload::from_bearer(context, bearer_token.jwt().as_ref()).await?
    {
        let query_project = execution.find_project(auth_conn!(context), project)?;
        artifact::check_claimed(auth_conn!(context), context, &query_project)?;
        return Ok((query_project, Some(execution)));
    }
    let api_actor =
        ApiActor::from_ci_token(&rqctx.log, context, rqctx.request.headers(), bearer_token).await?;
    let query_project = QueryProject::is_allowed_actor_pub(
        actor_conn!(context, &api_actor),
        &context.rbac,
        &context.rate_limiting,
        project,
        &api_actor,
    )?;
    artifact::check_claimed(auth_conn!(context), context, &query_project)?;
    let allowed = match &api_actor {
        ApiActor::Public(PublicUser::Public(_)) => Err(()),
        ApiActor::Public(PublicUser::Auth(auth_user)) => query_project
            .try_allowed(&context.rbac, auth_user, Permission::Create)
            .map_err(drop),
        ApiActor::ProjectKey(project_key_actor) => project_key_actor
            .verify_project(query_project.id)
            .map_err(drop),
        ApiActor::Ci(ci_actor) => ci_actor.verify_project(query_project.id).map_err(drop),
    };
    allowed.map_err(|()| {
        query_project
            .auth_state(&api_actor)
            .auth_error(project, Permission::Create)
    })?;
    if let ApiActor::Ci(ci_actor) = &api_actor {
        artifact::check_ci_access(auth_conn!(context), &query_project, report, ci_actor)?;
    }
    Ok((query_project, None))
}
