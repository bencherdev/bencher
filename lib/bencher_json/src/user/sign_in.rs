#[cfg(feature = "plus")]
use bencher_valid::PlanLevel;
use bencher_valid::{DateTime, Email, InviteSecret, LinkSecret, NonEmpty, SignInCode, TimeZone};
#[cfg(feature = "schema")]
use schemars::JsonSchema;
use serde::{Deserialize, Deserializer, Serialize};

#[cfg(feature = "plus")]
use crate::{JsonLinkedAccount, OAuthAuthorizationUuid, SignInProvider};
use crate::{JsonUser, OrganizationUuid};

crate::typed_uuid::typed_uuid!(PendingSignInUuid);

/// Start a sign-in by email, which signs in the address's account or makes one.
#[typeshare::typeshare]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonEmailSignIn {
    pub email: Email,
    /// The secret of an invitation to an organization, accepted once the address is proven.
    pub invite: Option<InviteSecret>,
    /// An unclaimed organization, claimed once the address is proven.
    pub claim: Option<OrganizationUuid>,
    #[cfg(feature = "plus")]
    pub plan: Option<PlanLevel>,
    /// An app's pending request to connect, which the sign-in returns to.
    #[cfg(feature = "plus")]
    pub authorization: Option<OAuthAuthorizationUuid>,
    /// A Cloudflare Turnstile token, where the server asks for one.
    pub turnstile: Option<NonEmpty>,
}

/// Resend the pending sign-in's email with a new code and link.
#[typeshare::typeshare]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonEmailResend {
    /// A Cloudflare Turnstile token, where the server asks for one.
    pub turnstile: Option<NonEmpty>,
}

/// The address a sign-in emails: either an email went out, or the address is at its cap and none
/// did.
#[typeshare::typeshare]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonSignInEmail {
    pub email: Email,
    /// Seconds until Resend opens, once an email went out.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resend_after: Option<u32>,
    /// Seconds until the address can get another email, while it is at its cap.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wait: Option<u32>,
}

/// Sign in with the code from the email, in the browser that asked for it.
#[typeshare::typeshare]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonSignInCode {
    pub code: SignInCode,
    /// The browser's IANA time zone, for an account the sign-in makes.
    #[serde(
        default,
        deserialize_with = "browser_time_zone",
        skip_serializing_if = "Option::is_none"
    )]
    pub time_zone: Option<TimeZone>,
}

/// Sign in with the link from the email.
#[typeshare::typeshare]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonSignInLink {
    pub secret: LinkSecret,
    /// Sign in this browser, though it did not ask for the link.
    #[serde(default)]
    pub confirm: bool,
    /// The browser's IANA time zone, for an account the sign-in makes.
    #[serde(
        default,
        deserialize_with = "browser_time_zone",
        skip_serializing_if = "Option::is_none"
    )]
    pub time_zone: Option<TimeZone>,
}

/// The browser's time zone, or none for a zone the server does not know, which never refuses the
/// sign-in that sends it.
pub(crate) fn browser_time_zone<'de, D>(deserializer: D) -> Result<Option<TimeZone>, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(Option::<String>::deserialize(deserializer)?.and_then(|time_zone| time_zone.parse().ok()))
}

/// A finished sign-in, whose session rides in its cookie.
#[typeshare::typeshare]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonSignedIn {
    pub user: JsonUser,
    /// Whether the sign-in made the account.
    pub new: bool,
    #[cfg(feature = "plus")]
    pub plan: Option<PlanLevel>,
    /// An app's pending request to connect, which the sign-in returns to.
    #[cfg(feature = "plus")]
    pub authorization: Option<OAuthAuthorizationUuid>,
}

/// What a link did: signed in, or, in a browser that did not ask for it, named the address it signs
/// in to and changed nothing, until the reader confirms.
///
/// A fresh sign-in's link proves again the session that asked for it.
#[typeshare::typeshare]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonSignInAs {
    pub email: Email,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub signed_in: Option<JsonSignedIn>,
    /// When a fresh sign-in's link proved the session again.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub proved: Option<DateTime>,
}

/// How the signed-in reader can sign in again: by an email to their address, always, and with
/// each provider pinned to them that the server signs in with.
#[typeshare::typeshare]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonFreshSignIn {
    #[cfg(feature = "plus")]
    pub providers: Vec<SignInProvider>,
    /// Every provider account linked to the reader, whatever the server signs in with.
    #[cfg(feature = "plus")]
    pub linked: Vec<JsonLinkedAccount>,
}

/// A fresh sign-in, which proved the session again and changed nothing else.
#[typeshare::typeshare]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonProved {
    pub proved: DateTime,
}

/// Why a sign-in endpoint, or an action that needs a fresh sign-in, refused a request, as the
/// `error_code` of its error.
#[typeshare::typeshare]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SignInRefusal {
    /// The request came from somewhere other than the console's own origin.
    CrossOrigin,
    /// The reader's address made too many attempts. The `Retry-After` header holds the seconds
    /// until it has room for another.
    TooManyAttempts,
    /// Turnstile refused the token, so the console needs a new one.
    TurnstileFailed,
    /// The invitation the sign-in carries is not valid.
    InvalidInvite,
    /// The invitation the sign-in carries is for another address.
    InviteForAnotherEmail,
    /// The organization the sign-in's invitation or claim names does not exist.
    UnknownOrganization,
    /// The email could not be sent, so no sign-in started.
    EmailFailed,
    /// The pending sign-in has expired, ended, or never was.
    SignInEnded,
    /// A wrong code, with tries left. The `Bencher-Tries-Left` header holds how many.
    WrongCode,
    /// A wrong code that used the last try, which ended the pending sign-in.
    NoTriesLeft,
    /// Too many wrong codes for the address in 24 hours, so its codes, the right one included,
    /// are refused before they are compared; its link still works. The `Retry-After` header holds
    /// the seconds until codes resume.
    CodesPaused,
    /// Resend is not open yet. The `Retry-After` header holds the seconds until it is.
    ResendWaiting,
    /// The account is locked.
    Locked,
    /// A sign-in with GitHub or Google failed, for a reason it does not tell.
    ProviderRefused,
    /// The action needs a browser session whose reader proved who they are within the last 10
    /// minutes, so the console asks the reader to sign in again.
    FreshSignIn,
    /// A fresh sign-in's link, opened in a browser other than the one that asked, which it never
    /// proves.
    AskedElsewhere,
    /// The email change has expired, was replaced by a newer one, or never was, or the user's
    /// email changed since it was asked for.
    EmailChangeExpired,
    /// The email change was already confirmed.
    EmailChangeUsed,
    /// The email change's confirm came from no session, or from one other than the live session
    /// that asked for the change, which alone confirms it.
    EmailChangeElsewhere,
    /// An email's unsubscribe link is not valid: its token is not one, has expired, or
    /// names a user who no longer exists.
    InvalidUnsubscribe,
}

impl SignInRefusal {
    /// Every refusal.
    pub const ALL: &[Self] = &[
        Self::CrossOrigin,
        Self::TooManyAttempts,
        Self::TurnstileFailed,
        Self::InvalidInvite,
        Self::InviteForAnotherEmail,
        Self::UnknownOrganization,
        Self::EmailFailed,
        Self::SignInEnded,
        Self::WrongCode,
        Self::NoTriesLeft,
        Self::CodesPaused,
        Self::ResendWaiting,
        Self::Locked,
        Self::ProviderRefused,
        Self::FreshSignIn,
        Self::AskedElsewhere,
        Self::EmailChangeExpired,
        Self::EmailChangeUsed,
        Self::EmailChangeElsewhere,
        Self::InvalidUnsubscribe,
    ];

    /// The HTTP status of the refusal.
    pub fn status(self) -> u16 {
        match self {
            Self::InvalidInvite
            | Self::InviteForAnotherEmail
            | Self::EmailChangeExpired
            | Self::EmailChangeUsed
            | Self::InvalidUnsubscribe => 400,
            Self::SignInEnded | Self::ProviderRefused => 401,
            Self::CrossOrigin
            | Self::TurnstileFailed
            | Self::WrongCode
            | Self::NoTriesLeft
            | Self::Locked
            | Self::FreshSignIn
            | Self::AskedElsewhere
            | Self::EmailChangeElsewhere => 403,
            Self::UnknownOrganization => 404,
            Self::TooManyAttempts | Self::CodesPaused | Self::ResendWaiting => 429,
            Self::EmailFailed => 503,
        }
    }

    /// Why the refusal happens.
    pub fn cause(self) -> &'static str {
        match self {
            Self::CrossOrigin => {
                "The request came from somewhere other than the console's own origin."
            },
            Self::TooManyAttempts => "The address made too many sign-in attempts.",
            Self::TurnstileFailed => "The bot check refused the request.",
            Self::InvalidInvite => "The invitation is not valid.",
            Self::InviteForAnotherEmail => "The invitation is for another email address.",
            Self::UnknownOrganization => {
                "The organization that the invitation or claim names does not exist."
            },
            Self::EmailFailed => "The email could not be sent.",
            Self::SignInEnded => "The pending sign-in has expired, ended, or never was.",
            Self::WrongCode => "The sign-in code is wrong. Tries are left.",
            Self::NoTriesLeft => {
                "The sign-in code is wrong, and it used the last try, which ended the sign-in."
            },
            Self::CodesPaused => {
                "Too many wrong codes for the address, so its codes are paused. Its link still works."
            },
            Self::ResendWaiting => "Resend is not open yet.",
            Self::Locked => "The account is locked.",
            Self::ProviderRefused => "The sign-in with GitHub or Google failed.",
            Self::FreshSignIn => {
                "The action needs a session that signed in within the last 10 minutes."
            },
            Self::AskedElsewhere => {
                "The fresh sign-in's link was opened in a browser other than the one that asked."
            },
            Self::EmailChangeExpired => {
                "The email change has expired, was replaced by a newer one, or never was."
            },
            Self::EmailChangeUsed => "The email change was already confirmed.",
            Self::EmailChangeElsewhere => {
                "The email change was confirmed from a session other than the one that asked."
            },
            Self::InvalidUnsubscribe => "The unsubscribe link is not valid.",
        }
    }
}

impl AsRef<str> for SignInRefusal {
    fn as_ref(&self) -> &str {
        match self {
            Self::CrossOrigin => "cross_origin",
            Self::TooManyAttempts => "too_many_attempts",
            Self::TurnstileFailed => "turnstile_failed",
            Self::InvalidInvite => "invalid_invite",
            Self::InviteForAnotherEmail => "invite_for_another_email",
            Self::UnknownOrganization => "unknown_organization",
            Self::EmailFailed => "email_failed",
            Self::SignInEnded => "sign_in_ended",
            Self::WrongCode => "wrong_code",
            Self::NoTriesLeft => "no_tries_left",
            Self::CodesPaused => "codes_paused",
            Self::ResendWaiting => "resend_waiting",
            Self::Locked => "locked",
            Self::ProviderRefused => "provider_refused",
            Self::FreshSignIn => "fresh_sign_in",
            Self::AskedElsewhere => "asked_elsewhere",
            Self::EmailChangeExpired => "email_change_expired",
            Self::EmailChangeUsed => "email_change_used",
            Self::EmailChangeElsewhere => "email_change_elsewhere",
            Self::InvalidUnsubscribe => "invalid_unsubscribe",
        }
    }
}

/// The header of a wrong code's refusal that holds the tries left.
pub const TRIES_LEFT: &str = "Bencher-Tries-Left";
