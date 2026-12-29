use bencher_json::{DateTime, NonEmpty, PlanLevel, PlanStatus};
use bencher_license::LicenseError;
use stripe_billing::{Subscription, SubscriptionId};
use stripe_checkout::CheckoutSession;
use stripe_payment::PaymentMethodId;
use stripe_product::PriceId;
use stripe_shared::{Customer, CustomerId};
use thiserror::Error;
use tokio::time::error::Elapsed;

/// Why a request to Stripe failed, or what it answered cannot be used.
///
/// The cause can quote Stripe's answer and what Bencher sent, which name the customer. So this has
/// no `Display`, and no answer of the API can quote it: the cause is for the log and Sentry only.
#[derive(Debug)]
pub struct BillingError(BillingCause);

impl BillingError {
    /// The cause, for the log and Sentry only.
    pub fn cause(&self) -> &BillingCause {
        &self.0
    }

    /// Whether Stripe has no such object.
    pub(crate) fn is_missing(&self) -> bool {
        matches!(
            self.0,
            BillingCause::Stripe(stripe::StripeError::Stripe(_, 404))
        )
    }
}

impl<E> From<E> for BillingError
where
    BillingCause: From<E>,
{
    fn from(cause: E) -> Self {
        Self(cause.into())
    }
}

/// The cause of a [`BillingError`], for the log and Sentry only.
#[derive(Debug, Error)]
pub enum BillingCause {
    #[error("Failed to validate: {0}")]
    Valid(#[from] bencher_json::ValidError),
    #[error("Failed to parse user UUID ({0}): {1}")]
    BadUserUuid(String, uuid::Error),
    #[error("Failed to parse organization UUID ({0}): {1}")]
    BadOrganizationUuid(String, uuid::Error),

    #[error("Failed to get checkout URL: {0:?}")]
    NoCheckoutUrl(Box<CheckoutSession>),
    #[error("Failed to to find checkout session subscription: {0:?}")]
    NoSubscription(Box<CheckoutSession>),
    #[error("Failed to read checkout session status: {0:?}")]
    CheckoutStatus(Box<CheckoutSession>),
    #[error("Stripe refused to expire the open checkout session {0}")]
    NotExpired(NonEmpty),

    #[error("Failed to cast integer: {0}")]
    IntError(#[from] std::num::TryFromIntError),
    #[error("Failed to send billing request: {0}")]
    Stripe(#[from] stripe::StripeError),
    #[error("Failed to build idempotency key: {0}")]
    IdempotencyKey(#[from] stripe::IdempotentKeyError),
    #[error("Email collision: {0:#?} {1:#?}")]
    EmailCollision(Box<Customer>, Vec<Customer>),
    #[error("Stripe took too long to make a customer: {0}")]
    CustomerTimeout(#[from] Elapsed),
    #[error("Failed to find price: {0}")]
    PriceNotFound(String),
    #[error("Multiple subscriptions: {0:#?} {1:#?}")]
    MultipleSubscriptions(Box<Subscription>, Vec<Subscription>),
    #[error("No subscription item for {0}")]
    NoSubscriptionItem(SubscriptionId),
    #[error("No plan item for {0}: {1}")]
    PlanItem(SubscriptionId, PlanItemError),
    #[error("No organization for {0}")]
    NoOrganization(SubscriptionId),
    #[error("Failed to parse date/time for {0} {1}: {2}")]
    DateTime(SubscriptionId, i64, bencher_json::ValidError),
    #[error("No customer info for {0}")]
    NoCustomerInfo(CustomerId),
    #[error("No name for {0}")]
    NoName(CustomerId),
    #[error("No email for {0}")]
    NoEmail(CustomerId),
    #[error("No default payment method info for {0}")]
    NoDefaultPaymentMethodInfo(PaymentMethodId),
    #[error("No unit amount for {0}")]
    NoUnitAmount(PriceId),
    #[error("Refused to attach a subscription: {0:?}")]
    AttachRefused(#[from] AttachRefusal),
}

/// Why a subscription was not attached to an organization.
///
/// It has no `Display`, for the same reason as [`BillingError`].
#[derive(Debug)]
pub enum AttachError {
    Refused(AttachRefusal),
    /// Stripe has no such subscription or checkout session.
    NotFound(BillingError),
    Billing(BillingError),
    License(LicenseError),
}

impl From<AttachRefusal> for AttachError {
    fn from(refusal: AttachRefusal) -> Self {
        Self::Refused(refusal)
    }
}

impl From<BillingError> for AttachError {
    fn from(error: BillingError) -> Self {
        Self::Billing(error)
    }
}

impl From<LicenseError> for AttachError {
    fn from(error: LicenseError) -> Self {
        Self::License(error)
    }
}

/// Why a subscription cannot be attached to an organization.
///
/// The message is for the person who attaches it, so it leaves out the text that Stripe has, which
/// only the `Debug` form holds.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum AttachRefusal {
    #[error("The subscription is {0}")]
    Terminal(PlanStatus),
    #[error("The subscription has {0}")]
    PlanItem(PlanItemError),
    #[error("The plan item's price has no amount that the plan can show")]
    Price(String),
    #[error("The subscription has no item on the bare metal product")]
    NoBareMetal,
    #[error("A self-serve checkout sells only the Pro plan, not the {0} plan")]
    NotPro(PlanLevel),
    #[error("A Self-Hosted license is sold only on the Enterprise product, not the {0} plan")]
    NotEnterprise(PlanLevel),
    #[error(
        "The subscription is {0}, and Bencher Cloud signs a Self-Hosted license only for an active subscription"
    )]
    NotActive(PlanStatus),
    #[error("{0}")]
    Term(LicenseTermError),
    #[error("The subscription names no organization")]
    NoOrganization,
    #[error("The subscription names another organization")]
    OtherOrganization(String),
}

/// Why a read of a licensed plan whose subscription is active cannot sign a new license for it.
///
/// The message is for the log and Sentry only.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum RenewalError {
    #[error("{0} ({0:?})")]
    Term(LicenseTermError),
    #[error("A Self-Hosted license is signed only from the Enterprise product, not the {0} plan")]
    NotEnterprise(PlanLevel),
}

/// Why a subscription has no term that Bencher Cloud can sign a Self-Hosted license for.
///
/// The message leaves out the text that Stripe has, as that of an [`AttachRefusal`] does.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum LicenseTermError {
    #[error(
        "The plan item's price does not bill once a year, and a Self-Hosted license is sold yearly"
    )]
    NotYearly(String),
    #[error(
        "The subscription has no `series` metadata, the Benchmark Series that a Self-Hosted license covers"
    )]
    NoSeries,
    #[error("The subscription's `series` metadata is not a whole number greater than zero")]
    BadSeries(String),
    #[error(
        "The subscription's current period has already ended: it ends ({term_end}) when or before it starts ({issued_at})"
    )]
    Ended {
        issued_at: DateTime,
        term_end: DateTime,
    },
}

/// Why a subscription has no single plan item: one item on the Pro or Enterprise product.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum PlanItemError {
    #[error("no item on the Pro or Enterprise product")]
    Missing,
    #[error("more than one item on the Pro or Enterprise product")]
    Multiple,
}
