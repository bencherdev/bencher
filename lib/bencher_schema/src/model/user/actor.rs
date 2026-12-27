use async_trait::async_trait;
use bencher_json::{Jwt, ProjectKey, ProjectKeyHash};
use diesel::OptionalExtension as _;
use dropshot::{
    ApiEndpointBodyContentType, ExtensionMode, ExtractorMetadata, HttpError, RequestContext,
    ServerContext, SharedExtractor,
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

use super::{
    auth::BearerToken,
    public::{PubBearerToken, PublicUser},
    session::cookie::CookieCredential,
};

#[derive(Clone)]
pub enum ApiActor {
    Public(PublicUser),
    ProjectKey(ProjectKeyActor),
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

impl From<super::auth::AuthUser> for ApiActor {
    fn from(auth_user: super::auth::AuthUser) -> Self {
        Self::Public(PublicUser::from(auth_user))
    }
}

/// The request's `Authorization` bearer credential, or, from a request without that header,
/// its session cookie.
pub struct PubProjectBearerToken(Option<ActorCredential>);

impl PubProjectBearerToken {
    /// The request's bearer credential alone, never its session cookie.
    pub fn bearer_only(headers: &HeaderMap) -> Self {
        Self(bearer(headers))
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
        let headers = rqctx.request.headers();
        Ok(if headers.contains_key(bencher_json::AUTHORIZATION) {
            Self::bearer_only(headers)
        } else {
            Self(CookieCredential::from_request(&rqctx.request).map(ActorCredential::Session))
        })
    }

    fn metadata(_body_content_type: ApiEndpointBodyContentType) -> ExtractorMetadata {
        ExtractorMetadata {
            extension_mode: ExtensionMode::None,
            parameters: Vec::new(),
        }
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

    pub fn is_auth(&self) -> bool {
        match self {
            Self::Public(public_user) => public_user.is_auth(),
            Self::ProjectKey(_) => true,
        }
    }

    pub fn user_id(&self) -> Option<UserId> {
        match self {
            Self::Public(public_user) => public_user.user_id(),
            Self::ProjectKey(_) => None,
        }
    }

    pub fn project_key_id(&self) -> Option<ProjectKeyId> {
        match self {
            Self::Public(_) => None,
            Self::ProjectKey(project_key_actor) => Some(project_key_actor.key_id),
        }
    }

    /// The CI access whose job this is.
    pub fn ci_access_id(&self) -> Option<CiAccessId> {
        match self {
            Self::Public(_) | Self::ProjectKey(_) => None,
        }
    }

    pub async fn from_token(
        log: &Logger,
        context: &ApiContext,
        #[cfg(feature = "plus")] headers: &HeaderMap,
        pub_project_bearer_token: PubProjectBearerToken,
    ) -> Result<Self, HttpError> {
        let bearer_token = match pub_project_bearer_token.0 {
            Some(ActorCredential::Bearer(raw)) => {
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
