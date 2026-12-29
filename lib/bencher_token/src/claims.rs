use bencher_json::Email;
#[cfg(feature = "plus")]
use bencher_json::{
    CiAccessUuid, GitHubInstallationId, GitHubRepositoryId, GitHubRepositoryName, JobUuid,
    OAuthGrantUuid, ProjectKeyUuid, ProjectUuid, RunnerUuid, UnsubscribeScope, UserKeyUuid,
    UserUuid,
};
use chrono::Utc;
use jsonwebtoken::errors::ErrorKind as JsonWebTokenErrorKind;
use serde::{Deserialize, Serialize};

use super::{TokenError, audience::Audience};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Claims {
    pub aud: String,                 // Audience
    pub exp: i64,                    // Expiration time (as UTC timestamp)
    pub iat: i64,                    // Issued at (as UTC timestamp)
    pub iss: String,                 // Issuer
    pub sub: Email,                  // Subject (whom token refers to)
    pub oci: Option<OciScopeClaims>, // OCI scope (for registry access)
}

/// OCI registry action
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum OciAction {
    #[serde(rename = "pull")]
    Pull,
    #[serde(rename = "push")]
    Push,
}

/// OCI-specific scope claims for registry access tokens
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OciScopeClaims {
    /// Repository name (e.g., `org-slug/project-slug`)
    pub repository: Option<String>,
    /// Allowed actions
    pub actions: Vec<OciAction>,
}

impl Claims {
    pub fn new(
        audience: Audience,
        issuer: String,
        email: Email,
        ttl: u32,
        oci: Option<OciScopeClaims>,
    ) -> Self {
        let now = Utc::now().timestamp();
        Self {
            aud: audience.into(),
            exp: now.checked_add(i64::from(ttl)).unwrap_or(now),
            iat: now,
            iss: issuer,
            sub: email,
            oci,
        }
    }
}

/// Claims for a trip to GitHub that links a repository to a project.
#[cfg(feature = "plus")]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GitHubStateClaims {
    pub aud: String,
    pub exp: i64,
    pub iat: i64,
    pub iss: String,
    /// The user who started the trip
    pub sub: UserUuid,
    pub project: ProjectUuid,
    /// Whether the trip started at the project's setup page. A state with no such claim did not.
    #[serde(default)]
    pub setup: bool,
}

/// Claims that let a user link one repository, which their own GitHub token showed they can
/// push to, to the project their trip named.
#[cfg(feature = "plus")]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GitHubGrantClaims {
    pub aud: String,
    pub exp: i64,
    pub iat: i64,
    pub iss: String,
    pub sub: UserUuid,
    pub project: ProjectUuid,
    pub installation: GitHubInstallationId,
    pub repository: GitHubRepositoryId,
    pub full_name: GitHubRepositoryName,
}

/// Claims that turn off one kind of email to one user, from a link in the email itself.
#[cfg(feature = "plus")]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UnsubscribeClaims {
    pub aud: String,
    pub exp: i64,
    pub iat: i64,
    pub iss: String,
    pub sub: UserUuid,
    /// A token with none is an alert digest's.
    #[serde(default)]
    pub scope: UnsubscribeScope,
}

/// Claims that let a runner upload the artifacts of one execution it was sent.
///
/// The server reads what the token may upload from the execution itself: its job's report, its
/// iteration, and the paths its job declared.
#[cfg(feature = "plus")]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunnerArtifactClaims {
    pub aud: String,
    pub exp: i64,
    pub iat: i64,
    pub iss: String,
    /// The execution
    pub sub: JobUuid,
}

/// Claims of the password with which Docker gets registry tokens for one project.
///
/// Docker keeps it in its own config, so nothing but the registry's token endpoint takes it, and it
/// works no longer than its parent.
#[cfg(feature = "plus")]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RegistryCredentialClaims {
    pub aud: String,
    pub exp: i64,
    pub iat: i64,
    pub iss: String,
    /// The project
    pub sub: ProjectUuid,
    pub parent: RegistryParent,
}

/// The credential that a registry credential was made with.
#[cfg(feature = "plus")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RegistryParent {
    /// A sign-in of the Bencher CLI
    CliGrant(OAuthGrantUuid),
    UserKey(UserKeyUuid),
    ProjectKey(ProjectKeyUuid),
    CiAccess(CiAccessUuid),
}

/// Raw JWT claims for public (anonymous) OCI tokens (used for encoding/decoding).
///
/// Has no `sub` field — anonymous tokens have no identity.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct PublicOciTokenClaims {
    pub aud: String,
    pub exp: i64,
    pub iat: i64,
    pub iss: String,
    pub oci: Option<OciScopeClaims>,
}

/// Validated public OCI token claims.
///
/// Guarantees that the `oci` scope is present (not `Option`).
/// Has no identity — used for anonymous/unauthenticated access.
#[derive(Debug, Clone)]
pub struct PublicOciClaims {
    pub oci: OciScopeClaims,
}

impl TryFrom<PublicOciTokenClaims> for PublicOciClaims {
    type Error = TokenError;

    fn try_from(claims: PublicOciTokenClaims) -> Result<Self, Self::Error> {
        match claims.oci {
            Some(oci) => Ok(Self { oci }),
            None => Err(TokenError::OciPublic {
                error: JsonWebTokenErrorKind::MissingRequiredClaim("oci".into()).into(),
            }),
        }
    }
}

/// Validated authenticated OCI token claims.
///
/// Guarantees that the `oci` scope is present (not `Option`).
/// Contains a user email as the subject.
#[derive(Debug, Clone)]
pub struct AuthOciClaims {
    pub aud: String,
    pub exp: i64,
    pub iat: i64,
    pub iss: String,
    pub sub: Email,
    pub oci: OciScopeClaims,
}

impl TryFrom<Claims> for AuthOciClaims {
    type Error = TokenError;

    fn try_from(claims: Claims) -> Result<Self, Self::Error> {
        match claims.oci {
            Some(oci) => Ok(Self {
                aud: claims.aud,
                exp: claims.exp,
                iat: claims.iat,
                iss: claims.iss,
                sub: claims.sub,
                oci,
            }),
            None => Err(TokenError::OciAuth {
                error: JsonWebTokenErrorKind::MissingRequiredClaim("oci".into()).into(),
            }),
        }
    }
}

impl AuthOciClaims {
    pub fn email(&self) -> &Email {
        &self.sub
    }
}

/// Raw JWT claims for runner OCI tokens (used for encoding/decoding).
///
/// Uses `RunnerUuid` as the subject instead of `Email`,
/// so this cannot be confused with user OCI tokens.
#[cfg(feature = "plus")]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct RunnerOciTokenClaims {
    pub aud: String,
    pub exp: i64,
    pub iat: i64,
    pub iss: String,
    pub sub: RunnerUuid,
    pub oci: Option<OciScopeClaims>,
}

/// Validated runner OCI token claims.
///
/// Guarantees that the `oci` scope is present (not `Option`).
#[cfg(feature = "plus")]
#[derive(Debug, Clone)]
pub struct RunnerOciClaims {
    pub aud: String,
    pub exp: i64,
    pub iat: i64,
    pub iss: String,
    pub sub: RunnerUuid,
    pub oci: OciScopeClaims,
}

#[cfg(feature = "plus")]
impl TryFrom<RunnerOciTokenClaims> for RunnerOciClaims {
    type Error = TokenError;

    fn try_from(claims: RunnerOciTokenClaims) -> Result<Self, Self::Error> {
        match claims.oci {
            Some(oci) => Ok(Self {
                aud: claims.aud,
                exp: claims.exp,
                iat: claims.iat,
                iss: claims.iss,
                sub: claims.sub,
                oci,
            }),
            None => Err(TokenError::OciRunner {
                error: JsonWebTokenErrorKind::MissingRequiredClaim("oci".into()).into(),
            }),
        }
    }
}

#[cfg(feature = "plus")]
impl RunnerOciClaims {
    pub fn runner_uuid(&self) -> RunnerUuid {
        self.sub
    }
}

#[cfg(feature = "plus")]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct ProjectOciTokenClaims {
    pub aud: String,
    pub exp: i64,
    pub iat: i64,
    pub iss: String,
    pub sub: ProjectUuid,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user: Option<UserUuid>,
    pub oci: Option<OciScopeClaims>,
    /// The credential that got the token. A token from before this claim has none.
    pub parent: Option<RegistryParent>,
}

#[cfg(feature = "plus")]
#[derive(Debug, Clone)]
pub struct ProjectOciClaims {
    pub aud: String,
    pub exp: i64,
    pub iat: i64,
    pub iss: String,
    pub sub: ProjectUuid,
    /// The person whose requests the token's count as. A token by a credential of the project
    /// itself has none.
    pub user: Option<UserUuid>,
    pub oci: OciScopeClaims,
    /// The credential that got the token, which decides nothing that the token opens.
    pub parent: Option<RegistryParent>,
}

#[cfg(feature = "plus")]
impl TryFrom<ProjectOciTokenClaims> for ProjectOciClaims {
    type Error = TokenError;

    fn try_from(claims: ProjectOciTokenClaims) -> Result<Self, Self::Error> {
        match claims.oci {
            Some(oci) => Ok(Self {
                aud: claims.aud,
                exp: claims.exp,
                iat: claims.iat,
                iss: claims.iss,
                sub: claims.sub,
                user: claims.user,
                oci,
                parent: claims.parent,
            }),
            None => Err(TokenError::OciProject {
                error: JsonWebTokenErrorKind::MissingRequiredClaim("oci".into()).into(),
            }),
        }
    }
}

#[cfg(feature = "plus")]
impl ProjectOciClaims {
    pub fn project_uuid(&self) -> ProjectUuid {
        self.sub
    }
}
