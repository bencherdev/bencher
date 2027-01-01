//! OCI Registry Routes
//!
//! A repository is the project's own, `<project>`, or one named inside it,
//! `<project>/<name>`, where `<name>` is 1 OCI path component.
//! dropshot cannot route a literal and a variable segment at one position,
//! so 1 wildcard route per method serves every path under `/v2/{name}/`,
//! and each request names its repository and its endpoint in its path:
//! - `blobs/{ref}`: a blob when `ref` is a digest, or the start of an upload when it is `uploads`
//! - `blobs/{ref}/{session_id}`: an upload session, when `ref` is `uploads`
//! - `manifests/{reference}`
//! - `tags/list`
//! - `referrers/{digest}`

use std::fmt;
use std::str::FromStr;
use std::sync::Arc;

use bencher_endpoint::{CorsResponse, Delete, Endpoint, Get, Patch, Post, Put, StreamingBody};
use bencher_json::ProjectResourceId;
use bencher_json::oci::{OCI_ERROR_NAME_INVALID, OCI_ERROR_NAME_UNKNOWN, OCI_ERROR_UNSUPPORTED};
use bencher_oci_storage::{ProjectUuid, Repository, RepositoryName};
use bencher_schema::context::ApiContext;
use dropshot::{Body, ClientErrorStatusCode, HttpError, Path, RequestContext, endpoint};
use http::{Method, Response};
use schemars::JsonSchema;
use serde::Deserialize;
use serde::de::DeserializeOwned;

use crate::auth::{extract_oci_bearer_token, note_refusal};
use crate::error::{RegistryError, protocol_response};
use crate::{blobs, manifests, referrers, tags, uploads};

/// Path parameters for every route under a project
#[derive(Debug, Deserialize, JsonSchema)]
pub struct RegistryPath {
    /// Project resource ID (UUID or slug)
    pub name: ProjectResourceId,
    /// The repository's name inside the project, if any, then the endpoint
    pub path: Vec<String>,
}

/// The repository a request names: the project's own, or one named inside it
#[derive(Debug, Clone)]
pub struct RepositoryPath {
    pub project: ProjectResourceId,
    pub name: Option<RepositoryName>,
}

impl RepositoryPath {
    /// The repository in storage, once its project is resolved
    pub fn in_project<'a>(&'a self, project: &'a ProjectUuid) -> Repository<'a> {
        Repository::new(project, self.name.as_ref())
    }

    /// The repository's full name, with its project named as `project`
    pub fn with_project(&self, project: &dyn fmt::Display) -> String {
        match &self.name {
            Some(name) => format!("{project}/{name}"),
            None => project.to_string(),
        }
    }
}

impl fmt::Display for RepositoryPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.with_project(&self.project))
    }
}

impl FromStr for RepositoryPath {
    type Err = HttpError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let (project, name) = match s.split_once('/') {
            Some((project, name)) => (project, Some(name)),
            None => (s, None),
        };
        Ok(Self {
            project: project.parse().map_err(|_err| name_invalid(s))?,
            name: name
                .map(|name| name.parse().map_err(|_err| name_invalid(s)))
                .transpose()?,
        })
    }
}

/// The endpoint a path names under its repository
enum Route {
    Blob(String),
    UploadSession {
        reference: String,
        session_id: String,
    },
    Manifest(String),
    TagsList,
    Referrers(String),
}

impl Route {
    fn parse(segments: &[&str]) -> Option<Self> {
        match segments {
            ["blobs", reference] => Some(Self::Blob((*reference).to_owned())),
            ["blobs", reference, session_id] => Some(Self::UploadSession {
                reference: (*reference).to_owned(),
                session_id: (*session_id).to_owned(),
            }),
            ["manifests", reference] => Some(Self::Manifest((*reference).to_owned())),
            ["tags", "list"] => Some(Self::TagsList),
            ["referrers", digest] => Some(Self::Referrers((*digest).to_owned())),
            _ => None,
        }
    }

    /// The methods the endpoint serves, besides OPTIONS
    fn methods(&self) -> &'static [Method] {
        match self {
            Self::Blob(_) => &[
                Method::HEAD,
                Method::GET,
                Method::POST,
                Method::PUT,
                Method::DELETE,
            ],
            Self::UploadSession { .. } => {
                &[Method::GET, Method::PATCH, Method::PUT, Method::DELETE]
            },
            Self::Manifest(_) => &[Method::HEAD, Method::GET, Method::PUT, Method::DELETE],
            Self::TagsList | Self::Referrers(_) => &[Method::GET],
        }
    }

    fn cors(&self) -> CorsResponse {
        match self {
            Self::Blob(_) => Endpoint::cors(&[Get.into(), Delete.into(), Post.into(), Put.into()]),
            Self::UploadSession { .. } => {
                Endpoint::cors(&[Get.into(), Patch.into(), Put.into(), Delete.into()])
            },
            Self::Manifest(_) => Endpoint::cors(&[Get.into(), Put.into(), Delete.into()]),
            Self::TagsList | Self::Referrers(_) => Endpoint::cors(&[Get.into()]),
        }
    }
}

impl fmt::Display for Route {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Blob(reference) => write!(f, "blobs/{reference}"),
            Self::UploadSession {
                reference,
                session_id,
            } => write!(f, "blobs/{reference}/{session_id}"),
            Self::Manifest(reference) => write!(f, "manifests/{reference}"),
            Self::TagsList => f.write_str("tags/list"),
            Self::Referrers(digest) => write!(f, "referrers/{digest}"),
        }
    }
}

/// Answer a request that a push can hold. A refused one is noted for the setup of the project whose
/// token it has.
async fn push<F, A>(
    rqctx: RequestContext<ApiContext>,
    answer: A,
) -> Result<Response<Body>, RegistryError>
where
    F: Future<Output = Result<Response<Body>, HttpError>>,
    A: FnOnce(RequestContext<ApiContext>) -> F,
{
    let log = rqctx.log.clone();
    let server = Arc::clone(&rqctx.server);
    let token = extract_oci_bearer_token(&rqctx).ok();
    let answer = answer(rqctx).await;
    if let Err(error) = &answer
        && let Some(token) = &token
    {
        note_refusal(&server.private, token, error).await;
    }
    protocol_response(&log, answer)
}

/// CORS preflight for every route under a project
#[endpoint {
    method = OPTIONS,
    path = "/v2/{name}/{path:.*}",
    unpublished = true,
}]
pub async fn oci_options(
    _rqctx: RequestContext<ApiContext>,
    path: Path<RegistryPath>,
) -> Result<CorsResponse, RegistryError> {
    let (_repository, route) = parse(path.into_inner())?;
    Ok(route.cors())
}

/// Check that a blob or a manifest exists
#[endpoint {
    method = HEAD,
    path = "/v2/{name}/{path:.*}",
    unpublished = true,
}]
pub async fn oci_head(
    rqctx: RequestContext<ApiContext>,
    path: Path<RegistryPath>,
) -> Result<Response<Body>, RegistryError> {
    push(rqctx, |rqctx| head(rqctx, path.into_inner())).await
}

async fn head(
    rqctx: RequestContext<ApiContext>,
    path: RegistryPath,
) -> Result<Response<Body>, HttpError> {
    let (repository, route) = parse(path)?;
    match route {
        Route::Blob(reference) => blobs::blob_exists(rqctx, repository, reference).await,
        Route::Manifest(reference) => {
            manifests::manifest_exists(rqctx, repository, reference).await
        },
        Route::UploadSession { .. } | Route::TagsList | Route::Referrers(_) => {
            Err(method_not_allowed(&Method::HEAD, &repository, &route))
        },
    }
}

/// Download a blob or a manifest, or get an upload's status, a repository's tags, or a manifest's referrers
#[endpoint {
    method = GET,
    path = "/v2/{name}/{path:.*}",
    unpublished = true,
}]
pub async fn oci_get(
    rqctx: RequestContext<ApiContext>,
    path: Path<RegistryPath>,
) -> Result<Response<Body>, RegistryError> {
    push(rqctx, |rqctx| get(rqctx, path.into_inner())).await
}

async fn get(
    rqctx: RequestContext<ApiContext>,
    path: RegistryPath,
) -> Result<Response<Body>, HttpError> {
    let (repository, route) = parse(path)?;
    match route {
        Route::Blob(reference) => blobs::blob_get(rqctx, repository, reference).await,
        Route::UploadSession {
            reference,
            session_id,
        } => uploads::upload_status(rqctx, repository, &reference, &session_id).await,
        Route::Manifest(reference) => manifests::manifest_get(rqctx, repository, reference).await,
        Route::TagsList => {
            let query = query(&rqctx)?;
            tags::tags_list(rqctx, repository, query).await
        },
        Route::Referrers(digest) => {
            let query = query(&rqctx)?;
            referrers::referrers_list(rqctx, repository, &digest, query).await
        },
    }
}

/// Upload a blob in one request, finish an upload, or upload a manifest
#[endpoint {
    method = PUT,
    path = "/v2/{name}/{path:.*}",
    unpublished = true,
    request_body_max_bytes = crate::OCI_REQUEST_BODY_MAX_BYTES,
}]
pub async fn oci_put(
    rqctx: RequestContext<ApiContext>,
    path: Path<RegistryPath>,
    body: StreamingBody,
) -> Result<Response<Body>, RegistryError> {
    push(rqctx, |rqctx| put(rqctx, path.into_inner(), body)).await
}

async fn put(
    rqctx: RequestContext<ApiContext>,
    path: RegistryPath,
    body: StreamingBody,
) -> Result<Response<Body>, HttpError> {
    let (repository, route) = parse(path)?;
    match route {
        Route::Blob(reference) => {
            let query = query(&rqctx)?;
            blobs::upload_monolithic(rqctx, repository, &reference, query, body).await
        },
        Route::UploadSession {
            reference,
            session_id,
        } => {
            let query = query(&rqctx)?;
            uploads::upload_complete(rqctx, repository, &reference, &session_id, query, body).await
        },
        Route::Manifest(reference) => {
            manifests::manifest_put(rqctx, repository, reference, body).await
        },
        Route::TagsList | Route::Referrers(_) => {
            Err(method_not_allowed(&Method::PUT, &repository, &route))
        },
    }
}

/// Start a blob upload
#[endpoint {
    method = POST,
    path = "/v2/{name}/{path:.*}",
    unpublished = true,
}]
pub async fn oci_post(
    rqctx: RequestContext<ApiContext>,
    path: Path<RegistryPath>,
) -> Result<Response<Body>, RegistryError> {
    push(rqctx, |rqctx| post(rqctx, path.into_inner())).await
}

async fn post(
    rqctx: RequestContext<ApiContext>,
    path: RegistryPath,
) -> Result<Response<Body>, HttpError> {
    let (repository, route) = parse(path)?;
    match route {
        Route::Blob(reference) => {
            let query = query(&rqctx)?;
            blobs::upload_start(rqctx, repository, &reference, query).await
        },
        Route::UploadSession { .. }
        | Route::Manifest(_)
        | Route::TagsList
        | Route::Referrers(_) => Err(method_not_allowed(&Method::POST, &repository, &route)),
    }
}

/// Upload a chunk of a blob
#[endpoint {
    method = PATCH,
    path = "/v2/{name}/{path:.*}",
    unpublished = true,
    request_body_max_bytes = crate::OCI_REQUEST_BODY_MAX_BYTES,
}]
pub async fn oci_patch(
    rqctx: RequestContext<ApiContext>,
    path: Path<RegistryPath>,
    body: StreamingBody,
) -> Result<Response<Body>, RegistryError> {
    push(rqctx, |rqctx| patch(rqctx, path.into_inner(), body)).await
}

async fn patch(
    rqctx: RequestContext<ApiContext>,
    path: RegistryPath,
    body: StreamingBody,
) -> Result<Response<Body>, HttpError> {
    let (repository, route) = parse(path)?;
    if let Route::UploadSession {
        reference,
        session_id,
    } = route
    {
        return uploads::upload_chunk(rqctx, repository, &reference, &session_id, body).await;
    }
    Err(method_not_allowed(&Method::PATCH, &repository, &route))
}

/// Delete a blob or a manifest, or cancel an upload
#[endpoint {
    method = DELETE,
    path = "/v2/{name}/{path:.*}",
    unpublished = true,
}]
pub async fn oci_delete(
    rqctx: RequestContext<ApiContext>,
    path: Path<RegistryPath>,
) -> Result<Response<Body>, RegistryError> {
    let log = rqctx.log.clone();
    protocol_response(&log, delete(rqctx, path.into_inner()).await)
}

async fn delete(
    rqctx: RequestContext<ApiContext>,
    path: RegistryPath,
) -> Result<Response<Body>, HttpError> {
    let (repository, route) = parse(path)?;
    match route {
        Route::Blob(reference) => blobs::blob_delete(rqctx, repository, reference).await,
        Route::UploadSession {
            reference,
            session_id,
        } => uploads::upload_cancel(rqctx, repository, &reference, &session_id).await,
        Route::Manifest(reference) => {
            manifests::manifest_delete(rqctx, repository, reference).await
        },
        Route::TagsList | Route::Referrers(_) => {
            Err(method_not_allowed(&Method::DELETE, &repository, &route))
        },
    }
}

/// The repository and the endpoint that a path under a project names.
///
/// A repository may be named like an endpoint keyword, such as `<project>/blobs`,
/// so the endpoint is the one that leaves the longest repository name.
fn parse(path: RegistryPath) -> Result<(RepositoryPath, Route), HttpError> {
    let RegistryPath {
        name: project,
        path,
    } = path;
    let segments: Vec<&str> = path.iter().map(String::as_str).collect();
    let found = (0..segments.len()).rev().find_map(|depth| {
        let (names, endpoint) = segments.split_at_checked(depth)?;
        Route::parse(endpoint).map(|route| (names, route))
    });
    let Some((names, route)) = found else {
        return Err(HttpError::for_client_error(
            Some(OCI_ERROR_NAME_UNKNOWN.to_owned()),
            ClientErrorStatusCode::NOT_FOUND,
            format!("No registry endpoint at /v2/{project}/{}", path.join("/")),
        ));
    };
    let name = match names {
        [] => None,
        [name] => Some(
            name.parse()
                .map_err(|_err| name_invalid(&format!("{project}/{name}")))?,
        ),
        _ => {
            return Err(name_invalid(&format!("{project}/{}", names.join("/"))));
        },
    };
    Ok((RepositoryPath { project, name }, route))
}

fn name_invalid(name: &str) -> HttpError {
    HttpError::for_client_error(
        Some(OCI_ERROR_NAME_INVALID.to_owned()),
        ClientErrorStatusCode::BAD_REQUEST,
        format!(
            "Invalid repository name: {name}. A repository is `<project>` or `<project>/<name>`, with a name of lowercase letters and digits joined by `.`, `_`, `__`, or `-`."
        ),
    )
}

fn method_not_allowed(method: &Method, repository: &RepositoryPath, route: &Route) -> HttpError {
    let mut error = HttpError::for_client_error(
        Some(OCI_ERROR_UNSUPPORTED.to_owned()),
        ClientErrorStatusCode::METHOD_NOT_ALLOWED,
        format!("{method} is not supported at /v2/{repository}/{route}"),
    );
    for allowed in route.methods().iter().chain([&Method::OPTIONS]) {
        _ = error.add_header(http::header::ALLOW, allowed.as_str());
    }
    error
}

/// Parses an endpoint's query parameters, as dropshot's `Query` does
fn query<Q>(rqctx: &RequestContext<ApiContext>) -> Result<Q, HttpError>
where
    Q: DeserializeOwned,
{
    serde_urlencoded::from_str(rqctx.request.uri().query().unwrap_or_default())
        .map_err(|e| HttpError::for_bad_request(None, format!("unable to parse query string: {e}")))
}

#[cfg(test)]
mod tests {
    use super::{RegistryPath, Route, parse};

    /// The repository and the endpoint a path under project `p` names, or the error code
    fn parsed(path: &str) -> String {
        let registry_path = RegistryPath {
            name: "p".parse().unwrap(),
            path: path.split('/').map(ToOwned::to_owned).collect(),
        };
        match parse(registry_path) {
            Ok((repository, route)) => format!("{repository} {route}"),
            Err(error) => error.error_code.unwrap_or_default(),
        }
    }

    #[test]
    fn own_repository() {
        for route in [
            "blobs/sha256:abc",
            "blobs/uploads",
            "blobs/uploads/session",
            "blobs/downloads/session",
            "manifests/v1",
            "manifests/manifests",
            "tags/list",
            "referrers/sha256:abc",
        ] {
            assert_eq!(parsed(route), format!("p {route}"), "{route}");
        }
    }

    #[test]
    fn named_repository() {
        for route in [
            "blobs/sha256:abc",
            "blobs/uploads",
            "blobs/uploads/session",
            "manifests/v1",
            "tags/list",
            "referrers/sha256:abc",
        ] {
            for name in [
                "api",
                "blobs",
                "manifests",
                "tags",
                "list",
                "referrers",
                "uploads",
                "repositories",
                "links",
            ] {
                assert_eq!(
                    parsed(&format!("{name}/{route}")),
                    format!("p/{name} {route}"),
                    "{name}/{route}"
                );
            }
        }
    }

    #[test]
    fn deeper_repository() {
        for path in [
            "a/b/manifests/v1",
            "a/b/tags/list",
            "a/b/blobs/uploads",
            "a/b/blobs/uploads/session",
            "x/blobs/blobs/session",
        ] {
            assert_eq!(parsed(path), "NAME_INVALID", "{path}");
        }
    }

    #[test]
    fn invalid_name() {
        for path in ["Api/tags/list", "-api/manifests/v1", "a..b/blobs/uploads"] {
            assert_eq!(parsed(path), "NAME_INVALID", "{path}");
        }
    }

    #[test]
    fn no_endpoint() {
        for path in [
            "",
            "api",
            "tags",
            "tags/lists",
            "api/nothing/here",
            "uploads/x",
        ] {
            assert_eq!(parsed(path), "NAME_UNKNOWN", "{path}");
        }
    }

    #[test]
    fn route_display_round_trips() {
        for route in ["blobs/uploads/session", "manifests/v1", "tags/list"] {
            let segments: Vec<&str> = route.split('/').collect();
            assert_eq!(
                Route::parse(&segments).map(|route| route.to_string()),
                Some(route.to_owned())
            );
        }
    }
}
