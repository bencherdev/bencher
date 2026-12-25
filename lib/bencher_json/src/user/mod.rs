pub mod console_user;
pub mod digest;
pub mod email_change;
pub mod key;
#[cfg(feature = "plus")]
pub mod oauth;
#[cfg(feature = "plus")]
pub mod provider;
pub mod session;
pub mod sign_in;
pub mod token;
pub mod unsubscribe;
pub mod usage_alert;
use bencher_valid::{DateTime, Email, Hour, ResourceId, TimeZone, UserName};

#[cfg(feature = "schema")]
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use digest::AlertDigest;
use usage_alert::UsageAlert;

crate::typed_uuid::typed_uuid!(UserUuid);
crate::typed_slug::typed_slug!(UserSlug, UserName);

/// An user UUID or slug.
#[typeshare::typeshare]
pub type UserResourceId = ResourceId<UserUuid, UserSlug>;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonUsers(pub Vec<JsonUser>);

crate::from_vec!(JsonUsers[JsonUser]);

#[typeshare::typeshare]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonUser {
    pub uuid: UserUuid,
    pub name: UserName,
    pub slug: UserSlug,
    pub email: Email,
    /// The user's IANA time zone, which their alert digest hour is in.
    /// Optional for backwards compatibility with older servers.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub time_zone: Option<TimeZone>,
    /// How often the user gets the alert digest.
    /// Optional for backwards compatibility with older servers.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub digest: Option<AlertDigest>,
    /// The hour of the day, in the user's time zone, that their alert digest goes out.
    /// Optional for backwards compatibility with older servers.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub digest_hour: Option<Hour>,
    /// When the user gets usage alerts.
    /// Optional for backwards compatibility with older servers.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usage_alert: Option<UsageAlert>,
    pub admin: bool,
    pub locked: bool,
    /// The time at which the user account was created.
    /// Optional for backwards compatibility with older servers.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created: Option<DateTime>,
}

#[typeshare::typeshare]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonPubUser {
    pub uuid: UserUuid,
    pub name: UserName,
    pub slug: UserSlug,
}

#[typeshare::typeshare]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonUpdateUser {
    /// The new name of the user.
    /// Maximum length is 64 characters.
    /// May only contain letters, marks, and numbers of any script, non-leading or trailing spaces, and the following characters: _ , . - '
    pub name: Option<UserName>,
    /// The preferred new slug for the user.
    /// Maximum length is 64 characters.
    pub slug: Option<UserSlug>,
    /// The new email for the user.
    /// A user's new email for themselves takes effect once it is confirmed from a link sent to it.
    /// A server admin's change to another user's email takes effect at once.
    pub email: Option<Email>,
    /// The new IANA time zone for the user, such as `America/New_York`.
    pub time_zone: Option<TimeZone>,
    /// How often the user gets the alert digest.
    pub digest: Option<AlertDigest>,
    /// The new hour of the day, from 0 to 23 in the user's time zone, for their alert digest.
    pub digest_hour: Option<Hour>,
    /// When the user gets usage alerts.
    pub usage_alert: Option<UsageAlert>,
    /// Update whether the user is an admin.
    /// Must be an admin to update this field.
    pub admin: Option<bool>,
    /// Update whether the user is locked.
    /// Must be an admin to update this field.
    pub locked: Option<bool>,
}
