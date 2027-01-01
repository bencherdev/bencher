use std::fmt;
use std::sync::LazyLock;

use diesel::{QueryResult, result::DatabaseErrorKind};
use dropshot::{ClientErrorStatusCode, ErrorStatusCode, HttpError};
use thiserror::Error;

pub const BEARER_TOKEN_FORMAT: &str = "Expected format is `Authorization: Bearer <bencher.api.token>`. Where `<bencher.api.token>` is your Bencher API token (JWT) or user API key (`bencher_user_...`).";
pub const BEARER_AUTH_FORMAT: &str = "Expected format is `Authorization: Bearer <token>`. Where `<token>` is your Bencher API token (JWT), user API key (`bencher_user_...`), or project API key (`bencher_run_...`).";
/// The one answer to a presented credential that fails, whatever made it fail.
pub const INVALID_CREDENTIAL: &str = "Invalid credential";

pub use bencher_json::{BencherResource, ErrorCode};

// https://developer.mozilla.org/en-US/docs/Web/HTTP/Status

/// An error with its code, at the status its code has.
pub fn api_error<E>(code: ErrorCode, error: E) -> HttpError
where
    E: fmt::Display,
{
    let message = error.to_string();
    cors_headers(HttpError {
        status_code: status_of(code),
        error_code: Some(code.code()),
        external_message: with_docs(&message, code),
        internal_message: message,
        headers: None,
    })
}

/// The message with its code's page as its last line, in place of any page it named before.
fn with_docs(message: &str, code: ErrorCode) -> String {
    let (message, _) = split_docs(message);
    format!("{message}\n{}", code.docs_line())
}

/// A message, and the line that ends it with its code's page, if it has one.
fn split_docs(message: &str) -> (&str, Option<&str>) {
    message
        .rsplit_once('\n')
        .filter(|(_, last)| {
            last.starts_with("Docs: ") && last.contains(bencher_json::ERROR_DOCS_URL)
        })
        .map_or((message, None), |(rest, docs)| (rest, Some(docs)))
}

/// The status of `code`, which is always an error status.
fn status_of(code: ErrorCode) -> ErrorStatusCode {
    ErrorStatusCode::from_u16(code.status()).unwrap_or_else(|err| {
        debug_assert!(false, "{code}: {err}");
        ErrorStatusCode::INTERNAL_SERVER_ERROR
    })
}

/// The error with another code of the same status, for a refusal that names its cause more
/// closely than the error it wraps.
pub fn recode(mut error: HttpError, code: ErrorCode) -> HttpError {
    debug_assert_eq!(error.status_code.as_u16(), code.status(), "{code}");
    error.error_code = Some(code.code());
    error.external_message = with_docs(&error.external_message, code);
    error
}

pub fn invalid_credential() -> HttpError {
    api_error(ErrorCode::InvalidCredential, INVALID_CREDENTIAL)
}

pub fn is_not_found(error: &HttpError) -> bool {
    error.status_code == ClientErrorStatusCode::NOT_FOUND
}

pub fn is_conflict(error: &HttpError) -> bool {
    error.status_code == ClientErrorStatusCode::CONFLICT
}

/// Why a write transaction rolled back.
#[derive(Debug)]
pub enum InsertRefusal {
    /// The transaction itself failed.
    Diesel(diesel::result::Error),
    /// The write was refused, for the reason given.
    Refused(HttpError),
}

impl From<diesel::result::Error> for InsertRefusal {
    fn from(error: diesel::result::Error) -> Self {
        Self::Diesel(error)
    }
}

impl InsertRefusal {
    /// The refusal, or the [`resource_write_error`] of a failed transaction.
    pub(crate) fn into_http_error<V>(self, resource: BencherResource, value: V) -> HttpError
    where
        V: fmt::Debug,
    {
        match self {
            Self::Refused(error) => error,
            Self::Diesel(error) => resource_write_error(resource, value, error),
        }
    }
}

/// The value, or `None` for a daily limit's 429, which a report skips past instead of failing.
/// Every other error propagates.
pub fn past_the_ceiling<T>(
    log: &slog::Logger,
    result: Result<T, HttpError>,
) -> Result<Option<T>, HttpError> {
    if let Err(error) = &result
        && error.status_code == ClientErrorStatusCode::TOO_MANY_REQUESTS
    {
        slog::warn!(log, "Skipping what a daily limit refused: {error}");
        return Ok(None);
    }
    result.map(Some)
}

/// A transient, retryable server condition (e.g. `SQLITE_BUSY`, "database is locked"): the request
/// was well-formed but the server could not service it right now.
///
/// Returns `503 Service Unavailable`
/// with a `Retry-After` hint. The CLI (`bencher_client`) and Console retry 5xx with their own
/// backoff and do not read `Retry-After`; the header is included for HTTP correctness and other
/// clients. The detailed cause goes to `internal_message` (and Sentry at the call site), not to the
/// user-facing `external_message`.
pub fn service_unavailable_error<E>(code: ErrorCode, error: E) -> HttpError
where
    E: fmt::Display,
{
    let mut http_error = overload_error(code, error);
    http_error.external_message = with_docs("Service temporarily unavailable, please retry.", code);
    http_error
}

/// As [`service_unavailable_error`], for a cause that the client may read.
pub fn overload_error<E>(code: ErrorCode, error: E) -> HttpError
where
    E: fmt::Display,
{
    debug_assert_eq!(code.status(), 503, "{code}");
    let mut http_error = api_error(code, error);
    if let Err(err) = http_error.add_header("retry-after", "1") {
        debug_assert!(false, "{err}");
        #[cfg(feature = "sentry")]
        sentry::capture_error(&err);
    }
    http_error
}

pub fn resource_not_found_error<V, E>(resource: BencherResource, value: V, error: E) -> HttpError
where
    V: fmt::Debug,
    E: fmt::Display,
{
    api_error(
        ErrorCode::NotFound(resource),
        format!(
            "{resource} ({value:?}) not found: {error}\n{resource} may be private and require authentication or it may not exist."
        ),
    )
}

/// Visibility × authentication state for project access denials.
/// Encodes the four combinations so callers cannot accidentally produce the
/// wrong HTTP status for a visibility/actor pair.
pub enum ProjectAuthState {
    /// Anonymous request on a public project requiring authentication → 401.
    PublicAnonymous,
    /// Authenticated principal on a public project lacking permission → 403.
    PublicAuthenticated,
    /// Anonymous request on a private project → 404 (info-hide, same as nonexistent).
    PrivateAnonymous,
    /// Authenticated non-member on a private project → 404 (info-hide).
    PrivateAuthenticated,
}

impl ProjectAuthState {
    pub fn new(is_public: bool, is_authenticated: bool) -> Self {
        match (is_public, is_authenticated) {
            (true, false) => Self::PublicAnonymous,
            (true, true) => Self::PublicAuthenticated,
            (false, false) => Self::PrivateAnonymous,
            (false, true) => Self::PrivateAuthenticated,
        }
    }

    /// Build the HTTP error for this access denial.
    /// A private project gets the error of a failed lookup of `value`, the name that the caller
    /// sent, so nothing tells it from a project that does not exist.
    pub fn auth_error<V, E>(self, value: V, error: E) -> HttpError
    where
        V: fmt::Debug,
        E: fmt::Display,
    {
        match self {
            Self::PublicAnonymous => api_error(
                ErrorCode::AuthenticationRequired,
                format!(
                    "Authentication required to {error} {resource} ({value:?})",
                    resource = BencherResource::Project,
                ),
            ),
            Self::PublicAuthenticated => api_error(
                ErrorCode::PermissionDenied,
                format!(
                    "{resource} ({value:?}) access denied: {error}. This {resource} is public but you do not have the required permission.",
                    resource = BencherResource::Project,
                ),
            ),
            Self::PrivateAnonymous | Self::PrivateAuthenticated => resource_not_found_error(
                BencherResource::Project,
                value,
                diesel::result::Error::NotFound,
            ),
        }
    }
}

pub fn with_token_hint(err: HttpError) -> HttpError {
    with_hint(err, BEARER_TOKEN_FORMAT)
}

pub fn with_auth_hint(err: HttpError) -> HttpError {
    with_hint(err, BEARER_AUTH_FORMAT)
}

/// Add `hint` to a 404's message, before the line that ends it with its code's page. A server with no
/// GitHub App has none for any credential.
fn with_hint(mut err: HttpError, hint: &str) -> HttpError {
    let has_no_app = err.error_code.as_deref() == Some(&*ErrorCode::GitHubNotConfigured.code());
    if err.status_code == ClientErrorStatusCode::NOT_FOUND && !has_no_app {
        let (message, docs) = split_docs(&err.external_message);
        err.external_message = match docs {
            Some(docs) => format!("{message}\n{hint}\n{docs}"),
            None => format!("{message}\n{hint}"),
        };
        err.internal_message = format!("{}\n{hint}", err.internal_message);
    }
    err
}

pub fn resource_conflict_error<V, E>(resource: BencherResource, value: V, error: E) -> HttpError
where
    V: fmt::Debug,
    E: fmt::Debug + fmt::Display,
{
    let database_is_locked = is_database_locked(&error);
    let err = ResourceError::Conflict {
        resource,
        value,
        error,
    };
    if database_is_locked {
        // A locked database is no conflict: the write never ran, so a retry may succeed.
        #[cfg(feature = "sentry")]
        sentry::capture_error(&err);
        service_unavailable_error(ErrorCode::ServerBusy, err)
    } else {
        api_error(ErrorCode::Conflict(resource), err)
    }
}

/// The number of rows a write by a row's ID touched, or `NotFound` for none: a delete took the row
/// after its ID was read.
pub fn touched(rows: usize) -> QueryResult<usize> {
    if rows == 0 {
        Err(diesel::result::Error::NotFound)
    } else {
        Ok(rows)
    }
}

/// The error of a write by a row's ID: not found when it [`touched`] no row, and a conflict
/// otherwise.
pub fn resource_write_error<V>(
    resource: BencherResource,
    value: V,
    error: diesel::result::Error,
) -> HttpError
where
    V: fmt::Debug,
{
    if error == diesel::result::Error::NotFound {
        resource_not_found_error(resource, value, error)
    } else {
        resource_conflict_error(resource, value, error)
    }
}

/// Whether an insert or an update failed because a row it names is gone: it [`touched`] no row, or
/// its foreign key found none.
pub fn names_a_deleted_row(error: &diesel::result::Error) -> bool {
    matches!(
        error,
        diesel::result::Error::NotFound
            | diesel::result::Error::DatabaseError(DatabaseErrorKind::ForeignKeyViolation, _)
    )
}

/// The error of a write whose rows name others by ID: not found when one of the `named` was deleted
/// since it was read, and an internal error otherwise.
pub(crate) fn naming_write_error(
    named: &str,
    title: &str,
    body: &str,
    error: diesel::result::Error,
) -> HttpError {
    if names_a_deleted_row(&error) {
        api_error(
            ErrorCode::ResourceDeleted,
            format!("{title}: {named} was deleted before the write: {error}"),
        )
    } else {
        issue_error(title, body, error)
    }
}

/// Whether the error is `SQLITE_BUSY` ("database is locked"): another connection held the write
/// lock for longer than the `busy_timeout`.
pub(crate) fn is_database_locked<E>(error: &E) -> bool
where
    E: fmt::Display,
{
    error.to_string().contains("database is locked")
}

#[derive(Debug, Error)]
pub enum ResourceError<V, E>
where
    V: fmt::Debug,
    E: fmt::Debug + fmt::Display,
{
    #[error("{resource} ({value:?}) has conflict: {error}")]
    Conflict {
        resource: BencherResource,
        value: V,
        error: E,
    },
}

#[macro_export]
macro_rules! resource_not_found_err {
    // Get all
    ($resource:ident) => {
        resource_not_found_err!($resource, ())
    };
    // Get one
    ($resource:ident, $value:expr) => {
        |e| {
            $crate::error::resource_not_found_error(
                $crate::error::BencherResource::$resource,
                &$value,
                e,
            )
        }
    };
}

pub use resource_not_found_err;

#[macro_export]
macro_rules! resource_conflict_err {
    ($resource:ident, $value:expr) => {
        |e| {
            $crate::error::resource_conflict_error(
                $crate::error::BencherResource::$resource,
                &$value,
                e,
            )
        }
    };
}

pub use resource_conflict_err;

#[macro_export]
macro_rules! resource_write_err {
    ($resource:ident, $value:expr) => {
        |e| {
            $crate::error::resource_write_error(
                $crate::error::BencherResource::$resource,
                &$value,
                e,
            )
        }
    };
}

pub use resource_write_err;

const ALL_ORIGIN: &str = "*";
const ALLOW_HEADERS: &str = "Content-Type, Authorization";
const EXPOSE_HEADERS: &str = "X-Total-Count";

/// An unexpected server error, reported to Sentry, with a link to report it as an issue.
/// A locked database is instead a retryable `503`, since the write never ran.
pub fn issue_error<E>(title: &str, body: &str, error: E) -> HttpError
where
    E: fmt::Display,
{
    let database_is_locked = is_database_locked(&error);
    let error_id = uuid::Uuid::new_v4();
    let issue_url = github_issue_url(
        title,
        &format!("{body}\nError ID: {error_id}\nError: {error}"),
    );
    let http_error = HttpError {
        status_code: ErrorStatusCode::INTERNAL_SERVER_ERROR,
        error_code: Some(ErrorCode::InternalError.code()),
        external_message: with_docs(
            &format!(
                "{title}: {error}\nError ID: {error_id}\nPlease report this issue: {issue_url}"
            ),
            ErrorCode::InternalError,
        ),
        internal_message: format!("INTERNAL ERROR ({error_id}): {error}"),
        headers: None,
    };
    // debug_assert!(false, "Internal Error Found: {http_error}");
    #[cfg(feature = "sentry")]
    sentry::capture_error(&http_error);
    if database_is_locked {
        let mut unavailable =
            service_unavailable_error(ErrorCode::ServerBusy, http_error.internal_message);
        unavailable.external_message =
            format!("{}\nError ID: {error_id}", unavailable.external_message);
        unavailable
    } else {
        cors_headers(http_error)
    }
}

/// An internal error whose cause stays out of its message, which names only its error ID.
pub fn internal_error<E>(error: E) -> HttpError
where
    E: fmt::Display,
{
    let error_id = uuid::Uuid::new_v4();
    let http_error = HttpError {
        status_code: ErrorStatusCode::INTERNAL_SERVER_ERROR,
        error_code: Some(ErrorCode::InternalError.code()),
        external_message: with_docs(
            &format!("Internal Server Error\nError ID: {error_id}"),
            ErrorCode::InternalError,
        ),
        internal_message: format!("INTERNAL ERROR ({error_id}): {error}"),
        headers: None,
    };
    #[cfg(feature = "sentry")]
    sentry::capture_error(&http_error);
    cors_headers(http_error)
}

/// Log an error the server keeps running through, and send it to Sentry.
pub fn report_error<E>(log: &slog::Logger, error: &E)
where
    E: std::error::Error,
{
    slog::error!(log, "{error}");
    #[cfg(feature = "sentry")]
    sentry::capture_error(error);
}

fn cors_headers(mut http_error: HttpError) -> HttpError {
    for (header, value) in [
        ("access-control-allow-origin", ALL_ORIGIN),
        (
            "access-control-allow-methods",
            "GET, POST, PUT, PATCH, DELETE, OPTIONS",
        ),
        ("access-control-allow-headers", ALLOW_HEADERS),
        ("access-control-expose-headers", EXPOSE_HEADERS),
    ] {
        if let Err(err) = http_error.add_header(header, value) {
            debug_assert!(false, "{err}");
            #[cfg(feature = "sentry")]
            sentry::capture_error(&err);
        }
    }
    http_error
}

const GITHUB_ISSUE_URL_STR: &str = "https://github.com/bencherdev/bencher/issues/new";
#[expect(clippy::expect_used, reason = "valid constant URL")]
pub static GITHUB_ISSUE_URL: LazyLock<url::Url> =
    LazyLock::new(|| GITHUB_ISSUE_URL_STR.parse().expect(GITHUB_ISSUE_URL_STR));

pub fn github_issue_url(title: &str, body: &str) -> url::Url {
    let mut url = GITHUB_ISSUE_URL.clone();
    let query =
        serde_urlencoded::to_string([("title", title), ("body", body), ("labels", "bug")]).ok();
    url.set_query(query.as_deref());
    url
}

#[derive(Debug, Error)]
pub enum ParentageError<Id>
where
    Id: fmt::Debug + fmt::Display,
{
    #[error(
        "{parent_resource} ID ({parent_id}) mismatch for {resource} parent ID ({expected_parent_id})"
    )]
    Parentage {
        parent_resource: BencherResource,
        parent_id: Id,
        resource: BencherResource,
        expected_parent_id: Id,
    },
    #[error(
        "{parent_resource} ID is not the same for {left_resource} ID ({left_parent_id}) and {right_resource} ({right_parent_id})"
    )]
    Siblings {
        parent_resource: BencherResource,
        left_resource: BencherResource,
        left_parent_id: Id,
        right_resource: BencherResource,
        right_parent_id: Id,
    },
}

pub fn assert_parentage<Id>(
    parent_resource: BencherResource,
    parent_id: Id,
    resource: BencherResource,
    expected_parent_id: Id,
) where
    Id: PartialEq + fmt::Debug + fmt::Display,
{
    if parent_id != expected_parent_id {
        let err = ParentageError::Parentage {
            parent_resource,
            parent_id,
            resource,
            expected_parent_id,
        };
        debug_assert!(false, "{err}");
        #[cfg(feature = "sentry")]
        sentry::capture_error(&err);
    }
}

pub fn assert_siblings<Id>(
    parent_resource: BencherResource,
    left_resource: BencherResource,
    left_parent_id: Id,
    right_resource: BencherResource,
    right_parent_id: Id,
) where
    Id: PartialEq + fmt::Debug + fmt::Display,
{
    if left_parent_id != right_parent_id {
        let err = ParentageError::Siblings {
            parent_resource,
            left_resource,
            left_parent_id,
            right_resource,
            right_parent_id,
        };
        debug_assert!(false, "{err}");
        #[cfg(feature = "sentry")]
        sentry::capture_error(&err);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn code_of(error: &HttpError) -> Option<&str> {
        error.error_code.as_deref()
    }

    // Kills a helper whose status is not its code's, and a code that does not reach the body.
    #[test]
    fn api_error_takes_its_status_from_its_code() {
        for code in ErrorCode::all() {
            let error = api_error(code, "message");
            assert_eq!(error.status_code.as_u16(), code.status(), "{code}");
            assert_eq!(code_of(&error), Some(code.code().as_str()));
            assert_eq!(
                error.external_message,
                format!("message\n{}", code.docs_line())
            );
        }
    }

    // Kills a hint after the line with the code's page, which the console then shows, a hint on an
    // error other than a 404, and one on a 404 that no credential causes.
    #[test]
    fn a_hint_goes_before_the_docs_line() {
        type Hinter = fn(HttpError) -> HttpError;

        let code = ErrorCode::NotFound(BencherResource::Project);
        let hints: [(Hinter, &str); 2] = [
            (with_token_hint, BEARER_TOKEN_FORMAT),
            (with_auth_hint, BEARER_AUTH_FORMAT),
        ];
        for (hinted, hint) in hints {
            assert_eq!(
                hinted(api_error(code, "message")).external_message,
                format!("message\n{hint}\n{}", code.docs_line())
            );
            for other in [ErrorCode::PermissionDenied, ErrorCode::GitHubNotConfigured] {
                assert_eq!(
                    hinted(api_error(other, "message")).external_message,
                    format!("message\n{}", other.docs_line())
                );
            }
        }
    }

    // Kills a 500 that keeps its error ID in `error_code`, or drops it from the message.
    #[test]
    fn internal_errors_carry_their_id_in_the_message() {
        for error in [
            issue_error("Failed to do a thing", "Failed to do a thing.", "boom"),
            internal_error("boom"),
        ] {
            assert_eq!(error.status_code, ErrorStatusCode::INTERNAL_SERVER_ERROR);
            assert_eq!(code_of(&error), Some("internal_error"));
            let (_, id) = error
                .external_message
                .split_once("Error ID: ")
                .expect("an error ID");
            let id = id.lines().next().unwrap_or_default();
            assert!(
                uuid::Uuid::parse_str(id).is_ok(),
                "{}",
                error.external_message
            );
            assert!(error.internal_message.contains(id));
            assert!(
                error
                    .external_message
                    .ends_with("\nDocs: https://bencher.dev/docs/reference/errors/internal_error/"),
                "{}",
                error.external_message
            );
        }
    }

    // Kills a recode that drops the new code.
    #[test]
    fn recode_names_the_closer_cause() {
        let error = recode(
            api_error(ErrorCode::RateLimited, "slow down"),
            ErrorCode::SignIn(bencher_json::SignInRefusal::TooManyAttempts),
        );
        assert_eq!(code_of(&error), Some("too_many_attempts"));
        assert_eq!(error.status_code.as_u16(), 429);
        // Kills a recode that leaves the old code's page in the message.
        assert_eq!(
            error.external_message,
            "slow down\nDocs: https://bencher.dev/docs/reference/errors/too_many_attempts/"
        );
    }

    #[test]
    fn is_conflict_true_for_conflict_error() {
        let error = api_error(ErrorCode::AlreadyRevoked, "duplicate resource");
        assert!(is_conflict(&error));
    }

    // A transient `SQLITE_BUSY` ("database is locked") is reclassified to a retryable 503,
    // not a 409 conflict, so clients retry instead of dropping the request.
    #[test]
    fn service_unavailable_error_is_retryable_503() {
        let error = service_unavailable_error(ErrorCode::ServerBusy, "database is locked");
        assert_eq!(error.status_code, ErrorStatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(code_of(&error), Some("server_busy"));
        assert!(!is_conflict(&error));
        assert!(
            error
                .external_message
                .ends_with("\nDocs: https://bencher.dev/docs/reference/errors/server_busy/")
        );
    }

    // Kills a locked database answered as a non-retryable 409 or 500, or as a panic in a debug
    // build, a lock from `issue_error` that drops the error ID its Sentry event carries, and any
    // other error of `issue_error` answered as retryable.
    #[test]
    fn locked_database_is_a_retryable_503() {
        for error in [
            resource_conflict_error(BencherResource::Alert, "an-alert", "database is locked"),
            issue_error("Failed to write", "Failed to write:", "database is locked"),
        ] {
            assert_eq!(error.status_code, ErrorStatusCode::SERVICE_UNAVAILABLE);
            assert_eq!(code_of(&error), Some("server_busy"));
            assert_eq!(
                error.external_message.lines().next(),
                Some("Service temporarily unavailable, please retry.")
            );
        }
        let error = issue_error("Failed to write", "Failed to write:", "database is locked");
        assert!(
            error
                .external_message
                .split_once("Error ID: ")
                .is_some_and(|(_, id)| error.internal_message.contains(id)),
            "{error:?}"
        );
        let error = issue_error("Failed to write", "Failed to write:", "disk I/O error");
        assert_eq!(error.status_code, ErrorStatusCode::INTERNAL_SERVER_ERROR);
    }

    #[test]
    fn is_conflict_false_for_not_found_error() {
        let error = api_error(ErrorCode::UploadNotFound, "missing");
        assert!(!is_conflict(&error));
    }

    #[test]
    fn is_conflict_false_for_bad_request_error() {
        let error = api_error(ErrorCode::InvalidBody, "bad input");
        assert!(!is_conflict(&error));
    }

    #[test]
    fn is_conflict_true_for_resource_conflict_error() {
        let error =
            resource_conflict_error(BencherResource::Project, "test-project", "UNIQUE failed");
        assert!(is_conflict(&error));
        assert_eq!(code_of(&error), Some("project_conflict"));
    }

    #[test]
    fn project_auth_state_public_authenticated_returns_forbidden() {
        let error = ProjectAuthState::new(true, true).auth_error("my-project", "view");
        assert_eq!(error.status_code, ClientErrorStatusCode::FORBIDDEN);
        assert_eq!(code_of(&error), Some("permission_denied"));
        assert!(
            error.external_message.contains("access denied"),
            "expected access denied message, got: {}",
            error.external_message
        );
        assert!(
            error.external_message.contains("public"),
            "expected public hint, got: {}",
            error.external_message
        );
    }

    #[test]
    fn project_auth_state_public_anonymous_returns_unauthorized() {
        let error = ProjectAuthState::new(true, false).auth_error("my-project", "view");
        assert_eq!(error.status_code, ClientErrorStatusCode::UNAUTHORIZED);
        assert_eq!(code_of(&error), Some("authentication_required"));
        assert!(
            error.external_message.contains("Authentication required"),
            "expected Authentication required wording, got: {}",
            error.external_message
        );
    }

    #[test]
    fn project_auth_state_private_returns_the_error_of_a_failed_lookup() {
        let lookup = resource_not_found_error(
            BencherResource::Project,
            "my-project",
            diesel::result::Error::NotFound,
        );
        for is_authenticated in [true, false] {
            let error =
                ProjectAuthState::new(false, is_authenticated).auth_error("my-project", "view");
            assert_eq!(error.status_code, ClientErrorStatusCode::NOT_FOUND);
            assert_eq!(code_of(&error), Some("project_not_found"));
            assert_eq!(error.external_message, lookup.external_message);
        }
    }
}
