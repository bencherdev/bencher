use async_trait::async_trait;
#[cfg(feature = "plus")]
use bencher_json::{CiToken, CiTokenHash, DateTime, GitHubRepositoryName, PullRequestNumber};
use bencher_json::{Jwt, ProjectKey, ProjectKeyHash};
use diesel::OptionalExtension as _;
use dropshot::{
    ApiEndpointBodyContentType, ExtensionMode, ExtractorMetadata, HttpError, RequestContext,
    RequestInfo, ServerContext, SharedExtractor,
};
use http::HeaderMap;
use slog::Logger;

use crate::{
    ApiContext, auth_conn,
    error::{invalid_credential, issue_error},
    model::{
        project::{
            ProjectId, QueryProject,
            ci_access::CiAccessId,
            key::{ProjectKeyId, QueryProjectKey},
        },
        user::UserId,
    },
};
#[cfg(feature = "plus")]
use crate::{
    context::DbConnection,
    model::project::ci_access::{QueryCiAccess, QueryCiToken},
};

#[cfg(feature = "plus")]
use super::auth::refuse_ci_token;
use super::{
    auth::BearerToken,
    public::{PubBearerToken, PublicUser},
    session::cookie::CookieCredential,
};

#[derive(Clone)]
pub enum ApiActor {
    Public(PublicUser),
    ProjectKey(ProjectKeyActor),
    /// A job in CI. Only [`ApiActor::new_with_ci`] and [`ApiActor::from_ci_token`] make one.
    #[cfg(feature = "plus")]
    Ci(CiActor),
}

#[derive(Clone)]
pub struct ProjectKeyActor {
    pub key_id: ProjectKeyId,
    pub project_id: ProjectId,
}

impl ProjectKeyActor {
    /// Whether the key is of the project, if there is one.
    pub fn is_of(&self, project: Option<&QueryProject>) -> bool {
        project.is_some_and(|project| project.id == self.project_id)
    }

    pub fn verify_project(&self, project_id: ProjectId) -> Result<(), HttpError> {
        if project_id == self.project_id {
            Ok(())
        } else {
            Err(invalid_credential())
        }
    }
}

/// A job of the repository that has CI access to a project.
#[cfg(feature = "plus")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CiActor {
    pub access_id: CiAccessId,
    pub project_id: ProjectId,
    pub repository: GitHubRepositoryName,
    /// The pull request that GitHub says the job runs for.
    pub pull_request: Option<PullRequestNumber>,
}

#[cfg(feature = "plus")]
impl CiActor {
    /// Whether the job's CI access is to the project, if there is one.
    pub fn is_of(&self, project: Option<&QueryProject>) -> bool {
        project.is_some_and(|project| project.id == self.project_id)
    }

    pub fn verify_project(&self, project_id: ProjectId) -> Result<(), HttpError> {
        if project_id == self.project_id {
            Ok(())
        } else {
            Err(invalid_credential())
        }
    }

    /// Authenticate by a `bencher_ci_*` token, which works until it expires or its access ends.
    /// Every other case is the same invalid credential.
    fn from_raw(conn: &mut DbConnection, raw: &str, now: DateTime) -> Result<Self, HttpError> {
        let token: CiToken = raw.parse().map_err(|_err| {
            #[cfg(feature = "otel")]
            bencher_otel::ApiMeter::increment(bencher_otel::ApiCounter::CiTokenAuthFailed(
                bencher_otel::CiTokenAuthFailureReason::Invalid,
            ));
            invalid_credential()
        })?;
        let lookup = QueryCiToken::from_hash(conn, &CiTokenHash::from(&token))
            .optional()
            .inspect_err(|err| {
                issue_error(
                    "Failed to look up a CI token",
                    "Failed to look up a CI token by its hash:",
                    err,
                );
            })
            .map_err(|_err| invalid_credential())?;
        let Some((query_token, query_access)) = lookup else {
            #[cfg(feature = "otel")]
            bencher_otel::ApiMeter::increment(bencher_otel::ApiCounter::CiTokenAuthFailed(
                bencher_otel::CiTokenAuthFailureReason::NotFound,
            ));
            return Err(invalid_credential());
        };
        if query_token.is_expired(now) {
            #[cfg(feature = "otel")]
            bencher_otel::ApiMeter::increment(bencher_otel::ApiCounter::CiTokenAuthFailed(
                bencher_otel::CiTokenAuthFailureReason::Expired,
            ));
            return Err(invalid_credential());
        }
        if query_access.ended.is_some() {
            #[cfg(feature = "otel")]
            bencher_otel::ApiMeter::increment(bencher_otel::ApiCounter::CiTokenAuthFailed(
                bencher_otel::CiTokenAuthFailureReason::Ended,
            ));
            return Err(invalid_credential());
        }
        let QueryCiAccess {
            id,
            project_id,
            full_name,
            ..
        } = query_access;
        Ok(Self {
            access_id: id,
            project_id,
            repository: full_name,
            pull_request: query_token.pull_request,
        })
    }
}

impl From<super::auth::AuthUser> for ApiActor {
    fn from(auth_user: super::auth::AuthUser) -> Self {
        Self::Public(PublicUser::from(auth_user))
    }
}

/// The request's `Authorization` bearer credential, or, from a request without that header,
/// its session cookie. A request with a CI token is refused before its body is read.
pub struct PubProjectBearerToken(Option<ActorCredential>);

/// [`PubProjectBearerToken`] for an endpoint that takes a CI token too, which only
/// [`ApiActor::from_ci_token`] turns into an actor.
pub struct PubCiBearerToken(PubProjectBearerToken);

impl PubProjectBearerToken {
    /// The request's bearer credential alone, never its session cookie.
    pub fn bearer_only(headers: &HeaderMap) -> Self {
        Self(bearer(headers))
    }

    /// The request's credential, whatever its kind.
    fn any(request: &RequestInfo) -> Self {
        let headers = request.headers();
        if headers.contains_key(bencher_json::AUTHORIZATION) {
            Self::bearer_only(headers)
        } else {
            Self(CookieCredential::from_request(request).map(ActorCredential::Session))
        }
    }

    /// The request's bearer credential, if it is a JSON Web Token.
    pub fn jwt(&self) -> Option<Jwt> {
        if let Some(ActorCredential::Bearer(raw)) = &self.0 {
            raw.parse().ok()
        } else {
            None
        }
    }
}

#[async_trait]
impl SharedExtractor for PubProjectBearerToken {
    async fn from_request<Context: ServerContext>(
        rqctx: &RequestContext<Context>,
    ) -> Result<Self, HttpError> {
        let token = Self::any(&rqctx.request);
        #[cfg(feature = "plus")]
        if let Some(ActorCredential::Bearer(raw)) = &token.0 {
            refuse_ci_token(raw)?;
        }
        Ok(token)
    }

    fn metadata(_body_content_type: ApiEndpointBodyContentType) -> ExtractorMetadata {
        ExtractorMetadata {
            extension_mode: ExtensionMode::None,
            parameters: Vec::new(),
        }
    }
}

impl PubCiBearerToken {
    /// The request's bearer credential, if it is a JSON Web Token.
    pub fn jwt(&self) -> Option<Jwt> {
        self.0.jwt()
    }
}

/// For an endpoint that refuses a CI token and shares its handler with one that takes it.
impl From<PubProjectBearerToken> for PubCiBearerToken {
    fn from(pub_project_bearer_token: PubProjectBearerToken) -> Self {
        Self(pub_project_bearer_token)
    }
}

#[async_trait]
impl SharedExtractor for PubCiBearerToken {
    async fn from_request<Context: ServerContext>(
        rqctx: &RequestContext<Context>,
    ) -> Result<Self, HttpError> {
        Ok(Self(PubProjectBearerToken::any(&rqctx.request)))
    }

    fn metadata(body_content_type: ApiEndpointBodyContentType) -> ExtractorMetadata {
        PubProjectBearerToken::metadata(body_content_type)
    }
}

impl ApiActor {
    pub async fn new(rqctx: &RequestContext<ApiContext>) -> Result<Self, HttpError> {
        let pub_project_bearer_token = PubProjectBearerToken::from_request(rqctx).await?;
        Self::from_token(
            &rqctx.log,
            rqctx.context(),
            #[cfg(feature = "plus")]
            rqctx.request.headers(),
            pub_project_bearer_token,
        )
        .await
    }

    /// [`Self::new`] for a path that takes bearer credentials alone and never reads a session
    /// cookie.
    pub async fn new_bearer_only(rqctx: &RequestContext<ApiContext>) -> Result<Self, HttpError> {
        Self::from_token(
            &rqctx.log,
            rqctx.context(),
            #[cfg(feature = "plus")]
            rqctx.request.headers(),
            PubProjectBearerToken::bearer_only(rqctx.request.headers()),
        )
        .await
    }

    /// [`Self::new`] for a path that takes a CI token too.
    pub async fn new_with_ci(rqctx: &RequestContext<ApiContext>) -> Result<Self, HttpError> {
        let pub_ci_bearer_token = PubCiBearerToken::from_request(rqctx).await?;
        Self::from_ci_token(
            &rqctx.log,
            rqctx.context(),
            #[cfg(feature = "plus")]
            rqctx.request.headers(),
            pub_ci_bearer_token,
        )
        .await
    }

    pub fn is_auth(&self) -> bool {
        match self {
            Self::Public(public_user) => public_user.is_auth(),
            Self::ProjectKey(_) => true,
            #[cfg(feature = "plus")]
            Self::Ci(_) => true,
        }
    }

    pub fn user_id(&self) -> Option<UserId> {
        match self {
            Self::Public(public_user) => public_user.user_id(),
            Self::ProjectKey(_) => None,
            #[cfg(feature = "plus")]
            Self::Ci(_) => None,
        }
    }

    pub fn project_key_id(&self) -> Option<ProjectKeyId> {
        match self {
            Self::Public(_) => None,
            Self::ProjectKey(project_key_actor) => Some(project_key_actor.key_id),
            #[cfg(feature = "plus")]
            Self::Ci(_) => None,
        }
    }

    /// The CI access whose job this is.
    pub fn ci_access_id(&self) -> Option<CiAccessId> {
        match self {
            Self::Public(_) | Self::ProjectKey(_) => None,
            #[cfg(feature = "plus")]
            Self::Ci(ci_actor) => Some(ci_actor.access_id),
        }
    }

    /// [`Self::from_token`] for an endpoint that takes a CI token too.
    pub async fn from_ci_token(
        log: &Logger,
        context: &ApiContext,
        #[cfg(feature = "plus")] headers: &HeaderMap,
        PubCiBearerToken(pub_project_bearer_token): PubCiBearerToken,
    ) -> Result<Self, HttpError> {
        #[cfg(feature = "plus")]
        if let Some(ActorCredential::Bearer(raw)) = &pub_project_bearer_token.0
            && raw.starts_with(CiToken::PREFIX)
        {
            let ci_actor = CiActor::from_raw(auth_conn!(context), raw, context.clock.now())?;
            slog::info!(
                log,
                "Authenticated CI token";
                "ci_access_id" => ?ci_actor.access_id,
                "project_id" => ?ci_actor.project_id
            );
            return Ok(Self::Ci(ci_actor));
        }
        Self::from_token(
            log,
            context,
            #[cfg(feature = "plus")]
            headers,
            pub_project_bearer_token,
        )
        .await
    }

    pub async fn from_token(
        log: &Logger,
        context: &ApiContext,
        #[cfg(feature = "plus")] headers: &HeaderMap,
        pub_project_bearer_token: PubProjectBearerToken,
    ) -> Result<Self, HttpError> {
        let bearer_token = match pub_project_bearer_token.0 {
            Some(ActorCredential::Bearer(raw)) => {
                // The MCP server comes here with no extractor.
                #[cfg(feature = "plus")]
                refuse_ci_token(&raw)?;
                if raw.starts_with(ProjectKey::PREFIX) {
                    return Self::authenticate_project_key(log, context, &raw).await;
                }
                let bearer_token =
                    BearerToken::from_raw(&raw).map_err(|_err| invalid_credential())?;
                Some(bearer_token)
            },
            Some(ActorCredential::Malformed) => return Err(invalid_credential()),
            Some(ActorCredential::Session(cookie)) => Some(BearerToken::Session(cookie)),
            None => None,
        };
        let pub_bearer_token = PubBearerToken::from(bearer_token);
        let public_user = PublicUser::from_token(
            log,
            context,
            #[cfg(feature = "plus")]
            headers,
            pub_bearer_token,
        )
        .await?;
        Ok(Self::Public(public_user))
    }

    async fn authenticate_project_key(
        log: &Logger,
        context: &ApiContext,
        raw: &str,
    ) -> Result<Self, HttpError> {
        let key: ProjectKey = raw.parse().map_err(|_err| {
            #[cfg(feature = "otel")]
            bencher_otel::ApiMeter::increment(bencher_otel::ApiCounter::ProjectKeyAuthFailed(
                bencher_otel::ProjectKeyAuthFailureReason::Invalid,
            ));
            invalid_credential()
        })?;
        let key_hash = ProjectKeyHash::from(&key);

        let now = context.clock.now();
        let query_key = QueryProjectKey::from_hash(auth_conn!(context), &key_hash, now)
            .optional()
            .inspect_err(|err| {
                issue_error(
                    "Failed to lookup project key",
                    &format!("Failed to lookup project key by hash: {key_hash}"),
                    err,
                );
            })
            .map_err(|_err| invalid_credential())?
            .ok_or_else(|| {
                #[cfg(feature = "otel")]
                bencher_otel::ApiMeter::increment(bencher_otel::ApiCounter::ProjectKeyAuthFailed(
                    bencher_otel::ProjectKeyAuthFailureReason::NotFound,
                ));
                invalid_credential()
            })?;

        slog::info!(
            log,
            "Authenticated project key";
            "project_key_uuid" => %query_key.uuid,
            "project_id" => ?query_key.project_id
        );

        let key_id = query_key.id;
        let project_id = query_key.project_id;

        Ok(Self::ProjectKey(ProjectKeyActor { key_id, project_id }))
    }
}

enum ActorCredential {
    Bearer(String),
    /// An `Authorization` header that holds no bearer credential.
    Malformed,
    Session(CookieCredential),
}

fn bearer(headers: &HeaderMap) -> Option<ActorCredential> {
    let authorization = headers.get(bencher_json::AUTHORIZATION)?;
    Some(
        authorization
            .to_str()
            .ok()
            .and_then(bencher_json::strip_bearer_token)
            .map_or(ActorCredential::Malformed, |raw| {
                ActorCredential::Bearer(raw.to_owned())
            }),
    )
}

#[cfg(test)]
mod tests {
    use bencher_json::{CiToken, CiTokenHash, DateTime, project::ci::CiAccessEnd};
    use chrono::Duration;
    use diesel::{Connection as _, RunQueryDsl as _, connection::SimpleConnection as _};
    use pretty_assertions::assert_eq;

    use super::{CiActor, UserId};
    use crate::{
        context::DbConnection,
        macros::sql::last_insert_rowid,
        model::project::{
            ProjectId,
            ci_access::{CiAccessId, CiGrant, InsertCiAccess, InsertCiToken},
        },
        schema,
        test_util::{create_base_entities, setup_test_db},
    };

    const NOW: DateTime = DateTime::TEST;

    /// A project's access, and a token through it that expires in a minute.
    fn job(conn: &mut DbConnection) -> (ProjectId, CiAccessId, CiToken) {
        let project_id = create_base_entities(conn).project_id;
        // No user matters here, so the row that the access names is left out.
        conn.batch_execute("PRAGMA foreign_keys = OFF").unwrap();
        let grant = CiGrant {
            user_id: UserId::default(),
            issuer: "https://token.actions.githubusercontent.com"
                .parse()
                .unwrap(),
            repository_id: 1_296_269.try_into().unwrap(),
            owner_id: 583_231.try_into().unwrap(),
            full_name: "octo-cat/hello-world".parse().unwrap(),
        };
        diesel::insert_into(schema::ci_access::table)
            .values(InsertCiAccess::new(project_id, grant, None, NOW))
            .execute(conn)
            .unwrap();
        let access_id = diesel::select(last_insert_rowid())
            .get_result(conn)
            .unwrap();
        let token = CiToken::generate();
        diesel::insert_into(schema::ci_token::table)
            .values(InsertCiToken {
                ci_access_id: access_id,
                token_hash: CiTokenHash::from(&token),
                pull_request: Some(1842.try_into().unwrap()),
                created: NOW,
                expiration: NOW + Duration::minutes(1),
            })
            .execute(conn)
            .unwrap();
        (project_id, access_id, token)
    }

    // Kills a job of another project, access, repository, or pull request than its token's.
    #[test]
    fn a_ci_token_names_its_job() {
        let mut conn = setup_test_db();
        let (project_id, access_id, token) = job(&mut conn);

        let actor = CiActor::from_raw(&mut conn, token.as_ref(), NOW).unwrap();

        assert_eq!(
            actor,
            CiActor {
                access_id,
                project_id,
                repository: "octo-cat/hello-world".parse().unwrap(),
                pull_request: Some(1842.try_into().unwrap()),
            }
        );
        actor.verify_project(project_id).unwrap();
        actor.verify_project(ProjectId::default()).unwrap_err();
    }

    // Kills a token that outlives its 15 minutes, its access, or its project, one that nobody made,
    // and a refusal that says which of them it was.
    #[test]
    fn a_dead_ci_token_is_an_invalid_credential() {
        let mut conn = setup_test_db();
        let (project_id, access_id, token) = job(&mut conn);
        let mut answer = |raw: &str, secs: i64, sql: &str| {
            let mut answer = None;
            conn.test_transaction(|conn| {
                conn.batch_execute(sql)?;
                answer = Some(
                    CiActor::from_raw(conn, raw, NOW + Duration::seconds(secs))
                        .map(|actor| actor.access_id)
                        .map_err(|error| (error.status_code.as_u16(), error.external_message)),
                );
                diesel::QueryResult::Ok(())
            });
            answer.unwrap()
        };
        let raw = token.as_ref();
        assert_eq!(answer(raw, 59, ""), Ok(access_id));

        let refused = answer("bencher_ci_short", 0, "").unwrap_err();
        assert_eq!(refused.0, 401);
        let ended = format!(
            "UPDATE ci_access SET ended = 1, end_reason = {} WHERE id = {access_id}",
            CiAccessEnd::Removed as i32
        );
        let deleted = format!("UPDATE project SET deleted = 1 WHERE id = {project_id}");
        for (raw, secs, sql) in [
            (CiToken::generate().as_ref(), 0, ""),
            (raw, 60, ""),
            (raw, 0, ended.as_str()),
            (raw, 0, deleted.as_str()),
        ] {
            assert_eq!(answer(raw, secs, sql), Err(refused.clone()), "{secs} {sql}");
        }
    }
}
