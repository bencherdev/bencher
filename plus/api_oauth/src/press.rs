use std::collections::HashSet;

use bencher_billing::{Biller, PlanId};
use bencher_json::{
    DateTime, JsonOAuthRedirect, JsonSetupChoice, NonEmpty, OAuthCode, OAuthCodeHash,
    OrganizationUuid, SetupPrivate,
};
use bencher_schema::{
    context::{ApiContext, DbConnection},
    error::{ErrorCode, InsertRefusal, api_error},
    model::{
        stored_json::StoredJson,
        user::{
            InsertUser, UserId,
            auth::{AuthCredential, AuthSession, AuthUser},
            oauth_authorization::QueryOAuthAuthorization,
            oauth_setup::{OAuthSetupEnd, QueryOAuthSetup},
        },
    },
    write_transaction,
};
use dropshot::{Body, HttpError};
use http::Response;
use slog::Logger;
use url::Url;

use crate::{
    authorization::{ANSWERED, CLI_NEEDS_A_SESSION, answer, cli_approver, ended, not_recorded},
    checkout::{EarlierCheckout, EndedCheckouts, abandon, begin, check_others, log_lost},
    code::PRESSED_AGAIN,
    judge::{Judged, SetupRefusal, place_with_plan, target},
    response::json,
    setup::{Home, chosen_remote, subscription},
};

const NEEDS_ITS_CHOICES: &str =
    "This request proposes a setup, so it cannot be approved without the choices for it";
const OTHER_REPOSITORY: &str = "The repository is not one that this setup can be for";
const NOT_FOR_SALE: &str = "This server sells no plans, so a setup cannot have Pro. A valid Bencher Plus license of the organization allows private projects.";
const PLAN_CHANGED: &str = "Your organizations or their plans have changed since you approved the setup. Reload the page, and approve it again.";
const NOTHING_TO_BUY: &str = "Nobody can buy Pro for this organization here";

/// Record what the person chose for a setup, and send the CLI a code for it, or the person to Stripe
/// if they buy a plan first. Nothing is made yet, but for the personal organization that the plan is
/// for: the exchange of the code makes all of it.
///
/// Only a browser session that was signed in to lately can press, and once a user has, nobody else.
pub(crate) async fn press(
    log: &Logger,
    context: &ApiContext,
    pending: &QueryOAuthAuthorization,
    query_setup: &QueryOAuthSetup,
    auth_user: &AuthUser,
    choice: Option<JsonSetupChoice>,
    now: DateTime,
) -> Result<Response<Body>, HttpError> {
    if let Some(end) = query_setup.end(pending, now) {
        return Err(ended(end));
    }
    if is_somebody_elses(query_setup, auth_user.id) {
        return Err(api_error(ErrorCode::OAuthRequestAnswered, ANSWERED));
    }
    cli_approver(context, auth_user, pending)?;
    let AuthCredential::Session(AuthSession {
        proved: auth_time, ..
    }) = auth_user.credential
    else {
        return Err(api_error(ErrorCode::SessionRequired, CLI_NEEDS_A_SESSION));
    };
    let choice =
        choice.ok_or_else(|| api_error(ErrorCode::SetupChoiceMissing, NEEDS_ITS_CHOICES))?;
    target(&choice)?;
    check_repository(context, auth_user, query_setup, &choice, now).await?;

    let judged = match place_with_plan(context, auth_user, query_setup, &choice, now).await? {
        Ok(judged) => judged,
        Err(refusal) => {
            log_lost(log, context, auth_user, query_setup, now).await;
            return Err(refusal.into_http_error(context));
        },
    };
    let paying = judged.paying();
    let Judged {
        place: _,
        organization,
        private,
        subscription,
    } = judged;
    // A payment comes before what the plan check says, since the plan may be the one that is paid
    let earlier = EarlierCheckout::read(context, auth_user, query_setup, now).await?;
    let press = Press {
        query_setup,
        auth_user,
        auth_time,
        choice,
        subscription,
        now,
    };
    if private == SetupPrivate::Available {
        earlier.leave(log, context, auth_user, paying, now).await?;
        return press.approve(context).await;
    }
    let refusal = SetupRefusal::PlanEnded(private);
    if !press.choice.pro || private == SetupPrivate::Inactive {
        return Err(refusal.into_http_error(context));
    }
    let Some(biller) = &context.biller else {
        return Err(api_error(ErrorCode::BencherCloudOnly, NOT_FOR_SALE));
    };
    if private == SetupPrivate::Unavailable {
        return Err(api_error(ErrorCode::PermissionDenied, NOTHING_TO_BUY));
    }
    context.rate_limiting.setup_checkout(auth_user.uuid)?;
    if let Some(organization) = organization {
        check_others(context, biller, auth_user, organization, now).await?;
    }
    let url = earlier
        .go_on(log, context, biller, organization)
        .await?
        .url()?;
    press.buy(log, context, biller, organization, url).await
}

/// A press that nothing stands in the way of.
struct Press<'a> {
    /// The setup as it was judged.
    query_setup: &'a QueryOAuthSetup,
    auth_user: &'a AuthUser,
    auth_time: DateTime,
    choice: JsonSetupChoice,
    /// The subscription that the plan was judged by.
    subscription: Option<PlanId>,
    /// When the press came. Stripe, GitHub, and the writer can take a while, and the request can end
    /// meanwhile, so each write takes the clock of its own transaction.
    now: DateTime,
}

impl Press<'_> {
    /// Record the choice with a code for it.
    async fn approve(self, context: &ApiContext) -> Result<Response<Body>, HttpError> {
        let code = OAuthCode::generate();
        let code_hash = OAuthCodeHash::from(&code);
        let pressed = write_transaction!(context, |conn| {
            let now = context.clock.now();
            self.check(conn)?;
            self.record(conn, self.choice.clone(), now)?;
            let authorization = self.query_setup.authorization;
            refused(QueryOAuthSetup::code(conn, authorization, &code_hash, now)?)?;
            QueryOAuthAuthorization::with_setup(conn, authorization).map_err(InsertRefusal::from)
        });
        let (query_authorization, query_setup, _) = pressed.map_err(refusal_error)?;
        count_approval();
        answer(
            context,
            &query_authorization,
            query_setup.as_ref(),
            &[("code", code.as_ref())],
            self.now,
        )
    }

    /// Record the choice, and send the person to Stripe: to `url`, where a session of this setup is
    /// open, or else to a new one.
    async fn buy(
        self,
        log: &Logger,
        context: &ApiContext,
        biller: &Biller,
        organization: Option<OrganizationUuid>,
        url: Option<Url>,
    ) -> Result<Response<Body>, HttpError> {
        let authorization = self.query_setup.authorization;
        let judged = if let Some(organization) = organization {
            EndedCheckouts::end(
                context,
                biller,
                self.auth_user,
                Some(authorization),
                organization,
                self.now,
            )
            .await?
            .unless_paid()?
        } else {
            HashSet::new()
        };
        if let Some(url) = url {
            write_transaction!(context, |conn| {
                self.check(conn)?;
                if let Some(organization) = organization {
                    self.check_plan(conn, organization)?;
                }
                self.record(
                    conn,
                    self.for_organization(organization),
                    context.clock.now(),
                )
            })
            .map_err(refusal_error)?;
            count_approval();
            return to_stripe(url);
        }

        let begun = write_transaction!(context, |conn| self.begin(conn, context, organization));
        let Begun {
            organization,
            is_new_organization,
            session_end,
        } = begun.map_err(refusal_error)??;
        #[cfg(feature = "otel")]
        if is_new_organization {
            bencher_otel::ApiMeter::increment(bencher_otel::ApiCounter::OrganizationCreate);
        }
        #[cfg(not(feature = "otel"))]
        let _ = is_new_organization;
        count_approval();

        let (session, url) = begin(
            context,
            biller,
            self.auth_user,
            authorization,
            organization,
            session_end,
        )
        .await?;
        let kept = write_transaction!(context, |conn| self.keep(
            conn,
            &session,
            organization,
            &judged,
            context.clock.now()
        ));
        if let Err(refusal) = kept {
            abandon(log, context, &session).await;
            return Err(refusal_error(refusal));
        }
        to_stripe(url)
    }

    /// Refuse a press after another one has changed the setup since this one was judged: the checkout
    /// of that one is another, or was one to go on with.
    fn check(&self, conn: &mut DbConnection) -> Result<(), InsertRefusal> {
        let current = QueryOAuthSetup::from_authorization(conn, self.query_setup.authorization)?;
        if is_somebody_elses(&current, self.auth_user.id) {
            return Err(InsertRefusal::Refused(api_error(
                ErrorCode::OAuthRequestAnswered,
                ANSWERED,
            )));
        }
        if current.checkout != self.query_setup.checkout
            || (current.checkout.is_some() && current.choice != self.query_setup.choice)
        {
            return Err(InsertRefusal::Refused(api_error(
                ErrorCode::OAuthRequestAnswered,
                PRESSED_AGAIN,
            )));
        }
        Ok(())
    }

    /// Refuse a press after the organization got another plan than the one that was judged, which can
    /// be the one that the person is about to pay for.
    fn check_plan(
        &self,
        conn: &mut DbConnection,
        organization: OrganizationUuid,
    ) -> Result<(), InsertRefusal> {
        if subscription(conn, organization)? == self.subscription {
            Ok(())
        } else {
            Err(plan_changed())
        }
    }

    fn for_organization(&self, organization: Option<OrganizationUuid>) -> JsonSetupChoice {
        JsonSetupChoice {
            organization,
            ..self.choice.clone()
        }
    }

    fn record(
        &self,
        conn: &mut DbConnection,
        choice: JsonSetupChoice,
        now: DateTime,
    ) -> Result<(), InsertRefusal> {
        refused(QueryOAuthSetup::press(
            conn,
            self.query_setup.authorization,
            self.auth_user.id,
            self.auth_time,
            choice,
            now,
        )?)
    }

    /// Record the choice for a session that is about to be made, with the personal organization of a
    /// person who has none, since the session names the organization. Too little time for a session
    /// ends the request, which a refusal must not take back.
    fn begin(
        &self,
        conn: &mut DbConnection,
        context: &ApiContext,
        organization: Option<OrganizationUuid>,
    ) -> Result<Result<Begun, HttpError>, InsertRefusal> {
        let now = context.clock.now();
        self.check(conn)?;
        let is_new_organization = organization.is_none();
        if let Some(organization) = organization {
            self.check_plan(conn, organization)?;
        } else {
            let reader = self
                .auth_user
                .without_admin(conn)
                .map_err(InsertRefusal::Refused)?;
            // One that the person has got since, as from another setup, can have a plan
            let home = Home::first(conn, context, &reader, now).map_err(InsertRefusal::Refused)?;
            if home.is_some() {
                return Err(plan_changed());
            }
            context
                .rate_limiting
                .create_organization(self.auth_user.uuid)
                .map_err(InsertRefusal::Refused)?;
        }
        let authorization = self.query_setup.authorization;
        let session_end = match QueryOAuthSetup::begin_checkout(conn, authorization, now)? {
            Ok(session_end) => session_end,
            Err(end) => return Ok(Err(ended(end))),
        };
        let organization = if let Some(organization) = organization {
            organization
        } else {
            InsertUser::personal_organization(conn, self.auth_user)
                .map_err(InsertRefusal::Refused)?
                .uuid
        };
        self.record(conn, self.for_organization(Some(organization)), now)?;
        Ok(Ok(Begun {
            organization,
            is_new_organization,
            session_end,
        }))
    }

    /// Keep the new session, unless something came between it and the press: an end of the request, a
    /// press with another choice, a plan of the organization, or another session for it, which is not
    /// one of the `judged`.
    fn keep(
        &self,
        conn: &mut DbConnection,
        session: &NonEmpty,
        organization: OrganizationUuid,
        judged: &HashSet<NonEmpty>,
        now: DateTime,
    ) -> Result<(), InsertRefusal> {
        let authorization = self.query_setup.authorization;
        let current = QueryOAuthSetup::from_authorization(conn, authorization)?;
        let is_same = current.choice == Some(StoredJson(self.for_organization(Some(organization))))
            && (current.checkout.is_none() || current.checkout == self.query_setup.checkout);
        let is_only = QueryOAuthSetup::checkouts(conn, self.auth_user.id, Some(organization), now)?
            .iter()
            .all(|other| other.authorization == authorization || judged.contains(&other.session));
        if !(is_same && is_only) {
            return Err(InsertRefusal::Refused(api_error(
                ErrorCode::OAuthRequestAnswered,
                PRESSED_AGAIN,
            )));
        }
        self.check_plan(conn, organization)?;
        refused(QueryOAuthSetup::checkout(
            conn,
            authorization,
            session,
            now,
        )?)
    }
}

/// What a press has written for a session that Stripe is about to make.
struct Begun {
    organization: OrganizationUuid,
    is_new_organization: bool,
    session_end: DateTime,
}

/// The refusal of a write to a request that ended, which takes back what the transaction wrote.
fn refused(written: Result<(), OAuthSetupEnd>) -> Result<(), InsertRefusal> {
    written.map_err(|end| InsertRefusal::Refused(ended(end)))
}

fn plan_changed() -> InsertRefusal {
    InsertRefusal::Refused(api_error(ErrorCode::OAuthRequestAnswered, PLAN_CHANGED))
}

fn refusal_error(refusal: InsertRefusal) -> HttpError {
    match refusal {
        InsertRefusal::Diesel(error) => not_recorded(error),
        InsertRefusal::Refused(error) => error,
    }
}

fn count_approval() {
    #[cfg(feature = "otel")]
    bencher_otel::ApiMeter::increment(bencher_otel::ApiCounter::OAuthConsent(
        bencher_otel::OAuthConsentKind::ApproveSession,
    ));
}

/// Send the browser to Stripe, which needs no CLI that listens.
fn to_stripe(url: Url) -> Result<Response<Body>, HttpError> {
    json(&JsonOAuthRedirect {
        url,
        hold: false,
        promise: None,
    })
}

/// Whether another user than `user_id` pressed Approve.
fn is_somebody_elses(query_setup: &QueryOAuthSetup, user_id: UserId) -> bool {
    query_setup
        .user_id
        .is_some_and(|presser| presser != user_id)
}

/// Refuse a choice whose repository is none of those that the options name, and one with none for a
/// checkout that has a remote.
async fn check_repository(
    context: &ApiContext,
    auth_user: &AuthUser,
    query_setup: &QueryOAuthSetup,
    choice: &JsonSetupChoice,
    now: DateTime,
) -> Result<(), HttpError> {
    let StoredJson(proposal) = &query_setup.proposal;
    let is_named = if let Some(repository) = &choice.repository {
        chosen_remote(context, auth_user.uuid, proposal, repository, now)
            .await?
            .is_some()
    } else {
        proposal.repositories.is_empty()
    };
    if is_named {
        Ok(())
    } else {
        Err(api_error(ErrorCode::InvalidBody, OTHER_REPOSITORY))
    }
}
