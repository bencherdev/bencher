use bencher_json::{
    DateTime, JsonOAuthAuthorization, JsonOAuthAuthorizationClient, JsonOAuthAuthorizationRedirect,
    JsonOAuthSetup, JsonSetupProposal, NonEmpty, OAuthAuthorizationUuid, OAuthClientId,
    OAuthCodeChallenge, OAuthCodeHash, OAuthDevice, OAuthGrantUuid, OAuthMaxAge, OAuthNonce,
    OAuthRedirectUri, OAuthRequestState, OAuthResource, OAuthScopes, ProjectUuid,
};
use chrono::TimeDelta;
use diesel::{
    ExpressionMethods as _, JoinOnDsl as _, NullableExpressionMethods as _, OptionalExtension as _,
    QueryDsl as _, RunQueryDsl as _, SelectableHelper as _,
    dsl::{exists, not},
};

use crate::{
    context::{DbConnection, OAuthServer},
    schema,
};

use super::{
    QueryUser, UserId,
    key::{QueryUserKey, UserKeyId},
    oauth::{OAuthGrantId, QueryOAuthGrant, earliest},
    oauth_setup::QueryOAuthSetup,
};

crate::macros::typed_id::typed_id!(OAuthAuthorizationId);

/// How long a user has to answer an app's request to connect.
const PENDING: TimeDelta = TimeDelta::minutes(30);
/// How long an app has to exchange its authorization code.
pub(super) const CODE: TimeDelta = TimeDelta::minutes(5);
/// How long a grant lasts at most.
const GRANT: TimeDelta = TimeDelta::days(365);

/// An app's request to connect to a user's account: pending until the user answers it,
/// then holding the hash of the authorization code until that expires.
#[derive(Debug, Clone, diesel::Queryable)]
pub struct QueryOAuthAuthorization {
    pub id: OAuthAuthorizationId,
    pub uuid: OAuthAuthorizationUuid,
    pub client_id: OAuthClientId,
    pub client_name: NonEmpty,
    /// The device the Bencher CLI asks from, by its hostname.
    pub device: Option<OAuthDevice>,
    /// Where the client asked to receive the answer, which it registered.
    pub redirect_uri: OAuthRedirectUri,
    pub scope: OAuthScopes,
    pub resource: OAuthResource,
    pub code_challenge: OAuthCodeChallenge,
    pub state: Option<OAuthRequestState>,
    pub nonce: Option<OAuthNonce>,
    /// How recently the client needs its user to have signed in.
    pub max_age: Option<OAuthMaxAge>,
    /// Whether the client asked for refresh tokens.
    pub refresh: bool,
    pub user_id: Option<UserId>,
    /// The user key the request was approved with: a grant made from it dies with the key.
    pub user_key_id: Option<UserKeyId>,
    /// When the approving user signed in, unless they approved with a user key.
    pub auth_time: Option<DateTime>,
    pub code_hash: Option<OAuthCodeHash>,
    pub grant_id: Option<OAuthGrantId>,
    pub created: DateTime,
    pub expiration: DateTime,
}

impl QueryOAuthAuthorization {
    pub fn from_uuid(
        conn: &mut DbConnection,
        uuid: OAuthAuthorizationUuid,
    ) -> diesel::QueryResult<Self> {
        schema::oauth_authorization::table
            .filter(schema::oauth_authorization::uuid.eq(uuid))
            .first(conn)
    }

    /// The request with its setup, and the project that the setup's code was exchanged for.
    pub fn with_setup(
        conn: &mut DbConnection,
        uuid: OAuthAuthorizationUuid,
    ) -> diesel::QueryResult<(Self, Option<QueryOAuthSetup>, Option<ProjectUuid>)> {
        schema::oauth_authorization::table
            .left_join(
                schema::oauth_setup::table
                    .on(schema::oauth_setup::authorization.eq(schema::oauth_authorization::uuid)),
            )
            .left_join(
                schema::project::table
                    .on(schema::oauth_setup::project_id.eq(schema::project::id.nullable())),
            )
            .filter(schema::oauth_authorization::uuid.eq(uuid))
            .select((
                schema::oauth_authorization::all_columns,
                Option::<QueryOAuthSetup>::as_select(),
                schema::project::uuid.nullable(),
            ))
            .first(conn)
    }

    pub fn is_expired(&self, now: DateTime) -> bool {
        self.expiration.timestamp() <= now.timestamp()
    }

    /// Whether the user answered the request, which then holds an authorization code.
    pub fn is_answered(&self) -> bool {
        self.code_hash.is_some()
    }

    /// Whether the request is still waiting for the user's answer.
    pub fn is_pending(
        conn: &mut DbConnection,
        uuid: OAuthAuthorizationUuid,
        now: DateTime,
    ) -> diesel::QueryResult<bool> {
        Ok(Self::live(conn, uuid, now)?.is_some_and(|authorization| !authorization.is_answered()))
    }

    /// Approve a pending request for `user_id`, bound to `user_key_id` when the user approved with
    /// a key, recording the hash of the authorization code the app may exchange until it expires.
    pub fn approve(
        conn: &mut DbConnection,
        uuid: OAuthAuthorizationUuid,
        user_id: UserId,
        user_key_id: Option<UserKeyId>,
        code_hash: &OAuthCodeHash,
        now: DateTime,
    ) -> diesel::QueryResult<OAuthAnswer> {
        Self::approve_with_auth_time(conn, uuid, user_id, user_key_id, None, code_hash, now)
    }

    /// [`Self::approve`], for a user who signed in at `auth_time`. A request that needs a more
    /// recent sign in is denied instead.
    pub fn approve_with_auth_time(
        conn: &mut DbConnection,
        uuid: OAuthAuthorizationUuid,
        user_id: UserId,
        user_key_id: Option<UserKeyId>,
        auth_time: Option<DateTime>,
        code_hash: &OAuthCodeHash,
        now: DateTime,
    ) -> diesel::QueryResult<OAuthAnswer> {
        let Some(mut authorization) = Self::live(conn, uuid, now)? else {
            return Ok(OAuthAnswer::Missing);
        };
        if let Some(user_key_id) = user_key_id {
            let owned = schema::user_key::table
                .filter(schema::user_key::id.eq(user_key_id))
                .filter(schema::user_key::user_id.eq(user_id))
                .count()
                .get_result::<i64>(conn)?;
            if owned != 1 {
                return Ok(OAuthAnswer::ForeignKey);
            }
        }
        if let Some(max_age) = authorization.max_age
            && !auth_time.is_some_and(|auth_time| max_age.admits(auth_time, now))
        {
            let answer = Self::deny(conn, uuid, now)?;
            return Ok(if let OAuthAnswer::Recorded(authorization) = answer {
                OAuthAnswer::LoginRequired(authorization)
            } else {
                answer
            });
        }
        let expiration = now + CODE;
        let updated = diesel::update(
            schema::oauth_authorization::table
                .filter(schema::oauth_authorization::id.eq(authorization.id))
                .filter(schema::oauth_authorization::code_hash.is_null()),
        )
        .set((
            schema::oauth_authorization::user_id.eq(user_id),
            schema::oauth_authorization::user_key_id.eq(user_key_id),
            schema::oauth_authorization::auth_time.eq(auth_time),
            schema::oauth_authorization::code_hash.eq(code_hash),
            schema::oauth_authorization::expiration.eq(expiration),
        ))
        .execute(conn)?;
        if updated == 0 {
            return Ok(OAuthAnswer::Repeated);
        }
        authorization.user_id = Some(user_id);
        authorization.user_key_id = user_key_id;
        authorization.auth_time = auth_time;
        authorization.code_hash = Some(code_hash.clone());
        authorization.expiration = expiration;
        Ok(OAuthAnswer::Recorded(Box::new(authorization)))
    }

    /// Deny a pending request, which deletes it, but for one with a setup, which says that it was
    /// denied.
    pub fn deny(
        conn: &mut DbConnection,
        uuid: OAuthAuthorizationUuid,
        now: DateTime,
    ) -> diesel::QueryResult<OAuthAnswer> {
        if QueryOAuthSetup::exists(conn, uuid)? {
            return QueryOAuthSetup::deny(conn, uuid, now);
        }
        let Some(authorization) = Self::live(conn, uuid, now)? else {
            return Ok(OAuthAnswer::Missing);
        };
        let deleted = diesel::delete(
            schema::oauth_authorization::table
                .filter(schema::oauth_authorization::id.eq(authorization.id))
                .filter(schema::oauth_authorization::code_hash.is_null()),
        )
        .execute(conn)?;
        Ok(if deleted == 0 {
            OAuthAnswer::Repeated
        } else {
            OAuthAnswer::Recorded(Box::new(authorization))
        })
    }

    /// An approved request by the hash of its authorization code, with the user who approved it
    /// and the user key they approved it with.
    pub fn approved(
        conn: &mut DbConnection,
        code_hash: &OAuthCodeHash,
    ) -> diesel::QueryResult<Option<(Self, QueryUser, Option<QueryUserKey>)>> {
        schema::oauth_authorization::table
            .inner_join(
                schema::user::table
                    .on(schema::oauth_authorization::user_id.eq(schema::user::id.nullable())),
            )
            .left_join(
                schema::user_key::table
                    .on(schema::oauth_authorization::user_key_id
                        .eq(schema::user_key::id.nullable())),
            )
            .filter(schema::oauth_authorization::code_hash.eq(code_hash))
            .select((
                schema::oauth_authorization::all_columns,
                schema::user::all_columns,
                schema::user_key::all_columns.nullable(),
            ))
            .first(conn)
            .optional()
    }

    /// Grant what the approved request asked for, recording that its code was exchanged.
    /// The grant lasts a year at most, and no longer than the user key it was approved with.
    pub fn grant(
        &self,
        conn: &mut DbConnection,
        query_user: &QueryUser,
        query_key: Option<&QueryUserKey>,
        now: DateTime,
    ) -> diesel::QueryResult<QueryOAuthGrant> {
        let expiration = query_key.map_or(now + GRANT, |query_key| {
            earliest(now + GRANT, query_key.expiration)
        });
        let uuid = OAuthGrantUuid::new();
        diesel::insert_into(schema::oauth_grant::table)
            .values((
                schema::oauth_grant::uuid.eq(uuid),
                schema::oauth_grant::user_id.eq(query_user.id),
                schema::oauth_grant::user_key_id.eq(self.user_key_id),
                schema::oauth_grant::client_id.eq(&self.client_id),
                schema::oauth_grant::client_name.eq(&self.client_name),
                schema::oauth_grant::device.eq(&self.device),
                schema::oauth_grant::scope.eq(&self.scope),
                schema::oauth_grant::resource.eq(&self.resource),
                schema::oauth_grant::created.eq(now),
                schema::oauth_grant::modified.eq(now),
                schema::oauth_grant::expiration.eq(expiration),
            ))
            .execute(conn)?;
        let query_grant = schema::oauth_grant::table
            .filter(schema::oauth_grant::uuid.eq(uuid))
            .first::<QueryOAuthGrant>(conn)?;
        diesel::update(
            schema::oauth_authorization::table.filter(schema::oauth_authorization::id.eq(self.id)),
        )
        .set(schema::oauth_authorization::grant_id.eq(query_grant.id))
        .execute(conn)?;
        Ok(query_grant)
    }

    /// The request as the consent page shows it, with its `setup`, if any. The Bencher CLI is always
    /// verified, and an outside app only by the configured `oauth` server.
    pub fn into_json(
        self,
        oauth: Option<&OAuthServer>,
        setup: Option<JsonOAuthSetup>,
    ) -> JsonOAuthAuthorization {
        let Self {
            id: _,
            uuid,
            client_id,
            client_name,
            device,
            redirect_uri,
            scope,
            resource: _,
            code_challenge: _,
            state: _,
            nonce: _,
            max_age: _,
            refresh: _,
            user_id: _,
            user_key_id: _,
            auth_time: _,
            code_hash: _,
            grant_id: _,
            created: _,
            expiration,
        } = self;
        JsonOAuthAuthorization {
            uuid,
            client: JsonOAuthAuthorizationClient {
                host: client_id.host(),
                verified: client_id.is_bencher_cli()
                    || oauth.is_some_and(|oauth| {
                        oauth.clients().is_verified(&client_id, &redirect_uri)
                    }),
                id: client_id,
                name: client_name,
            },
            device,
            redirect: JsonOAuthAuthorizationRedirect {
                host: redirect_uri.host(),
                loopback: redirect_uri.is_loopback(),
            },
            scopes: scope.iter().collect(),
            expiration,
            setup,
        }
    }

    /// The request, unless there is none or it expired.
    fn live(
        conn: &mut DbConnection,
        uuid: OAuthAuthorizationUuid,
        now: DateTime,
    ) -> diesel::QueryResult<Option<Self>> {
        Ok(Self::from_uuid(conn, uuid)
            .optional()?
            .filter(|authorization| !authorization.is_expired(now)))
    }
}

/// What became of a request once a user answered it.
#[derive(Debug)]
pub enum OAuthAnswer {
    /// The request was pending, and the answer is recorded: the request as it now stands.
    Recorded(Box<QueryOAuthAuthorization>),
    /// There is no such request, or it expired.
    Missing,
    /// The request was already answered.
    Repeated,
    /// The user key is not the approving user's.
    ForeignKey,
    /// The request needed a more recent sign in than the user's, so it was denied: the request as
    /// it stood.
    LoginRequired(Box<QueryOAuthAuthorization>),
}

/// What an app asked for in its request to connect.
#[derive(Debug, Clone)]
pub struct NewOAuthAuthorization {
    pub client_id: OAuthClientId,
    pub client_name: NonEmpty,
    pub device: Option<OAuthDevice>,
    pub redirect_uri: OAuthRedirectUri,
    pub scope: OAuthScopes,
    pub resource: OAuthResource,
    pub code_challenge: OAuthCodeChallenge,
    pub state: Option<OAuthRequestState>,
    pub nonce: Option<OAuthNonce>,
    pub max_age: Option<OAuthMaxAge>,
    pub refresh: bool,
}

impl NewOAuthAuthorization {
    /// [`Self::insert`], with what the request proposes to set up.
    pub fn insert_with_setup(
        self,
        conn: &mut DbConnection,
        proposal: JsonSetupProposal,
        now: DateTime,
    ) -> diesel::QueryResult<OAuthAuthorizationUuid> {
        let uuid = self.insert(conn, now)?;
        QueryOAuthSetup::insert(conn, uuid, proposal, now, now + PENDING)?;
        Ok(uuid)
    }

    /// Record the request as pending from `now`, after dropping every expired request, but for one
    /// whose setup still says how it ended.
    /// Its UUID is random, since it is all a consent page needs to answer it.
    pub fn insert(
        self,
        conn: &mut DbConnection,
        now: DateTime,
    ) -> diesel::QueryResult<OAuthAuthorizationUuid> {
        QueryOAuthSetup::delete_expired(conn, now)?;
        diesel::delete(
            schema::oauth_authorization::table
                .filter(schema::oauth_authorization::expiration.le(now))
                .filter(not(exists(schema::oauth_setup::table.filter(
                    schema::oauth_setup::authorization.eq(schema::oauth_authorization::uuid),
                )))),
        )
        .execute(conn)?;
        let Self {
            client_id,
            client_name,
            device,
            redirect_uri,
            scope,
            resource,
            code_challenge,
            state,
            nonce,
            max_age,
            refresh,
        } = self;
        let uuid = OAuthAuthorizationUuid::from(uuid::Uuid::new_v4());
        diesel::insert_into(schema::oauth_authorization::table)
            .values(&InsertOAuthAuthorization {
                uuid,
                client_id,
                client_name,
                device,
                redirect_uri,
                scope,
                resource,
                code_challenge,
                state,
                nonce,
                max_age,
                refresh,
                created: now,
                expiration: now + PENDING,
            })
            .execute(conn)?;
        Ok(uuid)
    }
}

#[derive(Debug, diesel::Insertable)]
#[diesel(table_name = schema::oauth_authorization)]
struct InsertOAuthAuthorization {
    uuid: OAuthAuthorizationUuid,
    client_id: OAuthClientId,
    client_name: NonEmpty,
    device: Option<OAuthDevice>,
    redirect_uri: OAuthRedirectUri,
    scope: OAuthScopes,
    resource: OAuthResource,
    code_challenge: OAuthCodeChallenge,
    state: Option<OAuthRequestState>,
    nonce: Option<OAuthNonce>,
    max_age: Option<OAuthMaxAge>,
    refresh: bool,
    created: DateTime,
    expiration: DateTime,
}
