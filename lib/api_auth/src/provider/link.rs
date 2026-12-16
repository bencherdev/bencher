//! The one rule that links a provider account to a user. A pinned account signs its user in. A new
//! address signs up, pinned at birth. An address that has an account proves it by email first, and
//! a proof in the browser that ran the provider's sign-in pins the provider account.

use bencher_endpoint::{Post, ResponseOk};
use bencher_json::{
    DateTime, Email, JsonProviderInbox, JsonProviderSignIn, SignInProvider, TimeZone,
};
use bencher_schema::{
    context::{ApiContext, DbConnection},
    error::issue_error,
    model::{
        organization::invite::{InviteId, QueryInvite},
        user::{InsertUser, QueryUser, sign_in::SignInContext},
    },
    public_conn, write_transaction,
};
use dropshot::{HttpError, RequestInfo};
use http::header::SET_COOKIE;
use slog::Logger;
use url::Url;

use super::ProviderAccount;
use crate::sign_in::{
    Emailed, Presented, SignedIn, TxError, begin_session, email_sign_in, join, locked_refusal,
    resend_after,
};

/// Link the provider account by the one rule, and answer: signed in, or the address to prove.
pub(super) async fn link(
    log: &Logger,
    context: &ApiContext,
    request: &RequestInfo,
    account: ProviderAccount,
    carried: SignInContext,
    time_zone: Option<TimeZone>,
) -> Result<ResponseOk<JsonProviderSignIn>, HttpError> {
    let rule = Rule {
        presented: Presented::new(context, request, time_zone),
        account: &account,
        carried: &carried,
        now: context.clock.now(),
    };
    let linked =
        write_transaction!(context, |conn| rule.apply(conn)).map_err(TxError::into_http)?;
    match linked {
        Linked::SignedIn(signed_in) => {
            let github = account.github_profile(context);
            let (json, session_cookie) = signed_in
                .finish_with_github(log, context, github.as_ref())
                .await?;
            let mut response = Post::pub_response_ok(JsonProviderSignIn {
                signed_in: Some(json),
                inbox: None,
                proved: None,
            });
            response.headers_mut().append(SET_COOKIE, session_cookie);
            Ok(response)
        },
        Linked::Locked => Err(locked_refusal(context)),
        Linked::Unproven => prove_first(log, context, request, account, carried).await,
    }
}

impl ProviderAccount {
    /// The account's profile on the server's GitHub, for a GitHub account.
    fn github_profile(&self, context: &ApiContext) -> Option<Url> {
        match self.pin.provider {
            SignInProvider::Github => context
                .github_client
                .as_ref()
                .map(|github| github.host().user(&self.pin.handle)),
            SignInProvider::Google => None,
        }
    }
}

/// What the rule did, inside the sign-in's write transaction.
enum Linked {
    SignedIn(Box<SignedIn>),
    Locked,
    /// The address has an account the provider account is not pinned to.
    Unproven,
}

/// The rule, for one provider account that signed in.
struct Rule<'a> {
    presented: Presented<'a>,
    account: &'a ProviderAccount,
    carried: &'a SignInContext,
    now: DateTime,
}

impl Rule<'_> {
    fn apply(&self, conn: &mut DbConnection) -> Result<Linked, TxError> {
        let Self { account, now, .. } = self;
        if let Some(user) = account.pin.user(conn)? {
            if user.locked {
                return Ok(Linked::Locked);
            }
            account.pin.refresh(conn)?;
            return self.sign_in(conn, user, None);
        }
        if QueryUser::find_with_email(conn, &account.email)?.is_some() {
            return Ok(Linked::Unproven);
        }
        let (insert_user, user) = InsertUser::sign_up(
            conn,
            account.name.clone(),
            None,
            account.email.clone(),
            self.presented.time_zone.clone(),
            *now,
        )?;
        // Pinned to no one, as this same transaction found above.
        let _pinned = account.pin.pin(conn, user.id, *now)?;
        self.sign_in(conn, user, Some(insert_user))
    }

    /// Sign the user in by the provider: join what the sign-in carries, record the address the
    /// provider verified, name Google's hosted domain for the SSO join, and begin the session.
    fn sign_in(
        &self,
        conn: &mut DbConnection,
        user: QueryUser,
        new: Option<InsertUser>,
    ) -> Result<Linked, TxError> {
        let Self {
            presented,
            account,
            carried,
            now,
        } = self;
        // A provider proves only the address it verified, which an invitation must be for.
        let invite = carried.invite.filter(|_| user.email == account.email);
        let (invited, claimed) = join(conn, invite, carried.claim, &user, *now)?;
        if new.is_some() && !invited && !claimed {
            InsertUser::personal_organization(conn, &user)?;
        }
        QueryUser::verify_email(conn, user.id, &account.email, *now)?;
        // Google's hosted domain; a GitHub sign-in has none.
        let sso_domain = account
            .hosted_domain
            .as_ref()
            .map(|domain| domain.as_ref().to_owned());
        let provider = Some(account.pin.provider);
        let token = begin_session(conn, &user, presented, provider, *now)?;
        Ok(Linked::SignedIn(Box::new(SignedIn {
            user,
            new,
            invited,
            claimed,
            sso_domain,
            provider,
            token,
            context: (*carried).clone(),
        })))
    }
}

/// The invitation, if it still applies and is for `email`: a provider proves only the address it
/// verified.
async fn invite_for(
    context: &ApiContext,
    invite: Option<InviteId>,
    email: &Email,
) -> Result<Option<InviteId>, HttpError> {
    let Some(invite) = invite else {
        return Ok(None);
    };
    let found =
        QueryInvite::find(public_conn!(context), invite, context.clock.now()).map_err(|e| {
            issue_error(
                "Failed to find an invitation",
                "Failed to find the invitation a sign-in carries:",
                e,
            )
        })?;
    Ok(found
        .filter(|(query_invite, _query_organization)| query_invite.email == *email)
        .map(|(query_invite, _query_organization)| query_invite.id))
}

/// Email the address, to prove it before the provider account pins, carrying the pin and what the
/// sign-in carries, under the address's cap.
async fn prove_first(
    log: &Logger,
    context: &ApiContext,
    request: &RequestInfo,
    account: ProviderAccount,
    carried: SignInContext,
) -> Result<ResponseOk<JsonProviderSignIn>, HttpError> {
    let ProviderAccount { pin, email, .. } = account;
    let handle = pin.handle.clone();
    let sign_in_context = SignInContext {
        invite: invite_for(context, carried.invite, &email).await?,
        pin: Some(pin),
        ..carried
    };
    let emailed = email_sign_in(log, context, request, email.clone(), sign_in_context).await?;
    let (resend_opens, wait, cookie) = match emailed {
        Emailed::Sent(sent) => (resend_after(), None, Some(sent.cookie(context)?)),
        Emailed::Capped { wait, .. } => (None, Some(wait), None),
    };
    let inbox = JsonProviderInbox {
        handle,
        email,
        resend_after: resend_opens,
        wait,
    };
    let mut response = Post::pub_response_ok(JsonProviderSignIn {
        signed_in: None,
        inbox: Some(inbox),
        proved: None,
    });
    if let Some(cookie) = cookie {
        response.headers_mut().append(SET_COOKIE, cookie);
    }
    Ok(response)
}
