use std::{collections::HashSet, pin::Pin, time::Duration};

use bencher_billing::{
    Biller, BillingCause, BillingError, CheckoutReturn, CheckoutSession, CheckoutStatus,
};
use bencher_json::{
    DateTime, JsonSetupCheckout, JsonSetupOrganization, NonEmpty, OAuthAuthorizationUuid,
    OrganizationUuid, PlanLevel, organization::plan::DEFAULT_PRICE_NAME,
};
use bencher_schema::{
    auth_conn,
    context::ApiContext,
    error::{ErrorCode, api_error, issue_error, service_unavailable_error},
    model::{
        organization::plan::{billing_unavailable, with_billing_cause},
        user::{
            auth::AuthUser,
            oauth_setup::{OAuthSetupCheckout, OtherBuyers, QueryOAuthSetup},
        },
    },
};
use dropshot::HttpError;
use futures_concurrency::future::TryJoin as _;
use slog::Logger;
use url::Url;

use crate::{
    response::consent_page,
    setup::{buyers, subscription},
};

/// How long the calls to Stripe of 1 step may take, all together. The options have 1 step, and a
/// press has several, one after the other.
const STRIPE_TIMEOUT: Duration = Duration::from_secs(10);
const UNRECORDED: &str = "A payment for this setup went through, and its plan is not recorded yet. Reload the page to record it, and then approve the setup again.";
const STRAY: &str = "You have paid for the plan of another organization with this setup, and that plan cannot be recorded now. This setup keeps the payment. To buy Pro for this organization, deny this setup, and run `bencher init` again. Or make a choice that needs no payment.";
const PAID_BY_ANOTHER: &str = "Another Leader of the organization has already paid for its plan, and it is recorded once they open their setup again. Approve this setup with Free or for another organization until then.";

/// A checkout of a setup as Stripe has it now, for an organization where the reader can buy a plan.
#[derive(Debug)]
pub(crate) struct Checkout {
    stored: OAuthSetupCheckout,
    session: CheckoutSession,
    /// Whether the organization has a plan.
    recorded: bool,
}

impl Checkout {
    /// The checkouts of `stored` for one of the `organizations`, whose plans are read.
    pub(crate) fn list(
        sessions: Vec<(OAuthSetupCheckout, CheckoutSession)>,
        organizations: &[JsonSetupOrganization],
    ) -> Vec<Self> {
        sessions
            .into_iter()
            .filter_map(|(stored, session)| {
                let organization = organizations
                    .iter()
                    .find(|organization| can_buy(organization, stored.organization))?;
                Some(Self {
                    recorded: organization
                        .plan
                        .is_some_and(|plan| plan != PlanLevel::Free),
                    stored,
                    session,
                })
            })
            .collect()
    }

    /// The same, with a read of the organizations.
    pub(crate) async fn read(
        context: &ApiContext,
        auth_user: &AuthUser,
        stored: Vec<OAuthSetupCheckout>,
        now: DateTime,
    ) -> Result<Vec<Self>, HttpError> {
        let organizations = stored.iter().map(|stored| stored.organization).collect();
        let (organizations, sessions) = in_time(
            (
                buyers(context, auth_user, organizations, now),
                sessions(context, stored),
            )
                .try_join(),
        )
        .await?;
        Ok(Self::list(sessions, &organizations))
    }

    /// Whether the person has paid for a plan that nothing has recorded.
    fn is_unrecorded(&self) -> bool {
        self.session.is_paid() && !self.recorded
    }

    fn into_json(self) -> JsonSetupCheckout {
        JsonSetupCheckout {
            paid: self.session.is_paid(),
            session: self.stored.session,
            organization: self.stored.organization,
            recorded: self.recorded,
        }
    }
}

/// Whether the reader can buy a plan for the organization `uuid`, which `organization` is. Whoever
/// can make a project in an organization can manage it too.
fn can_buy(organization: &JsonSetupOrganization, uuid: OrganizationUuid) -> bool {
    organization.create && organization.uuid == Some(uuid)
}

/// The checkout that the consent page needs for the request `authorization`: one that is paid and
/// not recorded, its own before the newest of the others, or else its own.
pub(crate) fn offered(
    checkouts: Vec<Checkout>,
    authorization: OAuthAuthorizationUuid,
) -> Option<JsonSetupCheckout> {
    let (mut own, others) = checkouts
        .into_iter()
        .partition::<Vec<_>, _>(|checkout| checkout.stored.authorization == authorization);
    let own = own.pop();
    if own.as_ref().is_some_and(Checkout::is_unrecorded) {
        own
    } else {
        others.into_iter().find(Checkout::is_unrecorded).or(own)
    }
    .map(Checkout::into_json)
}

/// Each of the checkouts that Stripe has, with its session.
pub(crate) async fn sessions(
    context: &ApiContext,
    stored: Vec<OAuthSetupCheckout>,
) -> Result<Vec<(OAuthSetupCheckout, CheckoutSession)>, HttpError> {
    let Some(biller) = &context.biller else {
        return Ok(Vec::new());
    };
    let sessions = stored
        .into_iter()
        .map(async |stored| {
            let session = biller.checkout_session(&stored.session).await?;
            Ok(session.map(|session| (stored, session)))
        })
        .collect::<Vec<_>>()
        .try_join()
        .await
        .map_err(|e: BillingError| billing_unavailable(&e))?;
    Ok(sessions.into_iter().flatten().collect())
}

/// The answer of Stripe, unless it takes too long.
///
/// The type of the answer's future is erased here: it holds Stripe's own types, which nest too deep
/// for the compiler to look through them again in each caller.
pub(crate) fn in_time<'a, T>(
    answer: impl Future<Output = Result<T, HttpError>> + Send + 'a,
) -> impl Future<Output = Result<T, HttpError>> + Send
where
    T: 'a,
{
    let answer: Pin<Box<dyn Future<Output = Result<T, HttpError>> + Send + 'a>> = Box::pin(answer);
    async move {
        tokio::time::timeout(STRIPE_TIMEOUT, answer)
            .await
            .map_err(|elapsed| service_unavailable_error(ErrorCode::BillingUnavailable, elapsed))?
    }
}

/// The checkout of an earlier press on the same request, which a new press has to deal with first,
/// so that a person never has 2 sessions to pay.
pub(crate) struct EarlierCheckout {
    authorization: OAuthAuthorizationUuid,
    stored: Option<OAuthSetupCheckout>,
    /// None also for an organization that was deleted, or whose plan the reader can no longer buy.
    /// Nobody can record a payment for it.
    current: Option<Checkout>,
}

/// What an earlier checkout leaves to a press.
pub(crate) enum Left {
    /// Room for a new session.
    Nothing,
    /// An open session for the same organization, and where the person pays it.
    Open(Url),
    /// A payment that is not the plan of its organization. The setup has room for 1 session, so a
    /// new one would make Bencher forget this one.
    Stray,
}

impl Left {
    /// Where the person pays, if a session is open, unless there is no room for a new one.
    pub(crate) fn url(self) -> Result<Option<Url>, HttpError> {
        match self {
            Self::Nothing => Ok(None),
            Self::Open(url) => Ok(Some(url)),
            Self::Stray => Err(api_error(ErrorCode::SetupRefused, STRAY)),
        }
    }
}

impl EarlierCheckout {
    pub(crate) async fn read(
        context: &ApiContext,
        auth_user: &AuthUser,
        query_setup: &QueryOAuthSetup,
        now: DateTime,
    ) -> Result<Self, HttpError> {
        let stored = query_setup
            .to_checkout()
            .filter(|_| context.biller.is_some());
        let current = if let Some(stored) = stored.clone() {
            Checkout::read(context, auth_user, vec![stored], now)
                .await?
                .pop()
        } else {
            None
        };
        if current.as_ref().is_some_and(Checkout::is_unrecorded) {
            return Err(unrecorded());
        }
        Ok(Self {
            authorization: query_setup.authorization,
            stored,
            current,
        })
    }

    /// End the session unless the person can pay it for `organization`.
    pub(crate) async fn go_on(
        self,
        log: &Logger,
        context: &ApiContext,
        biller: &Biller,
        organization: Option<OrganizationUuid>,
    ) -> Result<Left, HttpError> {
        let Some(stored) = self.stored else {
            return Ok(Left::Nothing);
        };
        let session = match self.current {
            Some(Checkout {
                stored: _,
                session,
                recorded,
            }) if session.status == CheckoutStatus::Open => {
                if !recorded
                    && organization == Some(stored.organization)
                    && let Some(url) = &session.url
                {
                    return stripe_url(url).map(Left::Open);
                }
                let ended = end(biller, &stored.session).await?;
                if !recorded && ended.as_ref().is_some_and(CheckoutSession::is_paid) {
                    return Err(unrecorded());
                }
                ended
            },
            Some(Checkout { session, .. }) => Some(session),
            None => end(biller, &stored.session).await?,
        };
        Ok(
            if let Some(session) = session
                && log_stray(log, context, &stored, &session).await?
            {
                Left::Stray
            } else {
                Left::Nothing
            },
        )
    }

    /// End each session that nobody has to pay for a setup which needs no checkout: its own, and
    /// every other one for `paying`, the organization whose plan it needs, whoever began it.
    pub(crate) async fn leave(
        self,
        log: &Logger,
        context: &ApiContext,
        auth_user: &AuthUser,
        paying: Option<OrganizationUuid>,
        now: DateTime,
    ) -> Result<(), HttpError> {
        let Some(biller) = &context.biller else {
            return Ok(());
        };
        let authorization = self.authorization;
        self.go_on(log, context, biller, None).await?;
        if let Some(organization) = paying {
            let own = EndedCheckouts::end(
                context,
                biller,
                auth_user,
                Some(authorization),
                organization,
                now,
            )
            .await?;
            let others =
                EndedCheckouts::end_of_others(context, biller, auth_user, organization, now)
                    .await?;
            for (stored, session) in own.paid.into_iter().chain(others.paid) {
                log_stray(log, context, &stored, &session).await?;
            }
        }
        Ok(())
    }
}

/// Log a payment that the person can no longer record, for a setup that is about to be refused. The
/// refusal goes out whatever Stripe says.
pub(crate) async fn log_lost(
    log: &Logger,
    context: &ApiContext,
    auth_user: &AuthUser,
    query_setup: &QueryOAuthSetup,
    now: DateTime,
) {
    if let Err(error) = find_lost(log, context, auth_user, query_setup, now).await {
        slog::warn!(
            log,
            "Failed to read the checkout of a refused setup: {}",
            error.internal_message
        );
    }
}

async fn find_lost(
    log: &Logger,
    context: &ApiContext,
    auth_user: &AuthUser,
    query_setup: &QueryOAuthSetup,
    now: DateTime,
) -> Result<(), HttpError> {
    let stored = query_setup.to_checkout().into_iter().collect::<Vec<_>>();
    if stored.is_empty()
        || !Checkout::read(context, auth_user, stored.clone(), now)
            .await?
            .is_empty()
    {
        return Ok(());
    }
    for (stored, session) in in_time(sessions(context, stored)).await? {
        log_stray(log, context, &stored, &session).await?;
    }
    Ok(())
}

/// Whether the person pays for a subscription that is not the plan of its organization. Nobody else
/// hears of it, so the log does.
async fn log_stray(
    log: &Logger,
    context: &ApiContext,
    stored: &OAuthSetupCheckout,
    session: &CheckoutSession,
) -> Result<bool, HttpError> {
    if !session.is_paid() {
        return Ok(false);
    }
    let plan = subscription(auth_conn!(context), stored.organization).map_err(not_listed)?;
    if plan.is_some_and(|plan| session.pays_for(plan)) {
        return Ok(false);
    }
    slog::warn!(
        log,
        "The paid checkout ({}) is not the plan of its organization ({}): the organization has another one, or was deleted, or the person who paid can no longer manage it",
        stored.session,
        stored.organization
    );
    Ok(true)
}

/// Refuse to sell the organization a plan that another of its Leaders has paid for, and that nothing
/// has recorded yet. The person's own sessions for it end, so that they do not pay as well.
pub(crate) async fn check_others(
    context: &ApiContext,
    biller: &Biller,
    auth_user: &AuthUser,
    organization: OrganizationUuid,
    now: DateTime,
) -> Result<(), HttpError> {
    let stored =
        checkouts_of_others(context, auth_user, organization, OtherBuyers::Leaders, now).await?;
    let others = in_time(sessions(context, stored)).await?;
    if !others.iter().any(|(_, session)| session.is_paid()) {
        return Ok(());
    }
    EndedCheckouts::end(context, biller, auth_user, None, organization, now)
        .await?
        .unless_paid()?;
    Err(api_error(ErrorCode::SetupRefused, PAID_BY_ANOTHER))
}

async fn checkouts_of_others(
    context: &ApiContext,
    auth_user: &AuthUser,
    organization: OrganizationUuid,
    others: OtherBuyers,
    now: DateTime,
) -> Result<Vec<OAuthSetupCheckout>, HttpError> {
    QueryOAuthSetup::checkouts_of_others(
        auth_conn!(context),
        auth_user.id,
        organization,
        others,
        now,
    )
    .map_err(not_listed)
}

/// Checkouts for 1 organization, once none of them can be paid any more.
pub(crate) struct EndedCheckouts {
    judged: HashSet<NonEmpty>,
    paid: Vec<(OAuthSetupCheckout, CheckoutSession)>,
}

impl EndedCheckouts {
    /// End the checkouts of the person's requests for `organization`, but not the one of `except`.
    pub(crate) async fn end(
        context: &ApiContext,
        biller: &Biller,
        auth_user: &AuthUser,
        except: Option<OAuthAuthorizationUuid>,
        organization: OrganizationUuid,
        now: DateTime,
    ) -> Result<Self, HttpError> {
        let stored =
            QueryOAuthSetup::checkouts(auth_conn!(context), auth_user.id, Some(organization), now)
                .map_err(not_listed)?
                .into_iter()
                .filter(|stored| except != Some(stored.authorization))
                .collect();
        Self::end_each(context, biller, stored).await
    }

    /// End the checkouts of everybody else for `organization`.
    async fn end_of_others(
        context: &ApiContext,
        biller: &Biller,
        auth_user: &AuthUser,
        organization: OrganizationUuid,
        now: DateTime,
    ) -> Result<Self, HttpError> {
        let stored =
            checkouts_of_others(context, auth_user, organization, OtherBuyers::All, now).await?;
        Self::end_each(context, biller, stored).await
    }

    async fn end_each(
        context: &ApiContext,
        biller: &Biller,
        stored: Vec<OAuthSetupCheckout>,
    ) -> Result<Self, HttpError> {
        let judged = stored.iter().map(|stored| stored.session.clone()).collect();
        let mut paid = Vec::new();
        for (stored, session) in in_time(sessions(context, stored)).await? {
            let session = if session.status == CheckoutStatus::Open {
                end(biller, &stored.session).await?
            } else {
                Some(session)
            };
            paid.extend(
                session
                    .filter(CheckoutSession::is_paid)
                    .map(|session| (stored, session)),
            );
        }
        Ok(Self { judged, paid })
    }

    /// Each session that was judged, unless the person has paid one.
    pub(crate) fn unless_paid(self) -> Result<HashSet<NonEmpty>, HttpError> {
        if self.paid.is_empty() {
            Ok(self.judged)
        } else {
            Err(unrecorded())
        }
    }
}

/// End a session, so that nobody can pay it. The answer is how it is then, and somebody can just
/// have paid it.
async fn end(biller: &Biller, session: &NonEmpty) -> Result<Option<CheckoutSession>, HttpError> {
    in_time(async {
        biller
            .expire_checkout_session(session)
            .await
            .map_err(|e| billing_unavailable(&e))
    })
    .await
}

/// End a session that no answer waits for. If Stripe fails, the session ends by itself, and a
/// payment until then is a late one.
pub(crate) async fn abandon(log: &Logger, context: &ApiContext, session: &NonEmpty) {
    let Some(biller) = &context.biller else {
        return;
    };
    if let Err(error) = end(biller, session).await {
        slog::warn!(
            log,
            "Failed to end the checkout of a setup: {}",
            error.internal_message
        );
    }
}

/// Make a session for Pro that can be paid until `expires_at`, and that leads back to the consent
/// page. The answer is the session and where the person pays.
pub(crate) async fn begin(
    context: &ApiContext,
    biller: &Biller,
    auth_user: &AuthUser,
    authorization: OAuthAuthorizationUuid,
    organization: OrganizationUuid,
    expires_at: DateTime,
) -> Result<(NonEmpty, Url), HttpError> {
    const BEGIN: &str = "Failed to create the checkout session of a setup";
    let cancel = consent_page(
        &context.console_url,
        ("request", &authorization.to_string()),
    );
    let mut success = cancel.clone();
    // Stripe finds the name of the ID only as it is, and not encoded
    success.set_query(Some(&format!(
        "request={authorization}&checkout={{CHECKOUT_SESSION_ID}}"
    )));
    let customer = auth_user.to_customer();
    let session = in_time(async {
        biller
            .new_checkout_session(
                organization,
                &customer,
                DEFAULT_PRICE_NAME,
                CheckoutReturn {
                    success,
                    cancel: Some(cancel),
                    expires_at: Some(expires_at),
                },
            )
            .await
            .map_err(|error| {
                if matches!(
                    error.cause(),
                    BillingCause::Stripe(_) | BillingCause::CustomerTimeout(_)
                ) {
                    billing_unavailable(&error)
                } else {
                    let http_error =
                        issue_error(BEGIN, BEGIN, "The billing provider could not make it");
                    with_billing_cause(http_error, &error)
                }
            })
    })
    .await?;
    #[cfg(feature = "otel")]
    bencher_otel::ApiMeter::increment(bencher_otel::ApiCounter::UserCheckout);
    let id = session
        .session
        .parse()
        .map_err(|error| issue_error(BEGIN, BEGIN, error))?;
    Ok((id, stripe_url(&session.url)?))
}

fn stripe_url(url: &str) -> Result<Url, HttpError> {
    const URL: &str = "Failed to read the URL of a checkout session";
    url.parse().map_err(|error| issue_error(URL, URL, error))
}

fn not_listed(error: diesel::result::Error) -> HttpError {
    const CHECKOUTS: &str = "Failed to list the checkouts of a setup";
    issue_error(CHECKOUTS, CHECKOUTS, error)
}

fn unrecorded() -> HttpError {
    api_error(ErrorCode::SetupRefused, UNRECORDED)
}
