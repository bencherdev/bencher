use std::str::FromStr as _;
use std::sync::LazyLock;

use bencher_json::{Email, Jwt, Secret};
use chrono::Utc;
use jsonwebtoken::{
    Algorithm, DecodingKey, EncodingKey, Header, TokenData, Validation, decode, encode,
    errors::ErrorKind as JsonWebTokenErrorKind,
};
#[cfg(feature = "plus")]
use serde::{Serialize, de::DeserializeOwned};

#[cfg(feature = "plus")]
use bencher_json::{
    DateTime, GitHubInstallationId, GitHubRepositoryId, GitHubRepositoryName, JobUuid, ProjectUuid,
    RunnerUuid, UnsubscribeScope, UserUuid,
};

#[cfg(feature = "plus")]
use crate::claims::ProjectOciTokenClaims;
use crate::claims::PublicOciTokenClaims;
#[cfg(feature = "plus")]
use crate::claims::RunnerOciTokenClaims;
use crate::{
    Audience, AuthOciClaims, Claims, OciAction, OciScopeClaims, PublicOciClaims, TokenError,
};
#[cfg(feature = "plus")]
use crate::{
    GitHubGrantClaims, GitHubStateClaims, ProjectOciClaims, RegistryCredentialClaims,
    RegistryParent, RunnerArtifactClaims, RunnerOciClaims, UnsubscribeClaims,
};

static HEADER: LazyLock<Header> = LazyLock::new(Header::default);
const ALGORITHM: Algorithm = Algorithm::HS256;

#[derive(Clone)]
pub struct TokenKey {
    pub issuer: String,
    pub encoding: EncodingKey,
    pub decoding: DecodingKey,
}

impl TokenKey {
    pub fn new(issuer: String, secret_key: &Secret) -> Result<Self, TokenError> {
        let secret_key = secret_key.as_ref().as_bytes();
        Ok(Self {
            issuer,
            encoding: EncodingKey::from_secret(secret_key)
                .map_err(|error| TokenError::Key { error })?,
            decoding: DecodingKey::from_secret(secret_key)
                .map_err(|error| TokenError::Key { error })?,
        })
    }

    fn new_jwt(
        &self,
        audience: Audience,
        email: Email,
        ttl: u32,
        oci: Option<OciScopeClaims>,
    ) -> Result<Jwt, TokenError> {
        let claims = Claims::new(audience, self.issuer.clone(), email, ttl, oci);
        Jwt::from_str(
            &encode(&HEADER, &claims, &self.encoding)
                .map_err(|e| TokenError::Encode { error: e })?,
        )
        .map_err(TokenError::Parse)
    }

    pub fn new_api_key(&self, email: Email, ttl: u32) -> Result<Jwt, TokenError> {
        self.new_jwt(Audience::ApiKey, email, ttl, None)
    }

    /// A legacy API key for `email` issued at `now`, as one that has since expired was.
    #[cfg(feature = "plus")]
    pub fn new_api_key_at(&self, now: DateTime, email: Email, ttl: u32) -> Result<Jwt, TokenError> {
        let (iat, exp) = issued_and_expires(now, ttl);
        self.encode_claims(&Claims {
            aud: Audience::ApiKey.into(),
            exp,
            iat,
            iss: self.issuer.clone(),
            sub: email,
            oci: None,
        })
    }

    pub fn new_oci_public(
        &self,
        ttl: u32,
        repository: Option<String>,
        actions: Vec<OciAction>,
    ) -> Result<Jwt, TokenError> {
        let now = Utc::now().timestamp();
        let claims = PublicOciTokenClaims {
            aud: Audience::OciPublic.into(),
            exp: now.checked_add(i64::from(ttl)).unwrap_or(now),
            iat: now,
            iss: self.issuer.clone(),
            oci: Some(OciScopeClaims {
                repository,
                actions,
            }),
        };
        Jwt::from_str(
            &encode(&HEADER, &claims, &self.encoding)
                .map_err(|e| TokenError::Encode { error: e })?,
        )
        .map_err(TokenError::Parse)
    }

    pub fn new_oci_auth(
        &self,
        email: Email,
        ttl: u32,
        repository: Option<String>,
        actions: Vec<OciAction>,
    ) -> Result<Jwt, TokenError> {
        let oci_claims = OciScopeClaims {
            repository,
            actions,
        };
        self.new_jwt(Audience::OciAuth, email, ttl, Some(oci_claims))
    }

    #[cfg(feature = "plus")]
    pub fn new_oci_project(
        &self,
        project_uuid: ProjectUuid,
        parent: RegistryParent,
        ttl: u32,
        repository: Option<String>,
        actions: Vec<OciAction>,
    ) -> Result<Jwt, TokenError> {
        let now = Utc::now().timestamp();
        let claims = ProjectOciTokenClaims {
            aud: Audience::OciProject.into(),
            exp: now.checked_add(i64::from(ttl)).unwrap_or(now),
            iat: now,
            iss: self.issuer.clone(),
            sub: project_uuid,
            user: None,
            oci: Some(OciScopeClaims {
                repository,
                actions,
            }),
            parent: Some(parent),
        };
        Jwt::from_str(
            &encode(&HEADER, &claims, &self.encoding)
                .map_err(|e| TokenError::Encode { error: e })?,
        )
        .map_err(TokenError::Parse)
    }

    #[cfg(feature = "plus")]
    pub fn new_oci_runner(
        &self,
        runner_uuid: RunnerUuid,
        ttl: u32,
        repository: Option<String>,
        actions: Vec<OciAction>,
    ) -> Result<Jwt, TokenError> {
        let now = Utc::now().timestamp();
        let claims = RunnerOciTokenClaims {
            aud: Audience::OciRunner.into(),
            exp: now.checked_add(i64::from(ttl)).unwrap_or(now),
            iat: now,
            iss: self.issuer.clone(),
            sub: runner_uuid,
            oci: Some(OciScopeClaims {
                repository,
                actions,
            }),
        };
        Jwt::from_str(
            &encode(&HEADER, &claims, &self.encoding)
                .map_err(|e| TokenError::Encode { error: e })?,
        )
        .map_err(TokenError::Parse)
    }

    /// A registry token for a push to `project`, which deletes nothing.
    #[cfg(feature = "plus")]
    pub fn new_oci_push(
        &self,
        now: DateTime,
        project: ProjectUuid,
        user: Option<UserUuid>,
        parent: RegistryParent,
        ttl: u32,
        scope: OciScopeClaims,
    ) -> Result<Jwt, TokenError> {
        let (iat, exp) = issued_and_expires(now, ttl);
        self.encode_claims(&ProjectOciTokenClaims {
            aud: Audience::OciPush.into(),
            exp,
            iat,
            iss: self.issuer.clone(),
            sub: project,
            user,
            oci: Some(scope),
            parent: Some(parent),
        })
    }

    /// A password for Docker, which gets registry tokens for `project` while `parent` works.
    #[cfg(feature = "plus")]
    pub fn new_registry_credential(
        &self,
        now: DateTime,
        ttl: u32,
        project: ProjectUuid,
        parent: RegistryParent,
    ) -> Result<Jwt, TokenError> {
        let (iat, exp) = issued_and_expires(now, ttl);
        self.encode_claims(&RegistryCredentialClaims {
            aud: Audience::RegistryCredential.into(),
            exp,
            iat,
            iss: self.issuer.clone(),
            sub: project,
            parent,
        })
    }

    /// A trip to GitHub that `user` starts to link a repository to `project`, with `setup` from its
    /// setup page.
    #[cfg(feature = "plus")]
    pub fn new_github_state(
        &self,
        now: DateTime,
        ttl: u32,
        user: UserUuid,
        project: ProjectUuid,
        setup: bool,
    ) -> Result<Jwt, TokenError> {
        let (iat, exp) = issued_and_expires(now, ttl);
        self.encode_claims(&GitHubStateClaims {
            aud: Audience::GitHubState.into(),
            exp,
            iat,
            iss: self.issuer.clone(),
            sub: user,
            project,
            setup,
        })
    }

    /// A grant to link the repository, for the user and the project of the trip's `state`.
    #[cfg(feature = "plus")]
    pub fn new_github_grant(
        &self,
        now: DateTime,
        ttl: u32,
        state: &GitHubStateClaims,
        installation: GitHubInstallationId,
        repository: GitHubRepositoryId,
        full_name: GitHubRepositoryName,
    ) -> Result<Jwt, TokenError> {
        let (iat, exp) = issued_and_expires(now, ttl);
        self.encode_claims(&GitHubGrantClaims {
            aud: Audience::GitHubGrant.into(),
            exp,
            iat,
            iss: self.issuer.clone(),
            sub: state.sub,
            project: state.project,
            installation,
            repository,
            full_name,
        })
    }

    /// A link that turns off the emails that `scope` names for `user`.
    #[cfg(feature = "plus")]
    pub fn new_unsubscribe(
        &self,
        now: DateTime,
        ttl: u32,
        user: UserUuid,
        scope: UnsubscribeScope,
    ) -> Result<Jwt, TokenError> {
        let (iat, exp) = issued_and_expires(now, ttl);
        self.encode_claims(&UnsubscribeClaims {
            aud: Audience::Unsubscribe.into(),
            exp,
            iat,
            iss: self.issuer.clone(),
            sub: user,
            scope,
        })
    }

    /// A token that lets a runner upload the artifacts of `execution` until `ttl` runs out.
    #[cfg(feature = "plus")]
    pub fn new_runner_artifact(
        &self,
        now: DateTime,
        ttl: u32,
        execution: JobUuid,
    ) -> Result<Jwt, TokenError> {
        let (iat, exp) = issued_and_expires(now, ttl);
        self.encode_claims(&RunnerArtifactClaims {
            aud: Audience::RunnerArtifact.into(),
            exp,
            iat,
            iss: self.issuer.clone(),
            sub: execution,
        })
    }

    fn validate(
        &self,
        token: &Jwt,
        audience: &[Audience],
    ) -> Result<TokenData<Claims>, TokenError> {
        let mut validation = Validation::new(ALGORITHM);
        validation.set_audience(audience);
        validation.set_issuer(&[self.issuer.as_str()]);
        validation.set_required_spec_claims(&["aud", "exp", "iss", "sub"]);

        let token_data: TokenData<Claims> = decode(token.as_ref(), &self.decoding, &validation)
            .map_err(|error| TokenError::Decode { error })?;
        let exp = token_data.claims.exp;
        let now = Utc::now().timestamp();
        if exp < now {
            Err(TokenError::Expired {
                exp,
                now,
                error: JsonWebTokenErrorKind::ExpiredSignature.into(),
            })
        } else {
            Ok(token_data)
        }
    }

    #[cfg(feature = "plus")]
    pub fn validate_github_state(
        &self,
        token: &Jwt,
        now: DateTime,
    ) -> Result<GitHubStateClaims, TokenError> {
        self.validate_at(
            token,
            Audience::GitHubState,
            now,
            |claims: &GitHubStateClaims| claims.exp,
        )
    }

    #[cfg(feature = "plus")]
    pub fn validate_github_grant(
        &self,
        token: &Jwt,
        now: DateTime,
    ) -> Result<GitHubGrantClaims, TokenError> {
        self.validate_at(
            token,
            Audience::GitHubGrant,
            now,
            |claims: &GitHubGrantClaims| claims.exp,
        )
    }

    #[cfg(feature = "plus")]
    pub fn validate_runner_artifact(
        &self,
        token: &Jwt,
        now: DateTime,
    ) -> Result<RunnerArtifactClaims, TokenError> {
        self.validate_at(
            token,
            Audience::RunnerArtifact,
            now,
            |claims: &RunnerArtifactClaims| claims.exp,
        )
    }

    #[cfg(feature = "plus")]
    pub fn validate_unsubscribe(
        &self,
        token: &Jwt,
        now: DateTime,
    ) -> Result<UnsubscribeClaims, TokenError> {
        self.validate_at(
            token,
            Audience::Unsubscribe,
            now,
            |claims: &UnsubscribeClaims| claims.exp,
        )
    }

    pub fn validate_oci_public(&self, token: &Jwt) -> Result<PublicOciClaims, TokenError> {
        let mut validation = Validation::new(ALGORITHM);
        validation.set_audience(&[Audience::OciPublic]);
        validation.set_issuer(&[self.issuer.as_str()]);
        // No "sub" required — anonymous tokens have no identity
        validation.set_required_spec_claims(&["aud", "exp", "iss"]);

        let token_data: TokenData<PublicOciTokenClaims> =
            decode(token.as_ref(), &self.decoding, &validation)
                .map_err(|error| TokenError::Decode { error })?;
        let exp = token_data.claims.exp;
        let now = Utc::now().timestamp();
        if exp < now {
            Err(TokenError::Expired {
                exp,
                now,
                error: JsonWebTokenErrorKind::ExpiredSignature.into(),
            })
        } else {
            token_data.claims.try_into()
        }
    }

    pub fn validate_oci_auth(&self, token: &Jwt) -> Result<AuthOciClaims, TokenError> {
        self.validate(token, &[Audience::OciAuth])?
            .claims
            .try_into()
    }

    /// The claims of a legacy API key this key issued, as the server checked one before it found
    /// them by their hash, with its expiry left to the token's row.
    pub fn validate_legacy_api_key(&self, token: &Jwt) -> Result<Claims, TokenError> {
        let mut validation = Validation::new(ALGORITHM);
        validation.set_audience(&[Audience::ApiKey]);
        validation.set_issuer(&[self.issuer.as_str()]);
        validation.set_required_spec_claims(&["aud", "exp", "iss", "sub"]);
        validation.validate_exp = false;

        decode::<Claims>(token.as_ref(), &self.decoding, &validation)
            .map(|token_data| token_data.claims)
            .map_err(|error| TokenError::Decode { error })
    }

    #[cfg(feature = "plus")]
    pub fn validate_oci_project(&self, token: &Jwt) -> Result<ProjectOciClaims, TokenError> {
        let mut validation = Validation::new(ALGORITHM);
        validation.set_audience(&[Audience::OciProject]);
        validation.set_issuer(&[self.issuer.as_str()]);
        validation.set_required_spec_claims(&["aud", "exp", "iss", "sub"]);

        let token_data: TokenData<ProjectOciTokenClaims> =
            decode(token.as_ref(), &self.decoding, &validation)
                .map_err(|error| TokenError::Decode { error })?;
        let exp = token_data.claims.exp;
        let now = Utc::now().timestamp();
        if exp < now {
            Err(TokenError::Expired {
                exp,
                now,
                error: JsonWebTokenErrorKind::ExpiredSignature.into(),
            })
        } else {
            token_data.claims.try_into()
        }
    }

    /// The claims of a registry token for a push, which no request that deletes may take.
    #[cfg(feature = "plus")]
    pub fn validate_oci_push(
        &self,
        token: &Jwt,
        now: DateTime,
    ) -> Result<ProjectOciClaims, TokenError> {
        self.validate_at(
            token,
            Audience::OciPush,
            now,
            |claims: &ProjectOciTokenClaims| claims.exp,
        )?
        .try_into()
    }

    #[cfg(feature = "plus")]
    pub fn validate_registry_credential(
        &self,
        token: &Jwt,
        now: DateTime,
    ) -> Result<RegistryCredentialClaims, TokenError> {
        self.validate_at(
            token,
            Audience::RegistryCredential,
            now,
            |claims: &RegistryCredentialClaims| claims.exp,
        )
    }

    #[cfg(feature = "plus")]
    pub fn validate_oci_runner(&self, token: &Jwt) -> Result<RunnerOciClaims, TokenError> {
        let mut validation = Validation::new(ALGORITHM);
        validation.set_audience(&[Audience::OciRunner]);
        validation.set_issuer(&[self.issuer.as_str()]);
        validation.set_required_spec_claims(&["aud", "exp", "iss", "sub"]);

        let token_data: TokenData<RunnerOciTokenClaims> =
            decode(token.as_ref(), &self.decoding, &validation)
                .map_err(|error| TokenError::Decode { error })?;
        let exp = token_data.claims.exp;
        let now = Utc::now().timestamp();
        if exp < now {
            Err(TokenError::Expired {
                exp,
                now,
                error: JsonWebTokenErrorKind::ExpiredSignature.into(),
            })
        } else {
            token_data.claims.try_into()
        }
    }

    #[cfg(feature = "plus")]
    fn encode_claims<C>(&self, claims: &C) -> Result<Jwt, TokenError>
    where
        C: Serialize,
    {
        Jwt::from_str(
            &encode(&HEADER, claims, &self.encoding)
                .map_err(|e| TokenError::Encode { error: e })?,
        )
        .map_err(TokenError::Parse)
    }

    /// The claims of a token for `audience` that has not expired by `now`.
    #[cfg(feature = "plus")]
    fn validate_at<C>(
        &self,
        token: &Jwt,
        audience: Audience,
        now: DateTime,
        exp: fn(&C) -> i64,
    ) -> Result<C, TokenError>
    where
        C: DeserializeOwned,
    {
        let mut validation = Validation::new(ALGORITHM);
        validation.set_audience(&[audience]);
        validation.set_issuer(&[self.issuer.as_str()]);
        validation.set_required_spec_claims(&["aud", "exp", "iss", "sub"]);
        // Expiry is checked against `now` below, so the server's clock decides it.
        validation.validate_exp = false;

        let claims = decode::<C>(token.as_ref(), &self.decoding, &validation)
            .map_err(|error| TokenError::Decode { error })?
            .claims;
        let exp = exp(&claims);
        let now = now.timestamp();
        if exp < now {
            Err(TokenError::Expired {
                exp,
                now,
                error: JsonWebTokenErrorKind::ExpiredSignature.into(),
            })
        } else {
            Ok(claims)
        }
    }
}

/// The issue and expiry times of a token issued at `now` that lasts `ttl` seconds.
#[cfg(feature = "plus")]
fn issued_and_expires(now: DateTime, ttl: u32) -> (i64, i64) {
    let now = now.timestamp();
    (now, now.checked_add(i64::from(ttl)).unwrap_or(now))
}

#[cfg(test)]
mod tests {
    use std::{str::FromStr as _, sync::LazyLock};

    #[cfg(feature = "plus")]
    use bencher_json::{
        CiAccessUuid, DateTime, GitHubInstallationId, GitHubRepositoryId, GitHubRepositoryName,
        JobUuid, OAuthGrantUuid, ProjectKeyUuid, ProjectUuid, RunnerUuid, UnsubscribeScope,
        UserKeyUuid, UserUuid,
    };
    use bencher_json::{Email, Jwt};
    use hegel::{TestCase, generators as gs};
    use serde::Serialize;

    #[cfg(feature = "plus")]
    use crate::claims::{ProjectOciTokenClaims, RunnerOciTokenClaims};
    use crate::{
        Audience, Claims, DEFAULT_SECRET_KEY, OciAction, OciScopeClaims, TokenError,
        claims::PublicOciTokenClaims,
    };
    #[cfg(feature = "plus")]
    use crate::{
        GitHubGrantClaims, GitHubStateClaims, RegistryCredentialClaims, RegistryParent,
        RunnerArtifactClaims, UnsubscribeClaims,
    };

    use super::TokenKey;

    const ISSUER: &str = "bencher.dev";

    #[cfg(feature = "plus")]
    const YEAR: u32 = 365 * 24 * 60 * 60;

    static EMAIL: LazyLock<Email> = LazyLock::new(|| "info@bencher.dev".parse().unwrap());

    fn key() -> TokenKey {
        TokenKey::new(ISSUER.to_owned(), &DEFAULT_SECRET_KEY).unwrap()
    }

    #[cfg(feature = "plus")]
    fn at(timestamp: i64) -> DateTime {
        DateTime::try_from(timestamp).unwrap()
    }

    fn now() -> i64 {
        chrono::Utc::now().timestamp()
    }

    /// Each kind of token, minted by its own constructor and checked by its own validation.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Kind {
        ApiKey,
        OciPublic,
        OciAuth,
        #[cfg(feature = "plus")]
        OciProject,
        #[cfg(feature = "plus")]
        OciRunner,
        #[cfg(feature = "plus")]
        OciPush,
        #[cfg(feature = "plus")]
        RegistryCredential,
        #[cfg(feature = "plus")]
        GitHubState,
        #[cfg(feature = "plus")]
        GitHubGrant,
        #[cfg(feature = "plus")]
        Unsubscribe,
        #[cfg(feature = "plus")]
        RunnerArtifact,
    }

    const KINDS: &[Kind] = &[
        Kind::ApiKey,
        Kind::OciPublic,
        Kind::OciAuth,
        #[cfg(feature = "plus")]
        Kind::OciProject,
        #[cfg(feature = "plus")]
        Kind::OciRunner,
        #[cfg(feature = "plus")]
        Kind::OciPush,
        #[cfg(feature = "plus")]
        Kind::RegistryCredential,
        #[cfg(feature = "plus")]
        Kind::GitHubState,
        #[cfg(feature = "plus")]
        Kind::GitHubGrant,
        #[cfg(feature = "plus")]
        Kind::Unsubscribe,
        #[cfg(feature = "plus")]
        Kind::RunnerArtifact,
    ];

    /// The kinds whose validation reads the system clock rather than a `now` it is given.
    const CLOCK_KINDS: &[Kind] = &[
        Kind::ApiKey,
        Kind::OciPublic,
        Kind::OciAuth,
        #[cfg(feature = "plus")]
        Kind::OciProject,
        #[cfg(feature = "plus")]
        Kind::OciRunner,
    ];

    /// The kinds whose constructor and validation are given `now`.
    #[cfg(feature = "plus")]
    const GIVEN_NOW_KINDS: [Kind; 6] = [
        Kind::GitHubState,
        Kind::GitHubGrant,
        Kind::Unsubscribe,
        Kind::RunnerArtifact,
        Kind::OciPush,
        Kind::RegistryCredential,
    ];

    impl Kind {
        fn audience(self) -> Audience {
            match self {
                Self::ApiKey => Audience::ApiKey,
                Self::OciPublic => Audience::OciPublic,
                Self::OciAuth => Audience::OciAuth,
                #[cfg(feature = "plus")]
                Self::OciProject => Audience::OciProject,
                #[cfg(feature = "plus")]
                Self::OciRunner => Audience::OciRunner,
                #[cfg(feature = "plus")]
                Self::OciPush => Audience::OciPush,
                #[cfg(feature = "plus")]
                Self::RegistryCredential => Audience::RegistryCredential,
                #[cfg(feature = "plus")]
                Self::GitHubState => Audience::GitHubState,
                #[cfg(feature = "plus")]
                Self::GitHubGrant => Audience::GitHubGrant,
                #[cfg(feature = "plus")]
                Self::Unsubscribe => Audience::Unsubscribe,
                #[cfg(feature = "plus")]
                Self::RunnerArtifact => Audience::RunnerArtifact,
            }
        }
    }

    /// What a token is minted with, beyond its kind and lifetime.
    #[derive(Debug, Clone)]
    struct Subject {
        repository: Option<String>,
        actions: Vec<OciAction>,
        #[cfg(feature = "plus")]
        project: ProjectUuid,
        #[cfg(feature = "plus")]
        runner: RunnerUuid,
        #[cfg(feature = "plus")]
        user: UserUuid,
        #[cfg(feature = "plus")]
        unsubscribe: UnsubscribeScope,
        #[cfg(feature = "plus")]
        execution: JobUuid,
        #[cfg(feature = "plus")]
        setup: bool,
        #[cfg(feature = "plus")]
        parent: RegistryParent,
    }

    fn repository() -> impl gs::PrintableGenerator<Option<String>> {
        gs::optional(gs::text().max_size(40))
    }

    fn actions() -> impl gs::PrintableGenerator<Vec<OciAction>> {
        gs::vecs(gs::sampled_from(vec![OciAction::Pull, OciAction::Push])).max_size(3)
    }

    #[cfg(feature = "plus")]
    fn parents() -> [RegistryParent; 4] {
        [
            RegistryParent::CliGrant(OAuthGrantUuid::new()),
            RegistryParent::UserKey(UserKeyUuid::new()),
            RegistryParent::ProjectKey(ProjectKeyUuid::new()),
            RegistryParent::CiAccess(CiAccessUuid::new()),
        ]
    }

    fn subject(repository: Option<String>, actions: Vec<OciAction>) -> Subject {
        Subject {
            repository,
            actions,
            #[cfg(feature = "plus")]
            project: ProjectUuid::new(),
            #[cfg(feature = "plus")]
            runner: RunnerUuid::new(),
            #[cfg(feature = "plus")]
            user: UserUuid::new(),
            #[cfg(feature = "plus")]
            unsubscribe: UnsubscribeScope::UsageAlert,
            #[cfg(feature = "plus")]
            execution: JobUuid::new(),
            #[cfg(feature = "plus")]
            setup: true,
            #[cfg(feature = "plus")]
            parent: RegistryParent::CliGrant(OAuthGrantUuid::new()),
        }
    }

    impl Subject {
        fn scope(&self) -> OciScopeClaims {
            OciScopeClaims {
                repository: self.repository.clone(),
                actions: self.actions.clone(),
            }
        }

        #[cfg(feature = "plus")]
        fn state(&self, now: i64, ttl: u32) -> GitHubStateClaims {
            GitHubStateClaims {
                aud: Audience::GitHubState.into(),
                exp: now + i64::from(ttl),
                iat: now,
                iss: ISSUER.to_owned(),
                sub: self.user,
                project: self.project,
                setup: self.setup,
            }
        }

        /// What the validation of a token of `kind` minted for this subject reads back.
        fn read(&self, kind: Kind, ttl: u32) -> Read {
            let lifetime = Some(i64::from(ttl));
            let audience = Some(kind.audience().to_string());
            let scope = Some((self.repository.clone(), self.actions.clone()));
            match kind {
                Kind::ApiKey => Read {
                    audience,
                    subject: Some(EMAIL.to_string()),
                    lifetime,
                    scope: None,
                },
                Kind::OciPublic => Read {
                    audience: None,
                    subject: None,
                    lifetime: None,
                    scope,
                },
                Kind::OciAuth => Read {
                    audience,
                    subject: Some(EMAIL.to_string()),
                    lifetime,
                    scope,
                },
                #[cfg(feature = "plus")]
                Kind::OciProject => Read {
                    audience,
                    subject: Some(self.project.to_string()),
                    lifetime,
                    scope,
                },
                #[cfg(feature = "plus")]
                Kind::OciPush => Read {
                    audience,
                    subject: Some(format!("{} {:?}", self.project, Some(self.user))),
                    lifetime,
                    scope,
                },
                #[cfg(feature = "plus")]
                Kind::OciRunner => Read {
                    audience,
                    subject: Some(self.runner.to_string()),
                    lifetime,
                    scope,
                },
                #[cfg(feature = "plus")]
                Kind::RegistryCredential => Read {
                    audience,
                    subject: Some(format!("{} {:?}", self.project, self.parent)),
                    lifetime,
                    scope: None,
                },
                #[cfg(feature = "plus")]
                Kind::GitHubState => Read {
                    audience,
                    subject: Some(format!("{} {} {}", self.user, self.project, self.setup)),
                    lifetime,
                    scope: None,
                },
                #[cfg(feature = "plus")]
                Kind::GitHubGrant => {
                    let (installation, repository, full_name) = grant();
                    Read {
                        audience,
                        subject: Some(format!(
                            "{} {} {} {} {full_name}",
                            self.user,
                            self.project,
                            u64::from(installation),
                            u64::from(repository)
                        )),
                        lifetime,
                        scope: None,
                    }
                },
                #[cfg(feature = "plus")]
                Kind::Unsubscribe => Read {
                    audience,
                    subject: Some(format!("{} {:?}", self.user, self.unsubscribe)),
                    lifetime,
                    scope: None,
                },
                #[cfg(feature = "plus")]
                Kind::RunnerArtifact => Read {
                    audience,
                    subject: Some(self.execution.to_string()),
                    lifetime,
                    scope: None,
                },
            }
        }
    }

    /// The repository a grant links.
    #[cfg(feature = "plus")]
    fn grant() -> (
        GitHubInstallationId,
        GitHubRepositoryId,
        GitHubRepositoryName,
    ) {
        (
            GitHubInstallationId::try_from(2048).unwrap(),
            GitHubRepositoryId::try_from(4096).unwrap(),
            "octo-cat/hello-world".parse().unwrap(),
        )
    }

    /// The claims a validation reads back, as far as each kind exposes them.
    #[derive(Debug, PartialEq, Eq)]
    struct Read {
        audience: Option<String>,
        subject: Option<String>,
        lifetime: Option<i64>,
        scope: Option<(Option<String>, Vec<OciAction>)>,
    }

    /// A token of `kind` from its own constructor, issued at `now` for `ttl` seconds.
    #[cfg_attr(
        not(feature = "plus"),
        expect(
            unused_variables,
            reason = "only the Bencher Plus tokens are issued at a given time"
        )
    )]
    fn mint(key: &TokenKey, kind: Kind, subject: &Subject, now: i64, ttl: u32) -> Jwt {
        let Subject {
            repository,
            actions,
            ..
        } = subject.clone();
        match kind {
            Kind::ApiKey => key.new_api_key(EMAIL.clone(), ttl),
            Kind::OciPublic => key.new_oci_public(ttl, repository, actions),
            Kind::OciAuth => key.new_oci_auth(EMAIL.clone(), ttl, repository, actions),
            #[cfg(feature = "plus")]
            Kind::OciProject => {
                key.new_oci_project(subject.project, subject.parent, ttl, repository, actions)
            },
            #[cfg(feature = "plus")]
            Kind::OciRunner => key.new_oci_runner(subject.runner, ttl, repository, actions),
            #[cfg(feature = "plus")]
            Kind::OciPush => key.new_oci_push(
                at(now),
                subject.project,
                Some(subject.user),
                subject.parent,
                ttl,
                OciScopeClaims {
                    repository,
                    actions,
                },
            ),
            #[cfg(feature = "plus")]
            Kind::RegistryCredential => {
                key.new_registry_credential(at(now), ttl, subject.project, subject.parent)
            },
            #[cfg(feature = "plus")]
            Kind::GitHubState => {
                key.new_github_state(at(now), ttl, subject.user, subject.project, subject.setup)
            },
            #[cfg(feature = "plus")]
            Kind::GitHubGrant => {
                let (installation, repository, full_name) = grant();
                key.new_github_grant(
                    at(now),
                    ttl,
                    &subject.state(now, ttl),
                    installation,
                    repository,
                    full_name,
                )
            },
            #[cfg(feature = "plus")]
            Kind::Unsubscribe => {
                key.new_unsubscribe(at(now), ttl, subject.user, subject.unsubscribe)
            },
            #[cfg(feature = "plus")]
            Kind::RunnerArtifact => key.new_runner_artifact(at(now), ttl, subject.execution),
        }
        .unwrap()
    }

    fn encode(key: &TokenKey, claims: &impl Serialize) -> Jwt {
        Jwt::from_str(&jsonwebtoken::encode(&super::HEADER, claims, &key.encoding).unwrap())
            .unwrap()
    }

    /// The claims a token of `kind` carries, under `audience` and expiring at `exp`, written
    /// without its constructor.
    #[expect(clippy::too_many_lines, reason = "one arm for each kind of token")]
    fn forge(key: &TokenKey, kind: Kind, subject: &Subject, audience: Audience, exp: i64) -> Jwt {
        let (aud, iat, iss) = (audience.to_string(), exp - 1, ISSUER.to_owned());
        let oci = Some(subject.scope());
        match kind {
            Kind::ApiKey | Kind::OciAuth => encode(
                key,
                &Claims {
                    aud,
                    exp,
                    iat,
                    iss,
                    sub: EMAIL.clone(),
                    oci: (kind == Kind::OciAuth).then_some(subject.scope()),
                },
            ),
            Kind::OciPublic => encode(
                key,
                &PublicOciTokenClaims {
                    aud,
                    exp,
                    iat,
                    iss,
                    oci,
                },
            ),
            #[cfg(feature = "plus")]
            Kind::OciProject | Kind::OciPush => encode(
                key,
                &ProjectOciTokenClaims {
                    aud,
                    exp,
                    iat,
                    iss,
                    sub: subject.project,
                    user: (kind == Kind::OciPush).then_some(subject.user),
                    oci,
                    parent: Some(subject.parent),
                },
            ),
            #[cfg(feature = "plus")]
            Kind::OciRunner => encode(
                key,
                &RunnerOciTokenClaims {
                    aud,
                    exp,
                    iat,
                    iss,
                    sub: subject.runner,
                    oci,
                },
            ),
            #[cfg(feature = "plus")]
            Kind::RegistryCredential => encode(
                key,
                &RegistryCredentialClaims {
                    aud,
                    exp,
                    iat,
                    iss,
                    sub: subject.project,
                    parent: subject.parent,
                },
            ),
            #[cfg(feature = "plus")]
            Kind::GitHubState => encode(
                key,
                &GitHubStateClaims {
                    aud,
                    ..subject.state(iat, 1)
                },
            ),
            #[cfg(feature = "plus")]
            Kind::GitHubGrant => {
                let (installation, repository, full_name) = grant();
                encode(
                    key,
                    &GitHubGrantClaims {
                        aud,
                        exp,
                        iat,
                        iss,
                        sub: subject.user,
                        project: subject.project,
                        installation,
                        repository,
                        full_name,
                    },
                )
            },
            #[cfg(feature = "plus")]
            Kind::Unsubscribe => encode(
                key,
                &UnsubscribeClaims {
                    aud,
                    exp,
                    iat,
                    iss,
                    sub: subject.user,
                    scope: subject.unsubscribe,
                },
            ),
            #[cfg(feature = "plus")]
            Kind::RunnerArtifact => encode(
                key,
                &RunnerArtifactClaims {
                    aud,
                    exp,
                    iat,
                    iss,
                    sub: subject.execution,
                },
            ),
        }
    }

    /// The validation of a token of `kind`, with `now` for the kinds that are given one.
    #[cfg_attr(
        not(feature = "plus"),
        expect(
            unused_variables,
            reason = "only the Bencher Plus tokens are given the time"
        )
    )]
    #[expect(clippy::too_many_lines, reason = "one arm for each kind of token")]
    fn validate(key: &TokenKey, kind: Kind, token: &Jwt, now: i64) -> Result<Read, TokenError> {
        let scope = |oci: OciScopeClaims| Some((oci.repository, oci.actions));
        Ok(match kind {
            Kind::ApiKey => {
                let claims = key.validate_legacy_api_key(token)?;
                Read {
                    audience: Some(claims.aud),
                    subject: Some(claims.sub.to_string()),
                    lifetime: Some(claims.exp - claims.iat),
                    scope: claims.oci.and_then(scope),
                }
            },
            Kind::OciPublic => Read {
                audience: None,
                subject: None,
                lifetime: None,
                scope: scope(key.validate_oci_public(token)?.oci),
            },
            Kind::OciAuth => {
                let claims = key.validate_oci_auth(token)?;
                Read {
                    audience: Some(claims.aud),
                    subject: Some(claims.sub.to_string()),
                    lifetime: Some(claims.exp - claims.iat),
                    scope: scope(claims.oci),
                }
            },
            #[cfg(feature = "plus")]
            Kind::OciProject => {
                let claims = key.validate_oci_project(token)?;
                Read {
                    subject: Some(claims.project_uuid().to_string()),
                    audience: Some(claims.aud),
                    lifetime: Some(claims.exp - claims.iat),
                    scope: scope(claims.oci),
                }
            },
            #[cfg(feature = "plus")]
            Kind::OciRunner => {
                let claims = key.validate_oci_runner(token)?;
                Read {
                    subject: Some(claims.runner_uuid().to_string()),
                    audience: Some(claims.aud),
                    lifetime: Some(claims.exp - claims.iat),
                    scope: scope(claims.oci),
                }
            },
            #[cfg(feature = "plus")]
            Kind::OciPush => {
                let claims = key.validate_oci_push(token, at(now))?;
                Read {
                    subject: Some(format!("{} {:?}", claims.project_uuid(), claims.user)),
                    audience: Some(claims.aud),
                    lifetime: Some(claims.exp - claims.iat),
                    scope: scope(claims.oci),
                }
            },
            #[cfg(feature = "plus")]
            Kind::RegistryCredential => {
                let claims = key.validate_registry_credential(token, at(now))?;
                Read {
                    audience: Some(claims.aud),
                    subject: Some(format!("{} {:?}", claims.sub, claims.parent)),
                    lifetime: Some(claims.exp - claims.iat),
                    scope: None,
                }
            },
            #[cfg(feature = "plus")]
            Kind::GitHubState => {
                let claims = key.validate_github_state(token, at(now))?;
                Read {
                    audience: Some(claims.aud),
                    subject: Some(format!(
                        "{} {} {}",
                        claims.sub, claims.project, claims.setup
                    )),
                    lifetime: Some(claims.exp - claims.iat),
                    scope: None,
                }
            },
            #[cfg(feature = "plus")]
            Kind::GitHubGrant => {
                let claims = key.validate_github_grant(token, at(now))?;
                Read {
                    audience: Some(claims.aud),
                    subject: Some(format!(
                        "{} {} {} {} {}",
                        claims.sub,
                        claims.project,
                        u64::from(claims.installation),
                        u64::from(claims.repository),
                        claims.full_name
                    )),
                    lifetime: Some(claims.exp - claims.iat),
                    scope: None,
                }
            },
            #[cfg(feature = "plus")]
            Kind::Unsubscribe => {
                let claims = key.validate_unsubscribe(token, at(now))?;
                Read {
                    audience: Some(claims.aud),
                    subject: Some(format!("{} {:?}", claims.sub, claims.scope)),
                    lifetime: Some(claims.exp - claims.iat),
                    scope: None,
                }
            },
            #[cfg(feature = "plus")]
            Kind::RunnerArtifact => {
                let claims = key.validate_runner_artifact(token, at(now))?;
                Read {
                    audience: Some(claims.aud),
                    subject: Some(claims.sub.to_string()),
                    lifetime: Some(claims.exp - claims.iat),
                    scope: None,
                }
            },
        })
    }

    // A token minted for one kind passes only that kind's validation, which reads back what
    // it was minted with. And each validation takes its own claims only under its own audience,
    // so a grant, which holds every claim of a state, is no state.
    #[hegel::test]
    #[hegel::explicit_test_case(ttl = u32::MAX, repository = None::<String>, actions = Vec::<OciAction>::new())]
    #[hegel::explicit_test_case(ttl = 60u32, repository = Some("test-org/test-project".to_owned()), actions = vec![OciAction::Pull, OciAction::Push])]
    fn property_a_token_passes_only_its_own_kind_s_validation(tc: TestCase) {
        let ttl = tc.draw(gs::integers::<u32>().min_value(60));
        let repository = tc.draw(repository());
        let actions = tc.draw(actions());
        let subject = subject(repository, actions);
        let key = key();
        let now = now();
        for &minted in KINDS {
            let token = mint(&key, minted, &subject, now, ttl);
            for &checked in KINDS {
                let read = validate(&key, checked, &token, now);
                if checked == minted {
                    assert_eq!(read.unwrap(), subject.read(minted, ttl), "{minted:?}");
                } else if let Ok(read) = read {
                    panic!("{minted:?} passed as {checked:?}: {read:?}");
                }
            }
        }
        for &checked in KINDS {
            for &audience in KINDS {
                let forged = forge(&key, checked, &subject, audience.audience(), now + 3600);
                let read = validate(&key, checked, &forged, now);
                assert_eq!(
                    read.is_ok(),
                    audience == checked,
                    "{checked:?} as {audience:?}"
                );
            }
        }
    }

    // Kills a trip that was on its way during an update and that the new server refuses, or takes for
    // one from the setup page.
    #[cfg(feature = "plus")]
    #[test]
    fn a_github_state_with_no_setup_claim_is_not_from_the_setup_page() {
        #[derive(Serialize)]
        struct OldGitHubStateClaims {
            aud: String,
            exp: i64,
            iat: i64,
            iss: String,
            sub: UserUuid,
            project: ProjectUuid,
        }

        let key = key();
        let issued = now();
        let (user, project) = (UserUuid::new(), ProjectUuid::new());
        let old = encode(
            &key,
            &OldGitHubStateClaims {
                aud: Audience::GitHubState.to_string(),
                exp: issued + 600,
                iat: issued,
                iss: ISSUER.to_owned(),
                sub: user,
                project,
            },
        );
        let claims = key.validate_github_state(&old, at(issued)).unwrap();
        assert_eq!(
            (claims.sub, claims.project, claims.setup),
            (user, project, false)
        );
    }

    // A registry credential reads back the credential that it was made with, of the same kind and
    // with the same UUID. Kills one that names no kind, where a key's UUID could name a grant.
    #[cfg(feature = "plus")]
    #[test]
    fn a_registry_credential_names_its_parent() {
        let key = key();
        let now = at(now());
        for parent in parents() {
            let token = key
                .new_registry_credential(now, 60, ProjectUuid::new(), parent)
                .unwrap();
            let claims = key.validate_registry_credential(&token, now).unwrap();
            assert_eq!(claims.parent, parent);
        }
    }

    // Kills a registry token that does not say which credential got it, and one from before that claim
    // that the server refuses, or that opens something else.
    #[cfg(feature = "plus")]
    #[test]
    fn a_project_s_registry_token_names_its_parent() {
        #[derive(Serialize)]
        struct OldProjectOciTokenClaims {
            aud: String,
            exp: i64,
            iat: i64,
            iss: String,
            sub: ProjectUuid,
            oci: OciScopeClaims,
        }

        let key = key();
        let issued = now();
        let project = ProjectUuid::new();
        let repository = Some("project/api".to_owned());
        let actions = vec![OciAction::Pull, OciAction::Push];
        let read = |token: &Jwt, is_push: bool| {
            let claims = if is_push {
                key.validate_oci_push(token, at(issued))
            } else {
                key.validate_oci_project(token)
            };
            let claims = claims.unwrap();
            let OciScopeClaims {
                repository,
                actions,
            } = claims.oci;
            (claims.sub, repository, actions, claims.parent)
        };
        let scope = (repository, actions);
        for (is_push, aud) in [(false, Audience::OciProject), (true, Audience::OciPush)] {
            let (repository, actions) = scope.clone();
            let old = encode(
                &key,
                &OldProjectOciTokenClaims {
                    aud: aud.to_string(),
                    exp: issued + 300,
                    iat: issued,
                    iss: ISSUER.to_owned(),
                    sub: project,
                    oci: OciScopeClaims {
                        repository,
                        actions,
                    },
                },
            );
            let expected = (project, scope.0.clone(), scope.1.clone(), None);
            assert_eq!(read(&old, is_push), expected);
            for parent in parents() {
                let (repository, actions) = scope.clone();
                let token = if is_push {
                    let scope = OciScopeClaims {
                        repository,
                        actions,
                    };
                    key.new_oci_push(at(issued), project, None, parent, 300, scope)
                } else {
                    key.new_oci_project(project, parent, 300, repository, actions)
                };
                let expected = (project, scope.0.clone(), scope.1.clone(), Some(parent));
                assert_eq!(read(&token.unwrap(), is_push), expected);
            }
        }
    }

    // A token passes only until it expires, except a legacy API key, whose expiry its row
    // decides. The validation that reads the system clock is given tokens that expired up to
    // a minute ago, inside the leeway the JWT library allows itself, and long ago.
    #[hegel::test]
    #[hegel::explicit_test_case(age = 1u32, ttl = 60u32, repository = None::<String>, actions = Vec::<OciAction>::new())]
    #[hegel::explicit_test_case(age = 59u32, ttl = 60u32, repository = None::<String>, actions = vec![OciAction::Pull])]
    #[hegel::explicit_test_case(age = 100u32, ttl = 60u32, repository = None::<String>, actions = vec![OciAction::Push])]
    fn property_a_token_passes_only_before_it_expires(tc: TestCase) {
        let age = tc.draw(gs::integers::<u32>().min_value(1).max_value(1_000_000));
        let ttl = tc.draw(gs::integers::<u32>().min_value(60));
        let repository = tc.draw(repository());
        let actions = tc.draw(actions());
        let subject = subject(repository, actions);
        let key = key();
        let now = now();
        for &kind in CLOCK_KINDS {
            let fresh = mint(&key, kind, &subject, now, ttl);
            assert_eq!(
                validate(&key, kind, &fresh, now).ok(),
                Some(subject.read(kind, ttl))
            );
            let expired = forge(&key, kind, &subject, kind.audience(), now - i64::from(age));
            let passes = validate(&key, kind, &expired, now).is_ok();
            assert_eq!(passes, kind == Kind::ApiKey, "{kind:?} expired {age} s ago");
        }
    }

    // A token given the time lasts its time to live by the server's clock, the `now` it is given,
    // so it passes at its expiry and not a second after.
    #[cfg(feature = "plus")]
    #[hegel::test]
    #[hegel::explicit_test_case(kind = 0usize, ttl = 600u32, after = 600u32)]
    #[hegel::explicit_test_case(kind = 0usize, ttl = 600u32, after = 601u32)]
    #[hegel::explicit_test_case(kind = 1usize, ttl = 600u32, after = 600u32)]
    #[hegel::explicit_test_case(kind = 1usize, ttl = 600u32, after = 601u32)]
    #[hegel::explicit_test_case(kind = 2usize, ttl = YEAR, after = YEAR)]
    #[hegel::explicit_test_case(kind = 2usize, ttl = YEAR, after = YEAR + 1)]
    #[hegel::explicit_test_case(kind = 3usize, ttl = 3600u32, after = 3600u32)]
    #[hegel::explicit_test_case(kind = 3usize, ttl = 3600u32, after = 3601u32)]
    #[hegel::explicit_test_case(kind = 4usize, ttl = 300u32, after = 300u32)]
    #[hegel::explicit_test_case(kind = 4usize, ttl = 300u32, after = 301u32)]
    #[hegel::explicit_test_case(kind = 5usize, ttl = 1800u32, after = 1800u32)]
    #[hegel::explicit_test_case(kind = 5usize, ttl = 1800u32, after = 1801u32)]
    fn property_a_token_given_the_time_lasts_its_ttl(tc: TestCase) {
        let kind = tc.draw(gs::integers::<usize>().max_value(GIVEN_NOW_KINDS.len() - 1));
        let ttl = tc.draw(gs::integers::<u32>().max_value(YEAR));
        let after = tc.draw(gs::integers::<u32>().max_value(2 * YEAR));
        let kind = GIVEN_NOW_KINDS[kind];
        let subject = subject(None, Vec::new());
        // Long past, so only the `now` a validation is given can accept a token issued then.
        let issued = 1_600_000_000;
        let key = key();
        let token = mint(&key, kind, &subject, issued, ttl);
        let read = validate(&key, kind, &token, issued + i64::from(after));
        assert_eq!(read.is_ok(), after <= ttl, "{kind:?} {ttl} {after}");
        if let Ok(read) = read {
            assert_eq!(read, subject.read(kind, ttl));
        }
    }

    // A token passes only under this server's own signature: not another key's, and not its own
    // with any character changed.
    #[hegel::test]
    #[hegel::explicit_test_case(place = 0usize, shift = 1usize)]
    fn property_a_token_needs_the_server_s_signature(tc: TestCase) {
        const BASE64_URL: &[u8] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
        // The last of the 43 characters of a signature has bits that no byte of it holds.
        let place = tc.draw(gs::integers::<usize>().max_value(41));
        let shift = tc.draw(gs::integers::<usize>().min_value(1).max_value(63));
        let subject = subject(None, vec![OciAction::Pull]);
        let key = key();
        let other_key = TokenKey::new(
            ISSUER.to_owned(),
            &"ANOTHER_SERVERS_SECRET_KEY".parse().unwrap(),
        )
        .unwrap();
        let now = now();
        for &kind in KINDS {
            let token = mint(&key, kind, &subject, now, 3600);
            assert_eq!(
                validate(&key, kind, &token, now).unwrap(),
                subject.read(kind, 3600)
            );
            let elsewhere = mint(&other_key, kind, &subject, now, 3600);
            assert!(
                validate(&key, kind, &elsewhere, now).is_err(),
                "{kind:?} signed elsewhere"
            );
            let (claims, signature) = token.as_ref().rsplit_once('.').unwrap();
            let mut signature = signature.as_bytes().to_vec();
            let digit = BASE64_URL
                .iter()
                .position(|&digit| digit == signature[place])
                .unwrap();
            signature[place] = BASE64_URL[(digit + shift) % BASE64_URL.len()];
            let signature = String::from_utf8(signature).unwrap();
            let changed = Jwt::from_str(&format!("{claims}.{signature}")).unwrap();
            assert!(
                validate(&key, kind, &changed, now).is_err(),
                "{kind:?} with character {place} of its signature changed"
            );
        }
    }
}
