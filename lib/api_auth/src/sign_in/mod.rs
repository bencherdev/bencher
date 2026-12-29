//! Sign in by email: one pending sign-in per browser, proven once by its code or its link.

use bencher_endpoint::{Post, ResponseAccepted};
use bencher_json::{
    BindingSecret, DateTime, Email, JsonSignInEmail, JsonSignedIn, OrganizationUuid, SessionMethod,
    SessionToken, SignInRefusal, TimeZone, UserName,
};
#[cfg(feature = "plus")]
use bencher_json::{NonEmpty, SignInProvider};
use bencher_schema::{
    context::{ApiContext, Body, DbConnection, Message, SignInBody},
    error::{
        ErrorCode, api_error, issue_error, names_a_deleted_row, recode, service_unavailable_error,
    },
    model::{
        organization::{
            QueryOrganization,
            invite::{Accepted, InviteId, QueryInvite},
        },
        user::{
            InsertUser, QueryUser,
            auth::AuthSession,
            session::{
                InsertSession, QuerySession,
                cookie::{
                    CookieCredential, PendingCookie, SessionCookie, passes_same_origin_check,
                },
            },
            sign_in::{
                InsertPendingSignIn, QueryPendingSignIn, RESEND_WAIT, SignInContext, SignInSecrets,
            },
        },
    },
    public_conn, write_transaction,
};
#[cfg(feature = "plus")]
use bencher_schema::{
    context::{RateLimiting, SignInEmailCeiling, SignInEmailHold},
    model::organization::sso::QuerySso,
};
use dropshot::{HttpError, RequestInfo};
use http::{HeaderValue, header::SET_COOKIE};
use slog::Logger;

use crate::invite::invalid_invite;

pub mod code;
pub mod email;
pub mod fresh;
pub mod link;

/// One message for a pending sign-in that has expired, ended, or never was.
const ENDED: &str = "This sign-in has ended";
const CROSS_ORIGIN: &str = "A sign-in can come only from the console's own origin";
const LOCKED_CLOUD: &str = "This account is locked. To unlock it, contact support.";
const LOCKED_SELF_HOSTED: &str =
    "This account is locked. To unlock it, contact the administrator of this Bencher server.";

/// Admit a request to a sign-in endpoint: from the console's own origin, and charged to the
/// reader's address.
pub(crate) fn admit(
    log: &Logger,
    context: &ApiContext,
    request: &RequestInfo,
) -> Result<(), HttpError> {
    check_same_origin(context, request)?;
    #[cfg(feature = "plus")]
    charge_attempt(context, context.remote_ip(log, request.headers()))?;
    #[cfg(not(feature = "plus"))]
    let _ = log;
    Ok(())
}

/// [`admit`] a request that may send an email, then pass it through Turnstile, where the server
/// has it.
async fn admit_email(
    log: &Logger,
    context: &ApiContext,
    request: &RequestInfo,
    #[cfg(feature = "plus")] turnstile: Option<&NonEmpty>,
) -> Result<(), HttpError> {
    check_same_origin(context, request)?;
    #[cfg(feature = "plus")]
    {
        let remote_ip = context.remote_ip(log, request.headers());
        charge_attempt(context, remote_ip)?;
        if let Some(verifier) = &context.turnstile
            && let Err(_err) = verifier.verify(log, turnstile, remote_ip).await
        {
            #[cfg(feature = "otel")]
            bencher_otel::ApiMeter::increment(bencher_otel::ApiCounter::SignInRefused(
                bencher_otel::SignInRefusalReason::TurnstileFailed,
            ));
            return Err(api_error(
                ErrorCode::SignIn(SignInRefusal::TurnstileFailed),
                "Turnstile verification failed",
            ));
        }
    }
    #[cfg(not(feature = "plus"))]
    let _ = log;
    Ok(())
}

pub(crate) fn check_same_origin(
    context: &ApiContext,
    request: &RequestInfo,
) -> Result<(), HttpError> {
    if passes_same_origin_check(request.method(), request.headers(), &context.console_url) {
        Ok(())
    } else {
        Err(api_error(
            ErrorCode::SignIn(SignInRefusal::CrossOrigin),
            CROSS_ORIGIN,
        ))
    }
}

#[cfg(feature = "plus")]
fn charge_attempt(
    context: &ApiContext,
    remote_ip: Option<std::net::IpAddr>,
) -> Result<(), HttpError> {
    if let Some(remote_ip) = remote_ip {
        context
            .rate_limiting
            .public_auth_attempt(remote_ip)
            .map_err(|error| refused(error, SignInRefusal::TooManyAttempts))?;
    }
    Ok(())
}

/// The error, with the refusal as its code.
pub(crate) fn refused(error: HttpError, refusal: SignInRefusal) -> HttpError {
    recode(error, ErrorCode::SignIn(refusal))
}

/// The binding secret of the request's pending cookie, if the API honors it.
fn binding(context: &ApiContext, request: &RequestInfo) -> Option<BindingSecret> {
    PendingCookie::new(&context.console_url).binding(request.headers(), &context.relay)
}

pub(crate) fn ended() -> HttpError {
    api_error(ErrorCode::SignIn(SignInRefusal::SignInEnded), ENDED)
}

/// Start a sign-in by email for `email`, carrying `sign_in_context`, under the address's caps,
/// in place of the one the browser holds once its email went out.
pub(crate) async fn email_sign_in(
    log: &Logger,
    context: &ApiContext,
    request: &RequestInfo,
    email: Email,
    sign_in_context: SignInContext,
) -> Result<Emailed, HttpError> {
    email_pending(
        log,
        context,
        request,
        email,
        #[cfg(feature = "plus")]
        SignInEmailCeiling::Address,
        None,
        |email, now| InsertPendingSignIn::new(&context.code_key, email, sign_in_context, now),
    )
    .await
}

/// Start a fresh sign-in that proves `session` again by an email to `email`, as
/// [`email_sign_in`] starts a sign-in, but held to the day's ceiling on the session, by its UUID,
/// which no later session takes, in place of the address's, since the address's own user asks
/// for it from a live session.
pub(crate) async fn email_fresh(
    log: &Logger,
    context: &ApiContext,
    request: &RequestInfo,
    email: Email,
    session: AuthSession,
) -> Result<Emailed, HttpError> {
    email_pending(
        log,
        context,
        request,
        email,
        #[cfg(feature = "plus")]
        SignInEmailCeiling::Session(session.uuid),
        Some(session),
        |email, now| InsertPendingSignIn::fresh(&context.code_key, email, session.id, now),
    )
    .await
}

async fn email_pending<F>(
    log: &Logger,
    context: &ApiContext,
    request: &RequestInfo,
    email: Email,
    #[cfg(feature = "plus")] ceiling: SignInEmailCeiling,
    session: Option<AuthSession>,
    pending: F,
) -> Result<Emailed, HttpError>
where
    F: FnOnce(Email, DateTime) -> Result<(InsertPendingSignIn, SignInSecrets), HttpError>,
{
    let mut held = match hold(
        log,
        context,
        request,
        &email,
        #[cfg(feature = "plus")]
        ceiling,
    ) {
        Ok(held) => held,
        Err(wait) => return Ok(Emailed::Capped { email, wait }),
    };
    let now = context.clock.now();
    let sent = Start::insert(context, pending(email, now)?, session, now)
        .await?
        .send(log, context)
        .await?;
    held.sent();
    if let Some(earlier) = binding(context, request) {
        end_replaced(context, |conn| {
            QueryPendingSignIn::end_binding(conn, &earlier)
        })
        .await;
    }
    Ok(Emailed::Sent(sent))
}

/// What starting a sign-in by email did: emailed the address, or found it at its cap, `wait`
/// seconds from having room.
pub(crate) enum Emailed {
    Sent(Sent),
    Capped { email: Email, wait: u32 },
}

/// Hold an email to `email` against the address's caps, as `request` asks for it, until it is
/// sent; or, at a cap, the seconds until it has room.
fn hold(
    log: &Logger,
    context: &ApiContext,
    request: &RequestInfo,
    email: &Email,
    #[cfg(feature = "plus")] ceiling: SignInEmailCeiling,
) -> Result<Held, u32> {
    #[cfg(feature = "plus")]
    let hold = context
        .rate_limiting
        .sign_in_email(email, context.remote_ip(log, request.headers()), ceiling)
        .map_err(|wait| {
            #[cfg(feature = "otel")]
            bencher_otel::ApiMeter::increment(bencher_otel::ApiCounter::SignInRefused(
                bencher_otel::SignInRefusalReason::AddressCapped,
            ));
            u32::try_from(wait.as_secs()).unwrap_or(u32::MAX)
        })?;
    #[cfg(not(feature = "plus"))]
    let _ = (log, context, request, email);
    Ok(Held {
        #[cfg(feature = "plus")]
        hold: Some((std::sync::Arc::clone(&context.rate_limiting), hold)),
    })
}

/// An email held against its address's caps until it is sent, and given back on any way out
/// that sends nothing, so that only a sent email counts.
struct Held {
    #[cfg(feature = "plus")]
    hold: Option<(std::sync::Arc<RateLimiting>, SignInEmailHold)>,
}

impl Held {
    /// Keep the hold, since its email went out.
    fn sent(&mut self) {
        #[cfg(feature = "plus")]
        {
            self.hold = None;
        }
    }
}

#[cfg(feature = "plus")]
impl Drop for Held {
    fn drop(&mut self) {
        if let Some((rate_limiting, hold)) = self.hold.take() {
            hold.release(&rate_limiting);
        }
    }
}

/// The error of the write that starts a sign-in: the refusal of its invitation when that has ended
/// since it was read, and an internal error otherwise.
pub(crate) fn start_error(body: &str, error: diesel::result::Error) -> HttpError {
    if names_a_deleted_row(&error) {
        invalid_invite()
    } else {
        issue_error("Failed to start a sign-in", body, error)
    }
}

/// A pending sign-in that has started: its row and its secrets.
struct Start {
    insert: InsertPendingSignIn,
    secrets: SignInSecrets,
}

impl Start {
    /// Record a new pending sign-in, for `session` if it is a fresh one, unless that session has
    /// ended.
    async fn insert(
        context: &ApiContext,
        (insert, secrets): (InsertPendingSignIn, SignInSecrets),
        session: Option<AuthSession>,
        now: DateTime,
    ) -> Result<Self, HttpError> {
        let started = write_transaction!(context, |conn| {
            if let Some(session) = session
                && !QuerySession::is_live(conn, session.id, session.uuid)?
            {
                return Ok(false);
            }
            insert.insert(conn, now).map(|()| true)
        })
        .map_err(|e| start_error("Failed to start a sign-in:", e))?;
        if started {
            Ok(Self { insert, secrets })
        } else {
            Err(ended())
        }
    }

    /// Email its code and link.
    async fn send(self, log: &Logger, context: &ApiContext) -> Result<Sent, HttpError> {
        let Self { insert, secrets } = self;
        let SignInSecrets {
            binding,
            link,
            code,
        } = secrets;
        let fresh = insert.session_id.is_some();
        let email = insert.email;
        let link_url = || {
            let mut link_url = context.console_url.join("/auth/confirm").map_err(|e| {
                issue_error(
                    "Failed to make a sign-in link",
                    "Failed to make a sign-in link:",
                    e,
                )
            })?;
            link_url.set_fragment(Some(link.as_ref()));
            Ok::<_, HttpError>(link_url)
        };
        let body = if fresh {
            SignInBody::Fresh {
                code,
                link: link_url()?,
            }
        } else {
            let query_user =
                QueryUser::find_with_email(public_conn!(context), &email).map_err(|e| {
                    issue_error(
                        "Failed to look up a user",
                        "Failed to look up a user to sign in:",
                        e,
                    )
                })?;
            if let Some(query_user) = &query_user
                && query_user.locked
            {
                SignInBody::Locked {
                    support: support_url(context),
                }
            } else {
                SignInBody::Code {
                    sign_up: query_user.is_none(),
                    code,
                    link: link_url()?,
                }
            }
        };
        let message = Message {
            to_name: None,
            to_email: email.clone().into(),
            subject: Some(body.subject()),
            list_unsubscribe: None,
            body: Some(Body::SignIn(body)),
        };
        context
            .messenger
            .send_and_wait(log, message)
            .await
            .map_err(|e| {
                slog::error!(log, "Failed to send a sign-in email: {e}");
                service_unavailable_error(ErrorCode::SignIn(SignInRefusal::EmailFailed), e)
            })?;
        Ok(Sent { email, binding })
    }
}

/// A pending sign-in whose email went out.
pub(crate) struct Sent {
    email: Email,
    binding: BindingSecret,
}

impl Sent {
    /// End it, so that neither its code nor its link works.
    fn end(&self, conn: &mut DbConnection) -> diesel::QueryResult<usize> {
        QueryPendingSignIn::end_binding(conn, &self.binding)
    }

    /// Answer with the cookie that binds it to this browser.
    fn answer(self, context: &ApiContext) -> Result<ResponseAccepted<JsonSignInEmail>, HttpError> {
        let cookie = self.cookie(context)?;
        let mut response = Post::pub_response_accepted(JsonSignInEmail {
            email: self.email,
            resend_after: resend_after(),
            wait: None,
        });
        response.headers_mut().append(SET_COOKIE, cookie);
        Ok(response)
    }

    /// The cookie that binds it to this browser.
    pub(crate) fn cookie(&self, context: &ApiContext) -> Result<HeaderValue, HttpError> {
        PendingCookie::new(&context.console_url)
            .set(&self.binding)
            .map_err(|e| {
                issue_error(
                    "Failed to set the pending sign-in cookie",
                    "Failed to set the pending sign-in cookie:",
                    e,
                )
            })
    }
}

/// The seconds from a new email until its Resend opens.
pub(crate) fn resend_after() -> Option<u32> {
    u32::try_from(RESEND_WAIT.num_seconds()).ok()
}

/// End the pending sign-in a new one replaces, in one write transaction, once the new one's email
/// went out, and return how many `end` ended.
/// Should the write fail, the replaced one lives only until it expires, so the failure is reported
/// and the new sign-in still answers.
async fn end_replaced<F>(context: &ApiContext, end: F) -> Option<usize>
where
    F: FnOnce(&mut DbConnection) -> diesel::QueryResult<usize>,
{
    match write_transaction!(context, |conn| end(conn)) {
        Ok(ended) => Some(ended),
        Err(e) => {
            let _err = issue_error(
                "Failed to end a replaced sign-in",
                "Failed to end the pending sign-in a new one replaces:",
                e,
            );
            None
        },
    }
}

/// The answer for an address at its cap, which sends nothing and changes nothing.
fn capped(email: Email, wait: u32) -> ResponseAccepted<JsonSignInEmail> {
    Post::pub_response_accepted(JsonSignInEmail {
        email,
        resend_after: None,
        wait: Some(wait),
    })
}

/// Where a locked account reaches support, on Bencher Cloud.
fn support_url(context: &ApiContext) -> Option<url::Url> {
    #[cfg(feature = "plus")]
    if context.is_bencher_cloud {
        return context.console_url.join("/help").ok();
    }
    #[cfg(not(feature = "plus"))]
    let _ = context;
    None
}

/// What the browser presents at a sign-in: its device, its time zone, and any session it is signed
/// in to.
pub(crate) struct Presented<'a> {
    pub user_agent: Option<&'a str>,
    /// For an account the sign-in makes.
    pub time_zone: Option<TimeZone>,
    pub session: Option<SessionToken>,
}

impl<'a> Presented<'a> {
    pub(crate) fn new(
        context: &ApiContext,
        request: &'a RequestInfo,
        time_zone: Option<TimeZone>,
    ) -> Self {
        Self {
            time_zone,
            user_agent: request
                .headers()
                .get(http::header::USER_AGENT)
                .and_then(|user_agent| user_agent.to_str().ok()),
            session: CookieCredential::from_request(request).and_then(|cookie| {
                cookie
                    .honored(&context.console_url, &context.relay)?
                    .parse()
                    .ok()
            }),
        }
    }
}

/// What a proof did: signed in, or found the account locked.
enum Proof {
    SignedIn(Box<SignedIn>),
    Locked,
}

pub(crate) struct SignedIn {
    pub user: QueryUser,
    /// The account, if the sign-in made it.
    pub new: Option<InsertUser>,
    /// Whether the user joined the invite's organization.
    pub invited: bool,
    /// Whether the user claimed the organization.
    pub claimed: bool,
    /// The domain whose SSO organization the user joins once the sign-in is in, if that
    /// organization is Enterprise: the email's for an email, Google's hosted domain, and none for
    /// GitHub.
    #[cfg(feature = "plus")]
    pub sso_domain: Option<String>,
    /// The provider the session signed in with, or none for an email.
    #[cfg(feature = "plus")]
    pub provider: Option<SignInProvider>,
    pub token: SessionToken,
    pub context: SignInContext,
}

/// An error inside a sign-in's write transaction, which rolls the whole sign-in back.
pub(crate) enum TxError {
    Db(diesel::result::Error),
    Http(HttpError),
}

impl From<diesel::result::Error> for TxError {
    fn from(error: diesel::result::Error) -> Self {
        Self::Db(error)
    }
}

impl From<HttpError> for TxError {
    fn from(error: HttpError) -> Self {
        Self::Http(error)
    }
}

impl TxError {
    pub(crate) fn into_http(self) -> HttpError {
        match self {
            Self::Db(e) => issue_error("Failed to sign in", "Failed to sign in:", e),
            Self::Http(e) => e,
        }
    }
}

/// Prove the pending sign-in, inside its write transaction: end it, so neither its code nor its
/// link works again, then sign in the address's account, or make one, and begin a session in
/// place of any the browser presented.
fn prove(
    conn: &mut DbConnection,
    pending: &QueryPendingSignIn,
    presented: &Presented<'_>,
    now: DateTime,
) -> Result<Proof, TxError> {
    QueryPendingSignIn::end(conn, pending.id)?;
    let email = &pending.email;
    let (user, new) = if let Some(user) = QueryUser::find_with_email(conn, email)? {
        if user.locked {
            return Ok(Proof::Locked);
        }
        (user, None)
    } else {
        let (insert_user, user) = InsertUser::sign_up(
            conn,
            UserName::from_email(email),
            None,
            email.clone(),
            presented.time_zone.clone(),
            now,
        )?;
        (user, Some(insert_user))
    };
    let (invited, claimed) = join(conn, pending.invite_id, pending.claim, &user, now)?;
    if new.is_some() && !invited && !claimed {
        InsertUser::personal_organization(conn, &user)?;
    }
    QueryUser::verify_email(conn, user.id, email, now)?;
    #[cfg(feature = "plus")]
    let sso_domain = Some(email.domain());
    #[cfg(feature = "plus")]
    let provider = if let Some(pin) = pending.pin()
        && pin.pin(conn, user.id, now)?
    {
        Some(pin.provider)
    } else {
        None
    };
    let token = begin_session(
        conn,
        &user,
        presented,
        #[cfg(feature = "plus")]
        provider,
        now,
    )?;
    Ok(Proof::SignedIn(Box::new(SignedIn {
        user,
        new,
        invited,
        claimed,
        #[cfg(feature = "plus")]
        sso_domain,
        #[cfg(feature = "plus")]
        provider,
        token,
        context: pending.context(),
    })))
}

/// Begin the user's session, signed in by `provider` or else by email, in place of any the browser
/// presented.
pub(crate) fn begin_session(
    conn: &mut DbConnection,
    user: &QueryUser,
    presented: &Presented<'_>,
    #[cfg(feature = "plus")] provider: Option<SignInProvider>,
    now: DateTime,
) -> Result<SessionToken, TxError> {
    if let Some(token) = &presented.session {
        QuerySession::delete_by_token(conn, token)?;
    }
    #[cfg(feature = "plus")]
    let method = provider.map_or(SessionMethod::Email, Into::into);
    #[cfg(not(feature = "plus"))]
    let method = SessionMethod::Email;
    let (session, token) = InsertSession::new(user.id, method, presented.user_agent, now)?;
    session.insert(conn, now)?;
    Ok(token)
}

/// Join the organization the sign-in's invitation or claim names, unless that no longer applies:
/// the invitation ended or expired, the organization is gone, the user already belongs to it, or
/// someone else claimed it. An invitation, applied or not, keeps the claim from being considered.
/// Returns whether the user joined by the invitation, and whether by the claim.
pub(crate) fn join(
    conn: &mut DbConnection,
    invite: Option<InviteId>,
    claim: Option<OrganizationUuid>,
    user: &QueryUser,
    now: DateTime,
) -> Result<(bool, bool), TxError> {
    if let Some(invite) = invite {
        let invited = if let Some((query_invite, _query_organization)) =
            QueryInvite::find(conn, invite, now)?
        {
            query_invite.accept(conn, user, now)? == Accepted::Joined
        } else {
            false
        };
        return Ok((invited, false));
    }
    if let Some(claim) = claim
        && let Some(organization) = QueryOrganization::find(conn, claim)?
    {
        let claimed = organization.claim_with(conn, user.id, now)?.is_some();
        return Ok((false, claimed));
    }
    Ok((false, false))
}

/// Finish a proof: answer with the session's cookie in place of the pending one, or refuse a locked
/// account.
async fn finish(
    log: &Logger,
    context: &ApiContext,
    proof: Proof,
) -> Result<(JsonSignedIn, [HeaderValue; 2]), HttpError> {
    let signed_in = match proof {
        Proof::SignedIn(signed_in) => *signed_in,
        Proof::Locked => return Err(locked(context)),
    };
    let (json, session_cookie) = signed_in.finish(log, context).await?;
    let pending_cookie = PendingCookie::new(&context.console_url).clear();
    Ok((json, [session_cookie, pending_cookie]))
}

impl SignedIn {
    /// Join the SSO organization at the sign-in's domain if it is Enterprise, notify the admins of
    /// a new account, count the sign-in, and answer with the session's cookie.
    pub(crate) async fn finish(
        self,
        log: &Logger,
        context: &ApiContext,
    ) -> Result<(JsonSignedIn, HeaderValue), HttpError> {
        self.finish_with_github(log, context, None).await
    }

    /// With the new account's profile on the server's GitHub, for a GitHub sign-in.
    pub(crate) async fn finish_with_github(
        self,
        log: &Logger,
        context: &ApiContext,
        github: Option<&url::Url>,
    ) -> Result<(JsonSignedIn, HeaderValue), HttpError> {
        let Self {
            user,
            new,
            invited,
            claimed,
            #[cfg(feature = "plus")]
            sso_domain,
            #[cfg(feature = "plus")]
            provider,
            token,
            context: sign_in_context,
        } = self;
        // After the sign-in's write transaction, since whether the organization is Enterprise may
        // take a read from Stripe.
        #[cfg(feature = "plus")]
        let sso_joined = if let Some(domain) = &sso_domain {
            join_sso(log, context, &user, domain).await
        } else {
            false
        };
        #[cfg(feature = "plus")]
        let method = provider.map_or("email", SignInProvider::name);
        #[cfg(not(feature = "plus"))]
        let method = "email";

        if let Some(insert_user) = &new {
            notify_admins(log, context, insert_user, invited, method, github).await?;
        }

        #[cfg(feature = "otel")]
        {
            #[cfg(feature = "plus")]
            let auth_method = provider.map_or(bencher_otel::AuthMethod::Email, |provider| {
                bencher_otel::AuthMethod::OAuth(match provider {
                    SignInProvider::Github => bencher_otel::OAuthProvider::GitHub,
                    SignInProvider::Google => bencher_otel::OAuthProvider::Google,
                })
            });
            #[cfg(not(feature = "plus"))]
            let auth_method = bencher_otel::AuthMethod::Email;
            bencher_otel::ApiMeter::increment(if new.is_some() {
                bencher_otel::ApiCounter::UserSignup(auth_method)
            } else {
                bencher_otel::ApiCounter::UserLogin(auth_method)
            });
            if invited && new.is_none() {
                bencher_otel::ApiMeter::increment(bencher_otel::ApiCounter::UserAccept(Some(
                    auth_method,
                )));
            }
            if claimed {
                bencher_otel::ApiMeter::increment(bencher_otel::ApiCounter::UserClaim);
            }
            #[cfg(feature = "plus")]
            if sso_joined {
                bencher_otel::ApiMeter::increment(bencher_otel::ApiCounter::UserSsoJoin(
                    auth_method,
                ));
            }
        }
        #[cfg(not(feature = "otel"))]
        let _ = claimed;
        #[cfg(all(feature = "plus", not(feature = "otel")))]
        let _ = sso_joined;

        let session_cookie = session_cookie(context, &token)?;
        let SignInContext {
            invite: _,
            claim: _,
            #[cfg(feature = "plus")]
            plan,
            #[cfg(feature = "plus")]
            authorization,
            #[cfg(feature = "plus")]
                pin: _,
        } = sign_in_context;
        let json = JsonSignedIn {
            user: user.into_json(),
            new: new.is_some(),
            #[cfg(feature = "plus")]
            plan,
            #[cfg(feature = "plus")]
            authorization,
        };
        Ok((json, session_cookie))
    }
}

/// The cookie that signs this browser in to the session of `token`.
pub(crate) fn session_cookie(
    context: &ApiContext,
    token: &SessionToken,
) -> Result<HeaderValue, HttpError> {
    SessionCookie::new(&context.console_url)
        .set(token)
        .map_err(|e| {
            issue_error(
                "Failed to set the session cookie",
                "Failed to set the session cookie:",
                e,
            )
        })
}

/// Notify every admin of the new account, with its profile on the server's GitHub for a GitHub
/// sign-in.
async fn notify_admins(
    log: &Logger,
    context: &ApiContext,
    insert_user: &InsertUser,
    invited: bool,
    method: &str,
    github: Option<&url::Url>,
) -> Result<(), HttpError> {
    let notices = insert_user.admin_notices_with_github(
        public_conn!(context),
        &context.console_url,
        invited,
        method,
        github,
    )?;
    for notice in notices {
        if let Err(e) = context.messenger.send_and_wait(log, notice).await {
            slog::error!(log, "Failed to notify an admin of a new user: {e}");
        }
    }
    Ok(())
}

/// Join the user to the SSO organization at `domain`, returning whether they joined it. The
/// sign-in is in by then, so a join that fails is logged and sent to Sentry, and never fails it.
#[cfg(feature = "plus")]
async fn join_sso(log: &Logger, context: &ApiContext, user: &QueryUser, domain: &str) -> bool {
    QuerySso::join_domain(log, context, user, domain)
        .await
        .unwrap_or_else(|e| {
            let uuid = user.uuid;
            slog::error!(
                log,
                "User ({uuid}) signed in without joining by SSO at domain ({domain}): {e}"
            );
            #[cfg(feature = "sentry")]
            sentry::capture_error(&e);
            false
        })
}

/// The refusal of a locked account's proof, which has ended its pending sign-in.
fn locked(context: &ApiContext) -> HttpError {
    let mut error = locked_refusal(context);
    error
        .headers_mut()
        .append(SET_COOKIE, PendingCookie::new(&context.console_url).clear());
    error
}

/// The refusal of a sign-in to a locked account.
pub(crate) fn locked_refusal(context: &ApiContext) -> HttpError {
    let message = if support_url(context).is_some() {
        LOCKED_CLOUD
    } else {
        LOCKED_SELF_HOSTED
    };
    api_error(ErrorCode::SignIn(SignInRefusal::Locked), message)
}
