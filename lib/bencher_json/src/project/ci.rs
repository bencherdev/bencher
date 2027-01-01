#[cfg(feature = "plus")]
use bencher_valid::{
    CiToken, DateTime, GitHubOwnerId, GitHubRepositoryId, GitHubRepositoryName, Jwt,
};
#[cfg(feature = "schema")]
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
#[cfg(feature = "plus")]
use url::Url;

#[cfg(feature = "plus")]
use crate::JsonPubUser;

crate::typed_uuid::typed_uuid!(CiAccessUuid);

/// A CI access by its UUID alone, as a report names the access that sent it.
#[typeshare::typeshare]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonPubCiAccess {
    pub uuid: CiAccessUuid,
}

#[cfg(feature = "plus")]
const REMOVED_INT: i32 = 0;
#[cfg(feature = "plus")]
const REPLACED_INT: i32 = 1;
#[cfg(feature = "plus")]
const UNINSTALLED_INT: i32 = 2;
#[cfg(feature = "plus")]
const OWNER_CHANGED_INT: i32 = 3;

/// A project's CI access.
#[cfg(feature = "plus")]
#[typeshare::typeshare]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonProjectCi {
    /// The access that a person gave a repository's CI, if the project has one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub access: Option<JsonCiAccess>,
}

/// The access of a repository's GitHub Actions jobs to a project, with no key.
#[cfg(feature = "plus")]
#[typeshare::typeshare]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonCiAccess {
    pub uuid: CiAccessUuid,
    pub repository: GitHubRepositoryName,
    /// The repository's page on GitHub.
    pub url: Url,
    /// When the project's linked repository proved that the name is this repository's.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub proven: Option<DateTime>,
    /// Whether the access waits for a suspended GitHub App.
    pub suspended: bool,
    /// The user who gave the access.
    pub user: JsonPubUser,
    pub created: DateTime,
    /// When a job last got a token.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_used: Option<DateTime>,
    /// When the access stops working, if no job uses it before.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expiration: Option<DateTime>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ended: Option<DateTime>,
    /// Why the access ended, if it did.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub end_reason: Option<CiAccessEnd>,
}

/// The repository that a person gives CI access.
#[cfg(feature = "plus")]
#[typeshare::typeshare]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonNewCiAccess {
    pub repository: GitHubRepositoryName,
    /// The repository's ID on GitHub, for a repository that the server cannot read. It counts only
    /// together with the owner's ID.
    pub repository_id: Option<GitHubRepositoryId>,
    /// The ID of the repository's owner on GitHub. It counts only together with the repository's
    /// ID.
    pub owner_id: Option<GitHubOwnerId>,
    /// Whether to end the project's link to another repository, and that repository's access.
    #[serde(default)]
    pub replace: bool,
}

/// The job that asks for a CI token.
#[cfg(feature = "plus")]
#[typeshare::typeshare]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonNewCiToken {
    /// The OIDC token that GitHub gave the job, for the origin of the server's Bencher Console. A
    /// job that has none can ask whether the project needs one.
    pub token: Option<Jwt>,
}

/// The token that a job sends as its credential.
#[cfg(feature = "plus")]
#[typeshare::typeshare]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonCiTokenCreated {
    pub token: CiToken,
    pub creation: DateTime,
    pub expiration: DateTime,
}

/// Why a CI access ended.
#[cfg(feature = "plus")]
#[typeshare::typeshare]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[cfg_attr(feature = "db", derive(diesel::FromSqlRow, diesel::AsExpression))]
#[cfg_attr(feature = "db", diesel(sql_type = diesel::sql_types::Integer))]
#[serde(rename_all = "snake_case")]
#[repr(i32)]
pub enum CiAccessEnd {
    /// A person removed it.
    Removed = REMOVED_INT,
    /// A person gave another access in its place.
    Replaced = REPLACED_INT,
    /// The GitHub App was uninstalled, or the repository was removed from its installation.
    Uninstalled = UNINSTALLED_INT,
    /// The repository belongs to another owner now.
    OwnerChanged = OWNER_CHANGED_INT,
}

/// How a repository's CI reaches a project.
#[cfg(feature = "plus")]
#[typeshare::typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonSetupCi {
    pub access: SetupCiAccess,
    /// Why no job gets a token, if a person must act first.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::runner::job::known"
    )]
    pub reason: Option<SetupCiReason>,
    /// The new name of the repository, if a person must approve it. Else the repository of the
    /// project's CI access, or else its linked repository.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repository: Option<GitHubRepositoryName>,
    /// Whether the project's linked repository proved the access.
    pub proven: bool,
    pub job: SetupCiJob,
}

#[cfg(feature = "plus")]
#[typeshare::typeshare]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum SetupCiAccess {
    /// A job of the repository gets a token with no key.
    Granted,
    /// CI needs a key.
    Key,
    /// A person must act before a job of the repository gets a token.
    None,
}

/// Why a job of the repository gets no token.
#[cfg(feature = "plus")]
#[typeshare::typeshare]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum SetupCiReason {
    /// The project's CI access or its link names another repository.
    OtherRepository,
    /// The GitHub App is suspended.
    Suspended,
    /// The repository has a new name, which a job has shown and no person has approved yet.
    Renamed,
    /// No job used the access in time.
    Unused,
    /// A person removed the access.
    Removed,
    /// The GitHub App was uninstalled, or the repository was removed from its installation.
    Uninstalled,
    /// The repository belongs to another owner now.
    OwnerChanged,
}

/// How a CI job gets its results to the pull request.
#[cfg(feature = "plus")]
#[typeshare::typeshare]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum SetupCiJob {
    /// The job waits for the results and posts them itself.
    Wait,
    /// The job exits once it has submitted the benchmark, and Bencher posts the results.
    Detach,
}

#[cfg(all(feature = "plus", feature = "db"))]
mod ci_access_db {
    use super::{CiAccessEnd, OWNER_CHANGED_INT, REMOVED_INT, REPLACED_INT, UNINSTALLED_INT};

    #[derive(Debug, thiserror::Error)]
    #[error("Invalid CI access end reason value: {0}")]
    pub struct CiAccessEndError(i32);

    impl<DB> diesel::serialize::ToSql<diesel::sql_types::Integer, DB> for CiAccessEnd
    where
        DB: diesel::backend::Backend,
        i32: diesel::serialize::ToSql<diesel::sql_types::Integer, DB>,
    {
        fn to_sql<'b>(
            &'b self,
            out: &mut diesel::serialize::Output<'b, '_, DB>,
        ) -> diesel::serialize::Result {
            match self {
                Self::Removed => REMOVED_INT.to_sql(out),
                Self::Replaced => REPLACED_INT.to_sql(out),
                Self::Uninstalled => UNINSTALLED_INT.to_sql(out),
                Self::OwnerChanged => OWNER_CHANGED_INT.to_sql(out),
            }
        }
    }

    impl<DB> diesel::deserialize::FromSql<diesel::sql_types::Integer, DB> for CiAccessEnd
    where
        DB: diesel::backend::Backend,
        i32: diesel::deserialize::FromSql<diesel::sql_types::Integer, DB>,
    {
        fn from_sql(bytes: DB::RawValue<'_>) -> diesel::deserialize::Result<Self> {
            match i32::from_sql(bytes)? {
                REMOVED_INT => Ok(Self::Removed),
                REPLACED_INT => Ok(Self::Replaced),
                UNINSTALLED_INT => Ok(Self::Uninstalled),
                OWNER_CHANGED_INT => Ok(Self::OwnerChanged),
                value => Err(Box::new(CiAccessEndError(value))),
            }
        }
    }
}
