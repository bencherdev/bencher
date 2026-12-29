use bencher_valid::{DateTime, NonEmpty, OAuthClientId, OAuthDevice, OAuthScope, UserKey};
#[cfg(feature = "schema")]
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use url::Url;

use super::setup::{JsonSetupChoice, JsonSetupProposal};
use crate::ProjectUuid;

crate::typed_uuid::typed_uuid!(OAuthAuthorizationUuid);

/// An app's pending request to connect to a user's account through OAuth.
#[typeshare::typeshare]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonOAuthAuthorization {
    pub uuid: OAuthAuthorizationUuid,
    pub client: JsonOAuthAuthorizationClient,
    /// The device the Bencher CLI asks from, by its hostname. Only the Bencher CLI names one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub device: Option<OAuthDevice>,
    pub redirect: JsonOAuthAuthorizationRedirect,
    pub scopes: Vec<OAuthScope>,
    pub expiration: DateTime,
    /// What the Bencher CLI proposes to set up. Only a request of `bencher init` has one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub setup: Option<JsonOAuthSetup>,
}

/// The app asking to connect.
#[typeshare::typeshare]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonOAuthAuthorizationClient {
    /// The URL of the app's metadata document, or `bencher_cli` for the Bencher CLI.
    pub id: OAuthClientId,
    /// The host serving the app's metadata document, which is who the app is.
    pub host: String,
    /// The name the app gives itself. It is not verified.
    pub name: NonEmpty,
    /// Whether the app is one this server knows by its host.
    pub verified: bool,
}

/// Where the app receives the user's answer.
#[typeshare::typeshare]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonOAuthAuthorizationRedirect {
    pub host: String,
    /// Whether the answer goes to a program on the user's own computer.
    pub loopback: bool,
}

/// The setup that a request of the Bencher CLI proposes, and how far it got.
#[typeshare::typeshare]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonOAuthSetup {
    /// Absent once the setup is closed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub proposal: Option<JsonSetupProposal>,
    pub state: OAuthSetupState,
    /// The CLI's newest promise to listen. Absent when nobody listens now.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub listener: Option<JsonOAuthListener>,
    /// When the newest code ends.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code_expiration: Option<DateTime>,
    /// The project that the code was exchanged for.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project: Option<ProjectUuid>,
}

/// How far a setup got. It is open while it is pending, in checkout, or approved, and else closed.
#[typeshare::typeshare]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum OAuthSetupState {
    /// Nobody has approved it, or a checkout that the approval needs never began.
    Pending,
    /// The person chose, and has a checkout to finish.
    Checkout,
    /// A code was made, which may have ended since.
    Approved,
    /// The CLI exchanged the code.
    Redeemed,
    /// The person denied it.
    Denied,
    /// The request expired.
    Ended,
}

/// A promise of the Bencher CLI to listen for the answer to its request.
#[typeshare::typeshare]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonOAuthListener {
    pub until: DateTime,
    /// Which promise this is. A browser is sent to the CLI once for each.
    pub promise: u32,
}

/// The Bencher CLI's word that it listens for the answer to its request.
#[typeshare::typeshare]
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonOAuthListen {
    /// For how many seconds from now, 5400 at most. 0 says that the CLI stopped.
    pub seconds: OAuthListenSeconds,
}

const MAX_LISTEN_SECONDS: u16 = 5400;

/// How long the Bencher CLI listens for the answer to its request.
#[typeshare::typeshare]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(try_from = "u16")]
pub struct OAuthListenSeconds(u16);

#[derive(Debug, thiserror::Error)]
#[error("The CLI listens for {MAX_LISTEN_SECONDS} seconds at most, not {0}")]
pub struct OAuthListenSecondsError(u16);

impl TryFrom<u16> for OAuthListenSeconds {
    type Error = OAuthListenSecondsError;

    fn try_from(seconds: u16) -> Result<Self, Self::Error> {
        (seconds <= MAX_LISTEN_SECONDS)
            .then_some(Self(seconds))
            .ok_or(OAuthListenSecondsError(seconds))
    }
}

impl From<OAuthListenSeconds> for u16 {
    fn from(seconds: OAuthListenSeconds) -> Self {
        seconds.0
    }
}

/// A user's answer to an app's request to connect.
#[typeshare::typeshare]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonOAuthDecision {
    pub approve: bool,
    /// A user API key to approve with, in place of the session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<UserKey>,
    /// What the person chose, to approve a request that proposes a setup.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub setup: Option<JsonSetupChoice>,
}

/// Where to send the user's browser with the answer.
#[typeshare::typeshare]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonOAuthRedirect {
    pub url: Url,
    /// Whether the browser has to wait, because the answer goes to a Bencher CLI that does not
    /// listen now. Absent when the browser can leave.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hold: bool,
    /// The promise of the Bencher CLI to listen that this answer uses up. Absent when nobody
    /// listens, and when the answer needs no listener.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub promise: Option<u32>,
}
