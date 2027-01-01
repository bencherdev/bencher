use std::{collections::HashMap, fmt, ops::Deref};

use async_trait::async_trait;
#[cfg(feature = "plus")]
use bencher_json::{
    CiToken, OAuthAccessToken, OAuthGrantUuid, OAuthScope, OAuthScopes, UserKeyUuid, UserUuid,
    system::payment::JsonCustomer,
};
use bencher_json::{
    DateTime, Jwt, JwtHash, Sanitize, SessionToken, SessionUuid, SignInRefusal, UserKey,
    UserKeyHash,
};
use bencher_rbac::{
    Organization, Project, Server, User as RbacUser,
    server::Permission,
    user::{OrganizationRoles, ProjectRoles},
};
use diesel::{
    ExpressionMethods as _, OptionalExtension as _, QueryDsl as _, QueryResult, RunQueryDsl as _,
};
use dropshot::{
    ApiEndpointBodyContentType, ExtensionMode, ExtractorMetadata, HttpError, RequestContext,
    ServerContext, SharedExtractor,
};
use oso::{PolarValue, ToPolar};

#[cfg(feature = "plus")]
use crate::context::OAuthServer;
use crate::{
    context::{ApiContext, DbConnection, Rbac},
    error::{BEARER_TOKEN_FORMAT, ErrorCode, api_error, invalid_credential, issue_error},
    model::{
        organization::OrganizationId,
        project::ProjectId,
        user::{
            key::{QueryUserKey, UserKeyId},
            session::{
                FRESH_SIGN_IN_WINDOW, QuerySession, SessionId,
                cookie::{CookieCredential, SessionCookie},
            },
            token::{QueryToken, TokenId},
        },
    },
    public_conn, schema,
};

use super::QueryUser;
#[cfg(feature = "plus")]
use super::oauth::{
    QueryOAuthGrant, authenticate, authenticate_cli, authenticate_cli_grant, is_oauth_credential,
};

const CROSS_ORIGIN_SESSION: &str = "A session can change state only from the console's own origin";
const FRESH_SIGN_IN: &str = "This needs a browser session signed in within the last 10 minutes";

#[derive(Debug, Clone)]
pub struct AuthUser {
    pub user: QueryUser,
    pub organizations: Vec<OrganizationId>,
    pub projects: Vec<OrgProjectId>,
    pub rbac: RbacUser,
    pub credential: AuthCredential,
}

impl AuthUser {
    // This is required due to a limitation in `dropshot` where only four extractors are allowed.
    pub async fn new(rqctx: &RequestContext<ApiContext>) -> Result<Self, HttpError> {
        let bearer_token = BearerToken::from_request(rqctx).await?;
        Self::from_token(rqctx.context(), bearer_token).await
    }

    pub async fn from_token(
        context: &ApiContext,
        bearer_token: BearerToken,
    ) -> Result<Self, HttpError> {
        Self::authenticate(context, bearer_token)
            .await?
            .map_err(|dead| match dead {
                // The browser may hold the session's new cookie by now, which this must not clear.
                DeadSession::Unknown => invalid_credential(),
                DeadSession::Ended => dead_session(&context.console_url),
            })
    }

    /// [`Self::from_token`] for a path open to the public, where a dead session cookie leaves the
    /// request signed out, as `None`.
    pub async fn from_pub_token(
        context: &ApiContext,
        bearer_token: BearerToken,
    ) -> Result<Option<Self>, HttpError> {
        Self::authenticate(context, bearer_token)
            .await
            .map(Result::ok)
    }

    /// The user of the credential, or why its session cookie is dead.
    async fn authenticate(
        context: &ApiContext,
        bearer_token: BearerToken,
    ) -> Result<Result<Self, DeadSession>, HttpError> {
        let now = context.clock.now();
        let (auth_user, renewal) = {
            // Check out a single connection for the entire auth flow:
            // credential resolution and RBAC hydration share one pool checkout.
            let conn = public_conn!(context);
            let (query_user, credential, renewal) = match bearer_token {
                BearerToken::Jwt(jwt) => {
                    let (query_user, query_token) = Self::user_from_api_token(context, conn, &jwt)?;
                    let renewal = query_token
                        .needs_use_recorded(now)
                        .then_some(Renewal::ApiToken(query_token.id));
                    (query_user, AuthCredential::ApiToken, renewal)
                },
                BearerToken::UserKey(key) => {
                    let (query_user, query_key) = Self::user_from_user_key(context, conn, &key)?;
                    (query_user, AuthCredential::UserKey(query_key.id), None)
                },
                #[cfg(feature = "plus")]
                BearerToken::OAuth(token) => {
                    let (query_user, query_grant) = authenticate_cli(context, conn, &token)?;
                    let (query_user, credential) = Self::granted(query_user, &query_grant);
                    (query_user, credential, None)
                },
                BearerToken::Session(cookie) => {
                    let (query_user, query_session) =
                        match Self::user_from_session(context, conn, &cookie, now)? {
                            Ok(found) => found,
                            Err(dead) => return Ok(Err(dead)),
                        };
                    let renewal = query_session
                        .needs_renewal(now)
                        .then_some(Renewal::Session(query_session.id));
                    let session = AuthSession {
                        id: query_session.id,
                        uuid: query_session.uuid,
                        proved: query_session.proved,
                    };
                    (query_user, AuthCredential::Session(session), renewal)
                },
            };

            #[cfg(feature = "plus")]
            charge_request(context, query_user.uuid, credential)?;

            (Self::load_inner(conn, query_user, credential)?, renewal)
        };

        // Written once the read connection is back in its pool.
        if let Some(renewal) = renewal {
            Self::renew(context, renewal, now);
        }

        Ok(Ok(auth_user))
    }

    /// Renew a session or record a token's use, unless the writer is busy or the write fails:
    /// a renewal never holds up or fails the request, and a later use renews instead.
    fn renew(context: &ApiContext, renewal: Renewal, now: DateTime) {
        let Ok(mut conn) = context.database.connection.try_lock() else {
            return;
        };
        let renewed = match renewal {
            Renewal::Session(session_id) => QuerySession::renew(&mut conn, session_id, now),
            Renewal::ApiToken(token_id) => QueryToken::record_use(&mut conn, token_id, now),
        };
        if let Err(e) = renewed {
            let _err = issue_error(
                "Failed to renew a credential",
                "Failed to renew a credential:",
                e,
            );
        }
    }

    /// Record a use of a deprecated user API token, at most once an hour.
    pub fn record_api_token_use(context: &ApiContext, query_token: &QueryToken, now: DateTime) {
        if query_token.needs_use_recorded(now) {
            Self::renew(context, Renewal::ApiToken(query_token.id), now);
        }
    }

    /// Authenticate by a deprecated user API token: the user its row belongs to, unless the row
    /// is revoked or past its expiration, or the user is locked. Its signature and the email it
    /// names count for nothing, and a token with no row fails.
    /// Public so the OCI token endpoint (`api_auth`) checks `docker login` the same way.
    pub fn user_from_api_token(
        context: &ApiContext,
        conn: &mut DbConnection,
        jwt: &Jwt,
    ) -> Result<(QueryUser, QueryToken), HttpError> {
        let lookup = QueryToken::from_hash(conn, &JwtHash::from(jwt))
            .optional()
            .inspect_err(|err| {
                issue_error(
                    "Failed to look up an API token",
                    "Failed to look up an API token by its hash:",
                    err,
                );
            })
            .map_err(|_err| invalid_credential())?;
        let Some((query_user, query_token)) = lookup else {
            return Err(invalid_credential());
        };
        if query_token.revoked.is_some() {
            #[cfg(feature = "otel")]
            bencher_otel::ApiMeter::increment(bencher_otel::ApiCounter::UserTokenRevokedUse);
            return Err(invalid_credential());
        }
        if query_token.is_expired(context.clock.now()) || query_user.locked {
            return Err(invalid_credential());
        }
        Ok((query_user, query_token))
    }

    /// Authenticate by a session cookie: one the API honors, from the console's own origin when
    /// the request changes state, of a session that has not ended, whose user is not locked.
    /// Any other session is dead.
    fn user_from_session(
        context: &ApiContext,
        conn: &mut DbConnection,
        cookie: &CookieCredential,
        now: DateTime,
    ) -> Result<Result<(QueryUser, QuerySession), DeadSession>, HttpError> {
        let console_url = &context.console_url;
        let Some(value) = cookie.honored(console_url, &context.relay) else {
            return Err(missing_credential());
        };
        if !cookie.is_allowed_origin(console_url) {
            #[cfg(feature = "otel")]
            bencher_otel::ApiMeter::increment(bencher_otel::ApiCounter::SessionAuthFailed(
                bencher_otel::SessionAuthFailureReason::CrossOrigin,
            ));
            return Err(api_error(
                ErrorCode::SignIn(SignInRefusal::CrossOrigin),
                CROSS_ORIGIN_SESSION,
            ));
        }

        let Ok(token) = value.parse::<SessionToken>() else {
            #[cfg(feature = "otel")]
            bencher_otel::ApiMeter::increment(bencher_otel::ApiCounter::SessionAuthFailed(
                bencher_otel::SessionAuthFailureReason::Invalid,
            ));
            return Ok(Err(DeadSession::Ended));
        };
        let lookup = QuerySession::from_token(conn, &token)
            .optional()
            .inspect_err(|err| {
                issue_error(
                    "Failed to look up a session",
                    "Failed to look up a session by its token's hash:",
                    err,
                );
            })
            .map_err(|_err| invalid_credential())?;
        let Some((query_user, query_session)) = lookup else {
            #[cfg(feature = "otel")]
            bencher_otel::ApiMeter::increment(bencher_otel::ApiCounter::SessionAuthFailed(
                bencher_otel::SessionAuthFailureReason::NotFound,
            ));
            return Ok(Err(DeadSession::Unknown));
        };
        if query_session.is_expired(now) {
            #[cfg(feature = "otel")]
            bencher_otel::ApiMeter::increment(bencher_otel::ApiCounter::SessionAuthFailed(
                bencher_otel::SessionAuthFailureReason::Expired,
            ));
            return Ok(Err(DeadSession::Ended));
        }
        if query_user.locked {
            #[cfg(feature = "otel")]
            bencher_otel::ApiMeter::increment(bencher_otel::ApiCounter::SessionAuthFailed(
                bencher_otel::SessionAuthFailureReason::Locked,
            ));
            return Ok(Err(DeadSession::Ended));
        }

        Ok(Ok((query_user, query_session)))
    }

    /// Authenticate via a `bencher_user_*` API key.
    /// Performs a single indexed lookup that returns the key row alongside its owning
    /// user. `revoked`, `expiration`, and `user.locked` are checked in Rust so each
    /// failure mode can be reported distinctly via `UserKeyAuthFailureReason` without
    /// a second query. All adverse cases return the same opaque invalid credential
    /// message to avoid leaking which condition tripped.
    /// Public so the OCI token endpoint (`api_auth`) can validate `docker login`
    /// user-key credentials through the exact same checks and telemetry.
    pub fn user_from_user_key(
        context: &ApiContext,
        conn: &mut DbConnection,
        key: &UserKey,
    ) -> Result<(QueryUser, QueryUserKey), HttpError> {
        let key_hash = UserKeyHash::from(key);
        let lookup = QueryUserKey::from_hash(conn, &key_hash);
        Self::live_user_key(context, lookup, format_args!("hash: {key_hash}"))
    }

    /// The user and the key of a lookup, if the key still works.
    fn live_user_key(
        context: &ApiContext,
        lookup: QueryResult<(QueryUser, QueryUserKey)>,
        looked_up_by: fmt::Arguments<'_>,
    ) -> Result<(QueryUser, QueryUserKey), HttpError> {
        let lookup = lookup
            .optional()
            .inspect_err(|err| {
                issue_error(
                    "Failed to lookup user key",
                    &format!("Failed to lookup user key by {looked_up_by}"),
                    err,
                );
            })
            .map_err(|_err| invalid_credential())?;

        let Some((query_user, query_key)) = lookup else {
            #[cfg(feature = "otel")]
            bencher_otel::ApiMeter::increment(bencher_otel::ApiCounter::UserKeyAuthFailed(
                bencher_otel::UserKeyAuthFailureReason::NotFound,
            ));
            return Err(invalid_credential());
        };

        if query_key.revoked.is_some() {
            #[cfg(feature = "otel")]
            bencher_otel::ApiMeter::increment(bencher_otel::ApiCounter::UserKeyAuthFailed(
                bencher_otel::UserKeyAuthFailureReason::Revoked,
            ));
            return Err(invalid_credential());
        }

        if query_key.expiration.timestamp() <= context.clock.now().timestamp() {
            #[cfg(feature = "otel")]
            bencher_otel::ApiMeter::increment(bencher_otel::ApiCounter::UserKeyAuthFailed(
                bencher_otel::UserKeyAuthFailureReason::Expired,
            ));
            return Err(invalid_credential());
        }

        if query_user.locked {
            #[cfg(feature = "otel")]
            bencher_otel::ApiMeter::increment(bencher_otel::ApiCounter::UserKeyAuthFailed(
                bencher_otel::UserKeyAuthFailureReason::Locked,
            ));
            return Err(invalid_credential());
        }

        Ok((query_user, query_key))
    }

    /// Authenticate by a user API key's UUID, for what was made with the key: it is refused as the
    /// key itself is.
    #[cfg(feature = "plus")]
    pub fn from_user_key(
        context: &ApiContext,
        conn: &mut DbConnection,
        uuid: UserKeyUuid,
    ) -> Result<Self, HttpError> {
        let lookup = QueryUserKey::from_uuid(conn, uuid);
        let (query_user, query_key) =
            Self::live_user_key(context, lookup, format_args!("UUID: {uuid}"))?;
        Self::load_inner(conn, query_user, AuthCredential::UserKey(query_key.id))
    }

    /// Authenticate by the UUID of a sign-in of the Bencher CLI, for what was made with it: it is
    /// refused as the sign-in's access token is, and has its power.
    #[cfg(feature = "plus")]
    pub fn from_cli_grant(
        context: &ApiContext,
        conn: &mut DbConnection,
        uuid: OAuthGrantUuid,
    ) -> Result<Self, HttpError> {
        let (query_user, query_grant) = authenticate_cli_grant(context, conn, uuid)?;
        let (query_user, credential) = Self::granted(query_user, &query_grant);
        Self::load_inner(conn, query_user, credential)
    }

    /// The user as a sign-in of the Bencher CLI acts for them.
    #[cfg(feature = "plus")]
    fn granted(
        mut query_user: QueryUser,
        query_grant: &QueryOAuthGrant,
    ) -> (QueryUser, AuthCredential) {
        // Server admin power only for an admin grant, and only while the user holds it.
        query_user.admin &= query_grant.scope.permits(OAuthScope::Admin);
        (query_user, AuthCredential::CliGrant(query_grant.uuid))
    }

    /// Authenticate an OAuth access token presented to the MCP server, returning its scopes.
    /// The user acts without server admin authority, whatever their account holds.
    #[cfg(feature = "plus")]
    pub async fn from_oauth_token(
        context: &ApiContext,
        oauth: &OAuthServer,
        token: &str,
    ) -> Result<(Self, OAuthScopes), HttpError> {
        let conn = public_conn!(context);
        let (mut query_user, query_grant) = authenticate(context, conn, oauth, token)?;
        context.rate_limiting.user_request(query_user.uuid)?;
        query_user.admin = false;
        let credential = AuthCredential::OAuthGrant {
            user_key_id: query_grant.user_key_id,
        };
        let auth_user = Self::load_inner(conn, query_user, credential)?;
        Ok((auth_user, query_grant.scope))
    }

    pub fn reload(&self, conn: &mut DbConnection) -> Result<Self, HttpError> {
        Self::load_inner(conn, self.user.clone(), self.credential)
    }

    /// The user with their roles of now, and without server admin.
    #[cfg(feature = "plus")]
    pub fn without_admin(&self, conn: &mut DbConnection) -> Result<Self, HttpError> {
        let mut query_user = self.user.clone();
        query_user.admin = false;
        Self::load_inner(conn, query_user, self.credential)
    }

    /// Load a user for an internal path, such as OCI, which is never a user session.
    pub fn load(conn: &mut DbConnection, query_user: QueryUser) -> Result<Self, HttpError> {
        Self::load_inner(conn, query_user, AuthCredential::ApiToken)
    }

    fn load_inner(
        conn: &mut DbConnection,
        query_user: QueryUser,
        credential: AuthCredential,
    ) -> Result<Self, HttpError> {
        let (org_ids, org_roles) = Self::organization_roles(conn, &query_user)?;
        let (proj_ids, proj_roles) = Self::project_roles(conn, &query_user)?;

        let rbac = RbacUser {
            admin: query_user.admin,
            locked: query_user.locked,
            organizations: org_roles,
            projects: proj_roles,
        };

        Ok(Self {
            user: query_user,
            organizations: org_ids,
            projects: proj_ids,
            rbac,
            credential,
        })
    }

    fn organization_roles(
        conn: &mut DbConnection,
        query_user: &QueryUser,
    ) -> Result<(Vec<OrganizationId>, OrganizationRoles), HttpError> {
        let roles = schema::organization_role::table
            .inner_join(schema::organization::table)
            .filter(schema::organization_role::user_id.eq(query_user.id))
            .filter(schema::organization::deleted.is_null())
            .order(schema::organization_role::organization_id)
            .select((
                schema::organization_role::organization_id,
                schema::organization_role::role,
            ))
            .load::<(OrganizationId, String)>(conn)
            .map_err(|e| {
                issue_error(
                    "User can't query organization roles",
                    &format!(
                        "My user ({email}) on Bencher failed to query organization roles.",
                        email = query_user.email
                    ),
                    e,
                )
            })?;

        let org_ids = roles.iter().map(|(org_id, _)| *org_id).collect();
        let roles = roles
            .into_iter()
            .filter_map(|(org_id, role)| match role.parse() {
                Ok(role) => Some((org_id.to_string(), role)),
                Err(e) => {
                    let _err = issue_error(
                        "Failed to parse organization role",
                        &format!("My user ({email}) on Bencher has an invalid organization role ({role}).", email = query_user.email),
                        e,
                    );
                    None
                },
            })
            .collect();

        Ok((org_ids, roles))
    }

    fn project_roles(
        conn: &mut DbConnection,
        query_user: &QueryUser,
    ) -> Result<(Vec<OrgProjectId>, ProjectRoles), HttpError> {
        let roles = schema::project_role::table
            .inner_join(schema::project::table)
            .filter(schema::project_role::user_id.eq(query_user.id))
            .filter(schema::project::deleted.is_null())
            .order(schema::project_role::project_id)
            .select((
                schema::project::organization_id,
                schema::project_role::project_id,
                schema::project_role::role,
            ))
            .load::<(OrganizationId, ProjectId, String)>(conn)
            .map_err(|e| {
                issue_error(
                    "User can't query project roles",
                    &format!(
                        "My user ({email}) on Bencher failed to query project roles.",
                        email = query_user.email
                    ),
                    e,
                )
            })?;

        let ids = roles
            .iter()
            .map(|(org_id, project_id, _)| OrgProjectId {
                org_id: *org_id,
                project_id: *project_id,
            })
            .collect();
        let roles = roles
            .into_iter()
            .filter_map(|(_, id, role)| match role.parse() {
                Ok(role) => Some((id.to_string(), role)),
                Err(e) => {
                    let _err = issue_error(
                        "Failed to parse project role",
                        &format!(
                            "My user ({email}) on Bencher has an invalid project role ({role}).",
                            email = query_user.email
                        ),
                        e,
                    );
                    None
                },
            })
            .collect();

        Ok((ids, roles))
    }

    pub fn is_admin(&self, rbac: &Rbac) -> bool {
        rbac.is_allowed_unwrap(self, Permission::Administer, Server)
    }

    /// Whether the request authenticated with a login session rather than a token or key.
    pub fn is_session(&self) -> bool {
        matches!(self.credential, AuthCredential::Session(_))
    }

    /// Refuse a browser session whose reader had not proved who they are within
    /// [`FRESH_SIGN_IN_WINDOW`], as the request's sign-in read the session, so a stolen cookie
    /// alone cannot do what this guards.
    /// A bearer credential passes.
    pub fn check_fresh_sign_in(&self, context: &ApiContext) -> Result<(), HttpError> {
        let AuthCredential::Session(session) = self.credential else {
            return Ok(());
        };
        if session.is_fresh(context.clock.now()) {
            Ok(())
        } else {
            Err(api_error(
                ErrorCode::SignIn(SignInRefusal::FreshSignIn),
                FRESH_SIGN_IN,
            ))
        }
    }

    /// The browser session the request authenticated with, if it presented a session cookie.
    pub fn session_id(&self) -> Option<SessionId> {
        self.session().map(|session| session.id)
    }

    /// The browser session the request authenticated with, as its sign-in read it, if it
    /// presented a session cookie.
    pub fn session(&self) -> Option<AuthSession> {
        if let AuthCredential::Session(session) = self.credential {
            Some(session)
        } else {
            None
        }
    }

    pub fn user_key_id(&self) -> Option<UserKeyId> {
        match self.credential {
            AuthCredential::UserKey(user_key_id) => Some(user_key_id),
            #[cfg(feature = "plus")]
            AuthCredential::OAuthGrant { user_key_id } => user_key_id,
            #[cfg(feature = "plus")]
            AuthCredential::CliGrant(_) => None,
            AuthCredential::Session(_) | AuthCredential::ApiToken => None,
        }
    }

    /// The organizations in which the user has a role and may take `action`. The policy judges each
    /// role once, however many organizations the user has it in.
    pub fn organizations(
        &self,
        rbac: &Rbac,
        action: bencher_rbac::organization::Permission,
    ) -> Vec<OrganizationId> {
        let mut judged = HashMap::new();
        self.organizations
            .iter()
            .copied()
            .filter(|org_id| {
                let organization = Organization::from(*org_id);
                let role = self.rbac.organizations.get(&organization.id).copied();
                *judged.entry(role).or_insert_with(|| {
                    let user = self.rbac.in_organization(&organization);
                    rbac.is_allowed_unwrap(user, action, organization)
                })
            })
            .collect()
    }

    /// The projects in which the user has a role and may take `action`. The policy judges each role
    /// once, with the one in the organization, however many projects the user has it in.
    pub fn projects(
        &self,
        rbac: &Rbac,
        action: bencher_rbac::project::Permission,
    ) -> Vec<ProjectId> {
        let mut judged = HashMap::new();
        self.projects
            .iter()
            .filter(|org_project_id| {
                let project = Project::from(**org_project_id);
                let roles = (
                    self.rbac
                        .organizations
                        .get(&project.organization_id)
                        .copied(),
                    self.rbac.projects.get(&project.id).copied(),
                );
                *judged.entry(roles).or_insert_with(|| {
                    let user = self.rbac.in_project(&project);
                    rbac.is_allowed_unwrap(user, action, project)
                })
            })
            .map(|org_project_id| org_project_id.project_id)
            .collect()
    }

    /// Whether any organization that the user has a role in has a project.
    #[cfg(feature = "plus")]
    pub fn has_project(&self, conn: &mut DbConnection) -> Result<bool, HttpError> {
        diesel::select(diesel::dsl::exists(
            schema::project::table
                .filter(schema::project::organization_id.eq_any(&self.organizations))
                .filter(schema::project::deleted.is_null()),
        ))
        .get_result(conn)
        .map_err(|e| {
            issue_error(
                "Failed to look for a project of a user",
                "Failed to look for a project of a user:",
                e,
            )
        })
    }

    #[cfg(feature = "plus")]
    pub fn rate_limit_invites(&self, context: &ApiContext) -> Result<(), HttpError> {
        context.rate_limiting.user_invite(self.user.uuid)
    }

    #[cfg(feature = "plus")]
    pub fn to_customer(&self) -> JsonCustomer {
        JsonCustomer {
            uuid: self.user.uuid,
            name: self.user.name.clone().into(),
            email: self.user.email.clone(),
        }
    }
}

impl Deref for AuthUser {
    type Target = QueryUser;

    fn deref(&self) -> &Self::Target {
        &self.user
    }
}

impl Sanitize for AuthUser {
    fn sanitize(&mut self) {
        self.user.sanitize();
    }
}

#[derive(Debug, Clone, Copy)]
#[cfg_attr(
    not(feature = "plus"),
    expect(
        variant_size_differences,
        reason = "one credential a request, and a session carries what its sign-in read"
    )
)]
pub enum AuthCredential {
    /// A browser session, by its session cookie.
    Session(AuthSession),
    /// A deprecated user API token, or a user loaded internally.
    ApiToken,
    UserKey(UserKeyId),
    /// An OAuth access token, whose grant dies with the user key it was approved with, if any.
    #[cfg(feature = "plus")]
    OAuthGrant {
        user_key_id: Option<UserKeyId>,
    },
    /// The Bencher CLI's OAuth access token at the REST API, which is never a browser session.
    /// Its server admin power is already in its user's, as its grant allows.
    #[cfg(feature = "plus")]
    CliGrant(OAuthGrantUuid),
}

/// Charge a request to the limit of its credential.
#[cfg(feature = "plus")]
fn charge_request(
    context: &ApiContext,
    user: UserUuid,
    credential: AuthCredential,
) -> Result<(), HttpError> {
    match credential {
        AuthCredential::Session(_) => context.rate_limiting.session_request(user),
        AuthCredential::ApiToken
        | AuthCredential::UserKey(_)
        | AuthCredential::OAuthGrant { .. }
        | AuthCredential::CliGrant(_) => context.rate_limiting.user_request(user),
    }
}

/// A browser session, as the request's sign-in read it.
#[derive(Debug, Clone, Copy)]
pub struct AuthSession {
    pub id: SessionId,
    pub uuid: SessionUuid,
    /// When the reader last proved who they are.
    pub proved: DateTime,
}

impl AuthSession {
    /// Whether the reader proved who they are within [`FRESH_SIGN_IN_WINDOW`] before `now`.
    pub fn is_fresh(&self, now: DateTime) -> bool {
        now.timestamp() < (self.proved + FRESH_SIGN_IN_WINDOW).timestamp()
    }
}

/// Why a session cookie signs no one in.
#[derive(Debug, Clone, Copy)]
enum DeadSession {
    /// No session has its token: the session was deleted, or a fresh sign-in gave it a new one.
    Unknown,
    /// Its token is malformed, or its session has expired or is a locked user's.
    Ended,
}

/// A write a use of a credential leaves for after the request has read what it needs.
#[derive(Debug, Clone, Copy)]
enum Renewal {
    Session(SessionId),
    ApiToken(TokenId),
}

// https://github.com/oxidecomputer/cio/blob/master/dropshot-verify-request/src/bearer.rs
/// A credential extracted from the `Authorization` header, or, from a request without one,
/// its session cookie.
///
/// The two header shapes are distinguished by prefix: `bencher_user_*` is a user API key,
/// anything else is parsed as a JWT.
pub enum BearerToken {
    Jwt(Jwt),
    UserKey(UserKey),
    /// The Bencher CLI's OAuth access token. An outside app's is refused once looked up.
    #[cfg(feature = "plus")]
    OAuth(OAuthAccessToken),
    Session(CookieCredential),
}

impl From<Jwt> for BearerToken {
    fn from(jwt: Jwt) -> Self {
        Self::Jwt(jwt)
    }
}

impl From<UserKey> for BearerToken {
    fn from(key: UserKey) -> Self {
        Self::UserKey(key)
    }
}

impl BearerToken {
    /// Parse a raw (Bearer-prefix-stripped) credential string into a `BearerToken`.
    /// Centralized so the `SharedExtractor` impl and `ApiActor`'s dispatch agree on
    /// the prefix detection rules.
    pub fn from_raw(raw: &str) -> Result<Self, HttpError> {
        #[cfg(feature = "plus")]
        refuse_ci_token(raw)?;
        #[cfg(feature = "plus")]
        if let Ok(token) = raw.parse::<OAuthAccessToken>() {
            return Ok(Self::OAuth(token));
        }
        // Refused before the JWT parse so a refresh token or code gets its own 401 and metric.
        #[cfg(feature = "plus")]
        if is_oauth_credential(raw) {
            #[cfg(feature = "otel")]
            bencher_otel::ApiMeter::increment(bencher_otel::ApiCounter::OAuthTokenAuthFailed(
                bencher_otel::OAuthTokenAuthFailureReason::RestApi,
            ));
            return Err(api_error(
                ErrorCode::TokenNotAccepted,
                "OAuth refresh tokens and authorization codes are not accepted by the REST API. Send the Bencher CLI's access token.",
            ));
        }
        if raw.starts_with(UserKey::PREFIX) {
            raw.parse::<UserKey>().map(Self::UserKey).map_err(|_err| {
                // Mirror `ProjectKeyAuthFailureReason::Invalid` (emitted in
                // `actor.rs::authenticate_project_key`) so crafted
                // `bencher_user_*` probes are observable as a dedicated metric.
                #[cfg(feature = "otel")]
                bencher_otel::ApiMeter::increment(bencher_otel::ApiCounter::UserKeyAuthFailed(
                    bencher_otel::UserKeyAuthFailureReason::Invalid,
                ));
                invalid_credential()
            })
        } else {
            raw.parse::<Jwt>()
                .map(Self::Jwt)
                .map_err(|_err| invalid_credential())
        }
    }

    /// Whether the API honors the credential at all: a session cookie, only in the form the
    /// console's URL calls for, and only from the relay once a relay secret is set.
    pub fn is_honored(&self, context: &ApiContext) -> bool {
        if let Self::Session(cookie) = self {
            cookie
                .honored(&context.console_url, &context.relay)
                .is_some()
        } else {
            true
        }
    }
}

#[async_trait]
impl SharedExtractor for BearerToken {
    async fn from_request<Context: ServerContext>(
        rqctx: &RequestContext<Context>,
    ) -> Result<Self, HttpError> {
        let headers = rqctx.request.headers();

        let Some(authorization) = headers.get(bencher_json::AUTHORIZATION) else {
            return CookieCredential::from_request(&rqctx.request)
                .map(Self::Session)
                .ok_or_else(missing_credential);
        };
        let token = authorization
            .to_str()
            .ok()
            .and_then(bencher_json::strip_bearer_token)
            .ok_or_else(invalid_credential)?;
        Self::from_raw(token)
    }

    fn metadata(_body_content_type: ApiEndpointBodyContentType) -> ExtractorMetadata {
        ExtractorMetadata {
            extension_mode: ExtensionMode::None,
            parameters: Vec::new(),
        }
    }
}

/// Refuse the token of a job in CI, whether it is good or not: it opens only an endpoint that takes
/// a [`PubCiBearerToken`](super::actor::PubCiBearerToken).
#[cfg(feature = "plus")]
pub(super) fn refuse_ci_token(raw: &str) -> Result<(), HttpError> {
    if raw.starts_with(CiToken::PREFIX) {
        Err(ci_token_not_allowed())
    } else {
        Ok(())
    }
}

#[cfg(feature = "plus")]
pub fn ci_token_not_allowed() -> HttpError {
    api_error(
        ErrorCode::CiTokenNotAllowed,
        "The token that a job gets through a project's CI access cannot take this action. Use an API key.",
    )
}

fn missing_credential() -> HttpError {
    api_error(
        ErrorCode::AuthenticationRequired,
        format!("Request is missing \"Authorization\" header. {BEARER_TOKEN_FORMAT}"),
    )
}

/// The answer to a request whose session has ended: the one refusal of a credential, which clears
/// the session's cookie.
pub fn dead_session(console_url: &url::Url) -> HttpError {
    let mut error = invalid_credential();
    error.headers_mut().append(
        http::header::SET_COOKIE,
        SessionCookie::new(console_url).clear(),
    );
    error
}

#[derive(Debug, Clone, Copy)]
pub struct OrgProjectId {
    pub org_id: OrganizationId,
    pub project_id: ProjectId,
}

impl From<OrgProjectId> for Project {
    fn from(org_project_id: OrgProjectId) -> Self {
        Self {
            organization_id: org_project_id.org_id.to_string(),
            id: org_project_id.project_id.to_string(),
        }
    }
}

impl ToPolar for &AuthUser {
    fn to_polar(self) -> PolarValue {
        self.rbac.clone().to_polar()
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use bencher_rbac::{
        Organization, Project, User as RbacUser, init_rbac,
        organization::{
            self,
            Role::{Leader, Member},
        },
        project::{
            self,
            Role::{Developer, Maintainer, Viewer},
        },
    };
    use diesel::RunQueryDsl as _;
    use pretty_assertions::assert_eq;

    use super::{AuthCredential, AuthUser, OrgProjectId};
    use crate::{
        context::Rbac,
        model::{organization::OrganizationId, project::ProjectId, user::QueryUser},
        schema,
        test_util::{create_user, setup_test_db},
    };

    /// A user in 24 organizations with a project each, who has every pair of a role in the
    /// organization and one in its project, twice.
    fn with_every_role(query_user: QueryUser, admin: bool, locked: bool) -> AuthUser {
        let mut organizations = Vec::new();
        let mut projects = Vec::new();
        let mut rbac = RbacUser {
            admin,
            locked,
            organizations: HashMap::new(),
            projects: HashMap::new(),
        };
        for id in 1..=24 {
            let org_id = OrganizationId::from_raw(id);
            let project_id = ProjectId::from_raw(100 - id);
            organizations.push(org_id);
            projects.push(OrgProjectId { org_id, project_id });
            let org_role = match id.rem_euclid(3) {
                0 => None,
                1 => Some(Member),
                _ => Some(Leader),
            };
            let project_role = match id.rem_euclid(4) {
                0 => None,
                1 => Some(Viewer),
                2 => Some(Developer),
                _ => Some(Maintainer),
            };
            rbac.organizations
                .extend(org_role.map(|role| (org_id.to_string(), role)));
            rbac.projects
                .extend(project_role.map(|role| (project_id.to_string(), role)));
        }
        AuthUser {
            user: query_user,
            organizations,
            projects,
            rbac,
            credential: AuthCredential::ApiToken,
        }
    }

    // Kills a list that has more or less than what the policy allows in each organization and in
    // each project alone.
    #[test]
    fn a_list_has_what_the_policy_allows() {
        let mut conn = setup_test_db();
        create_user(&mut conn);
        let query_user = schema::user::table.first::<QueryUser>(&mut conn).unwrap();
        let rbac = Rbac::from(init_rbac().unwrap());

        for (admin, locked) in [(false, false), (false, true), (true, false), (true, true)] {
            let auth_user = with_every_role(query_user.clone(), admin, locked);
            for action in [
                organization::Permission::View,
                organization::Permission::Create,
                organization::Permission::Manage,
            ] {
                let mut expected = auth_user.organizations.clone();
                expected.retain(|org_id| {
                    rbac.is_allowed_unwrap(&auth_user, action, Organization::from(*org_id))
                });
                assert_eq!(
                    auth_user.organizations(&rbac, action),
                    expected,
                    "{action} {admin} {locked}"
                );
            }
            for action in [
                project::Permission::View,
                project::Permission::Create,
                project::Permission::Manage,
            ] {
                let expected = auth_user
                    .projects
                    .iter()
                    .filter(|id| rbac.is_allowed_unwrap(&auth_user, action, Project::from(**id)))
                    .map(|id| id.project_id)
                    .collect::<Vec<_>>();
                assert_eq!(
                    auth_user.projects(&rbac, action),
                    expected,
                    "{action} {admin} {locked}"
                );
            }
        }
    }
}
