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
    RunnerUuid, UserUuid,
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
    GitHubGrantClaims, GitHubStateClaims, ProjectOciClaims, RunnerArtifactClaims, RunnerOciClaims,
    UnsubscribeClaims,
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

    /// A trip to GitHub that `user` starts to link a repository to `project`.
    #[cfg(feature = "plus")]
    pub fn new_github_state(
        &self,
        now: DateTime,
        ttl: u32,
        user: UserUuid,
        project: ProjectUuid,
    ) -> Result<Jwt, TokenError> {
        let (iat, exp) = issued_and_expires(now, ttl);
        self.encode_claims(&GitHubStateClaims {
            aud: Audience::GitHubState.into(),
            exp,
            iat,
            iss: self.issuer.clone(),
            sub: user,
            project,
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

    /// A link that turns `user`'s alert digest off.
    #[cfg(feature = "plus")]
    pub fn new_unsubscribe(
        &self,
        now: DateTime,
        ttl: u32,
        user: UserUuid,
    ) -> Result<Jwt, TokenError> {
        let (iat, exp) = issued_and_expires(now, ttl);
        self.encode_claims(&UnsubscribeClaims {
            aud: Audience::Unsubscribe.into(),
            exp,
            iat,
            iss: self.issuer.clone(),
            sub: user,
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
    use bencher_json::{DateTime, UserUuid};
    use bencher_json::{Email, Jwt};

    use crate::{Audience, Claims, DEFAULT_SECRET_KEY, OciAction, OciScopeClaims};

    use super::TokenKey;

    const BENCHER_DOT_DEV_ISSUER: &str = "bencher.dev";
    const TTL: u32 = u32::MAX;

    static EMAIL: LazyLock<Email> = LazyLock::new(|| "info@bencher.dev".parse().unwrap());

    /// Long past, so only the `now` a validation is given can accept a token issued then.
    #[cfg(feature = "plus")]
    const NOW: i64 = 1_789_344_000;

    fn make_expired_token(
        secret_key: &TokenKey,
        audience: Audience,
        oci: Option<OciScopeClaims>,
    ) -> Jwt {
        let now = chrono::Utc::now().timestamp();
        let claims = Claims {
            aud: audience.to_string(),
            exp: now - 100,
            iat: now - 200,
            iss: BENCHER_DOT_DEV_ISSUER.to_owned(),
            sub: EMAIL.clone(),
            oci,
        };
        Jwt::from_str(&jsonwebtoken::encode(&super::HEADER, &claims, &secret_key.encoding).unwrap())
            .unwrap()
    }

    #[cfg(feature = "plus")]
    fn at(timestamp: i64) -> DateTime {
        DateTime::try_from(timestamp).unwrap()
    }

    // --- GitHub link tokens ---

    #[cfg(feature = "plus")]
    const GITHUB_TTL: u32 = 10 * 60;

    #[cfg(feature = "plus")]
    fn github_state(secret_key: &TokenKey) -> (Jwt, crate::GitHubStateClaims) {
        let token = secret_key
            .new_github_state(
                at(NOW),
                GITHUB_TTL,
                UserUuid::new(),
                bencher_json::ProjectUuid::new(),
            )
            .unwrap();
        let claims = secret_key.validate_github_state(&token, at(NOW)).unwrap();
        (token, claims)
    }

    #[cfg(feature = "plus")]
    fn github_grant(secret_key: &TokenKey, state: &crate::GitHubStateClaims) -> Jwt {
        secret_key
            .new_github_grant(
                at(NOW),
                GITHUB_TTL,
                state,
                bencher_json::GitHubInstallationId::try_from(2048).unwrap(),
                bencher_json::GitHubRepositoryId::try_from(4096).unwrap(),
                "octo-cat/hello-world".parse().unwrap(),
            )
            .unwrap()
    }

    // Kills a state that loses its user or its project, or expires by the system clock.
    #[cfg(feature = "plus")]
    #[test]
    fn jwt_github_state() {
        let secret_key =
            TokenKey::new(BENCHER_DOT_DEV_ISSUER.to_owned(), &DEFAULT_SECRET_KEY).unwrap();
        let user = UserUuid::new();
        let project = bencher_json::ProjectUuid::new();

        let token = secret_key
            .new_github_state(at(NOW), GITHUB_TTL, user, project)
            .unwrap();

        let claims = secret_key.validate_github_state(&token, at(NOW)).unwrap();
        assert_eq!(claims.aud, Audience::GitHubState.to_string());
        assert_eq!(claims.sub, user);
        assert_eq!(claims.project, project);
    }

    // Kills a grant that takes its user or its project from anywhere but the state, or loses its
    // installation, its repository, or its full name.
    #[cfg(feature = "plus")]
    #[test]
    fn jwt_github_grant() {
        let secret_key =
            TokenKey::new(BENCHER_DOT_DEV_ISSUER.to_owned(), &DEFAULT_SECRET_KEY).unwrap();
        let (_state_token, state) = github_state(&secret_key);

        let token = github_grant(&secret_key, &state);

        let claims = secret_key.validate_github_grant(&token, at(NOW)).unwrap();
        assert_eq!(claims.aud, Audience::GitHubGrant.to_string());
        assert_eq!(claims.sub, state.sub);
        assert_eq!(claims.project, state.project);
        assert_eq!(u64::from(claims.installation), 2048);
        assert_eq!(u64::from(claims.repository), 4096);
        assert_eq!(claims.full_name.to_string(), "octo-cat/hello-world");
    }

    // Kills a state or a grant that outlives its ten minutes, or expires by the system clock.
    #[cfg(feature = "plus")]
    #[test]
    fn jwt_github_state_and_grant_expire() {
        let secret_key =
            TokenKey::new(BENCHER_DOT_DEV_ISSUER.to_owned(), &DEFAULT_SECRET_KEY).unwrap();
        let (state_token, state) = github_state(&secret_key);
        let grant_token = github_grant(&secret_key, &state);
        let expiration = NOW + i64::from(GITHUB_TTL);

        secret_key
            .validate_github_state(&state_token, at(expiration))
            .unwrap();
        secret_key
            .validate_github_state(&state_token, at(expiration + 1))
            .unwrap_err();
        secret_key
            .validate_github_grant(&grant_token, at(expiration))
            .unwrap();
        secret_key
            .validate_github_grant(&grant_token, at(expiration + 1))
            .unwrap_err();
    }

    // A grant holds every claim of a state, so this kills a state or a grant accepted without
    // its own audience.
    #[cfg(feature = "plus")]
    #[test]
    fn jwt_github_state_and_grant_need_their_own_audience() {
        let secret_key =
            TokenKey::new(BENCHER_DOT_DEV_ISSUER.to_owned(), &DEFAULT_SECRET_KEY).unwrap();
        let (_state_token, state) = github_state(&secret_key);
        let grant_token = github_grant(&secret_key, &state);
        let mut claims = secret_key
            .validate_github_grant(&grant_token, at(NOW))
            .unwrap();
        claims.aud = Audience::GitHubState.to_string();
        let grant_as_state = secret_key.encode_claims(&claims).unwrap();

        secret_key
            .validate_github_state(&grant_token, at(NOW))
            .unwrap_err();
        secret_key
            .validate_github_grant(&grant_as_state, at(NOW))
            .unwrap_err();
    }

    // --- Unsubscribe tokens ---

    #[cfg(feature = "plus")]
    const UNSUBSCRIBE_TTL: u32 = 365 * 24 * 60 * 60;

    // Kills a token that loses its user, or expires by the system clock.
    #[cfg(feature = "plus")]
    #[test]
    fn jwt_unsubscribe() {
        let secret_key =
            TokenKey::new(BENCHER_DOT_DEV_ISSUER.to_owned(), &DEFAULT_SECRET_KEY).unwrap();
        let user = UserUuid::new();

        let token = secret_key
            .new_unsubscribe(at(NOW), UNSUBSCRIBE_TTL, user)
            .unwrap();

        let claims = secret_key.validate_unsubscribe(&token, at(NOW)).unwrap();
        assert_eq!(claims.aud, Audience::Unsubscribe.to_string());
        assert_eq!(claims.sub, user);
    }

    // Kills a token that outlives its lifetime.
    #[cfg(feature = "plus")]
    #[test]
    fn jwt_unsubscribe_expires() {
        let secret_key =
            TokenKey::new(BENCHER_DOT_DEV_ISSUER.to_owned(), &DEFAULT_SECRET_KEY).unwrap();
        let token = secret_key
            .new_unsubscribe(at(NOW), UNSUBSCRIBE_TTL, UserUuid::new())
            .unwrap();
        let expiration = NOW + i64::from(UNSUBSCRIBE_TTL);

        secret_key
            .validate_unsubscribe(&token, at(expiration))
            .unwrap();
        secret_key
            .validate_unsubscribe(&token, at(expiration + 1))
            .unwrap_err();
    }

    // A GitHub state names a user as its subject too, so this kills a token accepted without its
    // own audience, either way.
    #[cfg(feature = "plus")]
    #[test]
    fn jwt_unsubscribe_needs_its_own_audience() {
        let secret_key =
            TokenKey::new(BENCHER_DOT_DEV_ISSUER.to_owned(), &DEFAULT_SECRET_KEY).unwrap();
        let (state_token, _state) = github_state(&secret_key);
        let token = secret_key
            .new_unsubscribe(at(NOW), UNSUBSCRIBE_TTL, UserUuid::new())
            .unwrap();
        let mut claims = secret_key.validate_unsubscribe(&token, at(NOW)).unwrap();
        claims.aud = Audience::GitHubState.to_string();
        let as_state = secret_key.encode_claims(&claims).unwrap();

        secret_key
            .validate_unsubscribe(&state_token, at(NOW))
            .unwrap_err();
        secret_key
            .validate_unsubscribe(&as_state, at(NOW))
            .unwrap_err();
        let api_key = secret_key.new_api_key(EMAIL.clone(), TTL).unwrap();
        secret_key
            .validate_unsubscribe(&api_key, at(NOW))
            .unwrap_err();
    }

    // Kills a token that loses its execution, or that outlives its lifetime.
    #[cfg(feature = "plus")]
    #[test]
    fn jwt_runner_artifact_expires() {
        let secret_key =
            TokenKey::new(BENCHER_DOT_DEV_ISSUER.to_owned(), &DEFAULT_SECRET_KEY).unwrap();
        let execution = bencher_json::JobUuid::new();
        let ttl = 3600;
        let token = secret_key
            .new_runner_artifact(at(NOW), ttl, execution)
            .unwrap();
        let expiration = NOW + i64::from(ttl);

        let claims = secret_key
            .validate_runner_artifact(&token, at(expiration))
            .unwrap();
        assert_eq!(claims.sub, execution);
        secret_key
            .validate_runner_artifact(&token, at(expiration + 1))
            .unwrap_err();
    }

    // Kills a runner's artifact token accepted as any other token, or any other as it.
    #[cfg(feature = "plus")]
    #[test]
    fn jwt_runner_artifact_needs_its_own_audience() {
        let secret_key =
            TokenKey::new(BENCHER_DOT_DEV_ISSUER.to_owned(), &DEFAULT_SECRET_KEY).unwrap();
        let token = secret_key
            .new_runner_artifact(at(NOW), 3600, bencher_json::JobUuid::new())
            .unwrap();
        let mut claims = secret_key
            .validate_runner_artifact(&token, at(NOW))
            .unwrap();
        claims.aud = Audience::OciRunner.to_string();
        let as_runner_oci = secret_key.encode_claims(&claims).unwrap();

        secret_key
            .validate_runner_artifact(&as_runner_oci, at(NOW))
            .unwrap_err();
        secret_key.validate_oci_runner(&token).unwrap_err();
        secret_key.validate_oci_auth(&token).unwrap_err();
        let api_key = secret_key.new_api_key(EMAIL.clone(), TTL).unwrap();
        secret_key
            .validate_runner_artifact(&api_key, at(NOW))
            .unwrap_err();
        let runner_oci = secret_key
            .new_oci_runner(
                bencher_json::RunnerUuid::new(),
                3600,
                None,
                vec![OciAction::Pull],
            )
            .unwrap();
        secret_key
            .validate_runner_artifact(&runner_oci, at(NOW))
            .unwrap_err();
    }

    // Kills a token accepted under another key's signature, or with its own signature changed.
    #[cfg(feature = "plus")]
    #[test]
    fn jwt_unsubscribe_needs_the_servers_signature() {
        let secret_key =
            TokenKey::new(BENCHER_DOT_DEV_ISSUER.to_owned(), &DEFAULT_SECRET_KEY).unwrap();
        let other_key = TokenKey::new(
            BENCHER_DOT_DEV_ISSUER.to_owned(),
            &"ANOTHER_SERVERS_SECRET_KEY".parse().unwrap(),
        )
        .unwrap();
        let user = UserUuid::new();
        let signed_elsewhere = other_key
            .new_unsubscribe(at(NOW), UNSUBSCRIBE_TTL, user)
            .unwrap();
        let token = secret_key
            .new_unsubscribe(at(NOW), UNSUBSCRIBE_TTL, user)
            .unwrap();
        let (unsigned, signature) = token.as_ref().rsplit_once('.').unwrap();
        let changed = if signature.starts_with('A') { 'B' } else { 'A' };
        let tampered = Jwt::from_str(&format!(
            "{unsigned}.{changed}{}",
            signature.get(1..).unwrap()
        ))
        .unwrap();

        secret_key
            .validate_unsubscribe(&signed_elsewhere, at(NOW))
            .unwrap_err();
        secret_key
            .validate_unsubscribe(&tampered, at(NOW))
            .unwrap_err();
        secret_key.validate_unsubscribe(&token, at(NOW)).unwrap();
    }

    // --- OCI Public tokens ---

    #[test]
    fn jwt_oci_public() {
        let secret_key =
            TokenKey::new(BENCHER_DOT_DEV_ISSUER.to_owned(), &DEFAULT_SECRET_KEY).unwrap();

        let repository = Some("test-project".to_owned());
        let actions = vec![OciAction::Push];

        let token = secret_key
            .new_oci_public(TTL, repository.clone(), actions.clone())
            .unwrap();

        let claims = secret_key.validate_oci_public(&token).unwrap();

        assert_eq!(claims.oci.repository, repository);
        assert_eq!(claims.oci.actions, actions);
    }

    #[test]
    fn jwt_oci_public_expired() {
        let secret_key =
            TokenKey::new(BENCHER_DOT_DEV_ISSUER.to_owned(), &DEFAULT_SECRET_KEY).unwrap();

        let now = chrono::Utc::now().timestamp();
        let claims = crate::claims::PublicOciTokenClaims {
            aud: Audience::OciPublic.to_string(),
            exp: now - 100,
            iat: now - 200,
            iss: BENCHER_DOT_DEV_ISSUER.to_owned(),
            oci: Some(OciScopeClaims {
                repository: None,
                actions: vec![],
            }),
        };
        let token = Jwt::from_str(
            &jsonwebtoken::encode(&super::HEADER, &claims, &secret_key.encoding).unwrap(),
        )
        .unwrap();

        secret_key.validate_oci_public(&token).unwrap_err();
    }

    // --- OCI Auth tokens ---

    #[test]
    fn jwt_oci_auth() {
        let secret_key =
            TokenKey::new(BENCHER_DOT_DEV_ISSUER.to_owned(), &DEFAULT_SECRET_KEY).unwrap();

        let repository = Some("test-org/test-project".to_owned());
        let actions = vec![OciAction::Pull, OciAction::Push];

        let token = secret_key
            .new_oci_auth(EMAIL.clone(), TTL, repository.clone(), actions.clone())
            .unwrap();

        let claims = secret_key.validate_oci_auth(&token).unwrap();

        assert_eq!(claims.aud, Audience::OciAuth.to_string());
        assert_eq!(claims.iss, BENCHER_DOT_DEV_ISSUER.to_owned());
        assert_eq!(claims.iat, claims.exp - i64::from(TTL));
        assert_eq!(claims.sub, *EMAIL);
        assert_eq!(claims.oci.repository, repository);
        assert_eq!(claims.oci.actions, actions);
    }

    #[test]
    fn jwt_oci_auth_expired() {
        let secret_key =
            TokenKey::new(BENCHER_DOT_DEV_ISSUER.to_owned(), &DEFAULT_SECRET_KEY).unwrap();
        let oci = OciScopeClaims {
            repository: None,
            actions: vec![OciAction::Pull],
        };
        let token = make_expired_token(&secret_key, Audience::OciAuth, Some(oci));
        secret_key.validate_oci_auth(&token).unwrap_err();
    }

    #[test]
    fn jwt_oci_auth_empty_actions() {
        let secret_key =
            TokenKey::new(BENCHER_DOT_DEV_ISSUER.to_owned(), &DEFAULT_SECRET_KEY).unwrap();

        let token = secret_key
            .new_oci_auth(EMAIL.clone(), TTL, None, vec![])
            .unwrap();

        let claims = secret_key.validate_oci_auth(&token).unwrap();
        assert_eq!(claims.aud, Audience::OciAuth.to_string());
        assert_eq!(claims.sub, *EMAIL);
        assert_eq!(claims.oci.actions, Vec::new());
        assert!(claims.oci.repository.is_none());
    }

    // --- OCI Project tokens ---

    #[cfg(feature = "plus")]
    #[test]
    fn jwt_oci_project_round_trip() {
        let secret_key =
            TokenKey::new(BENCHER_DOT_DEV_ISSUER.to_owned(), &DEFAULT_SECRET_KEY).unwrap();

        let project_uuid = bencher_json::ProjectUuid::new();
        let repository = Some("test-org/test-project".to_owned());
        let actions = vec![OciAction::Pull, OciAction::Push];

        let token = secret_key
            .new_oci_project(project_uuid, TTL, repository.clone(), actions.clone())
            .unwrap();

        let claims = secret_key.validate_oci_project(&token).unwrap();

        assert_eq!(claims.aud, Audience::OciProject.to_string());
        assert_eq!(claims.iss, BENCHER_DOT_DEV_ISSUER.to_owned());
        assert_eq!(claims.iat, claims.exp - i64::from(TTL));
        assert_eq!(claims.sub, project_uuid);
        assert_eq!(claims.project_uuid(), project_uuid);
        assert_eq!(claims.oci.repository, repository);
        assert_eq!(claims.oci.actions, actions);
    }

    #[cfg(feature = "plus")]
    #[test]
    fn jwt_oci_project_expired() {
        let secret_key =
            TokenKey::new(BENCHER_DOT_DEV_ISSUER.to_owned(), &DEFAULT_SECRET_KEY).unwrap();

        let project_uuid = bencher_json::ProjectUuid::new();
        let now = chrono::Utc::now().timestamp();
        let claims = crate::claims::ProjectOciTokenClaims {
            aud: Audience::OciProject.to_string(),
            exp: now - 100,
            iat: now - 200,
            iss: BENCHER_DOT_DEV_ISSUER.to_owned(),
            sub: project_uuid,
            oci: Some(OciScopeClaims {
                repository: None,
                actions: vec![OciAction::Push],
            }),
        };
        let token = Jwt::from_str(
            &jsonwebtoken::encode(&super::HEADER, &claims, &secret_key.encoding).unwrap(),
        )
        .unwrap();

        secret_key.validate_oci_project(&token).unwrap_err();
    }

    // --- OCI Runner tokens ---

    #[cfg(feature = "plus")]
    #[test]
    fn jwt_oci_runner_round_trip() {
        let secret_key =
            TokenKey::new(BENCHER_DOT_DEV_ISSUER.to_owned(), &DEFAULT_SECRET_KEY).unwrap();

        let runner_uuid = bencher_json::RunnerUuid::new();
        let repository = Some("test-org/test-project".to_owned());
        let actions = vec![OciAction::Pull];

        let token = secret_key
            .new_oci_runner(runner_uuid, TTL, repository.clone(), actions.clone())
            .unwrap();

        let claims = secret_key.validate_oci_runner(&token).unwrap();

        assert_eq!(claims.aud, Audience::OciRunner.to_string());
        assert_eq!(claims.iss, BENCHER_DOT_DEV_ISSUER.to_owned());
        assert_eq!(claims.iat, claims.exp - i64::from(TTL));
        assert_eq!(claims.sub, runner_uuid);
        assert_eq!(claims.runner_uuid(), runner_uuid);
        assert_eq!(claims.oci.repository, repository);
        assert_eq!(claims.oci.actions, actions);
    }

    #[cfg(feature = "plus")]
    #[test]
    fn jwt_oci_runner_expired() {
        let secret_key =
            TokenKey::new(BENCHER_DOT_DEV_ISSUER.to_owned(), &DEFAULT_SECRET_KEY).unwrap();

        let runner_uuid = bencher_json::RunnerUuid::new();
        let now = chrono::Utc::now().timestamp();
        let claims = crate::claims::RunnerOciTokenClaims {
            aud: Audience::OciRunner.to_string(),
            exp: now - 100,
            iat: now - 200,
            iss: BENCHER_DOT_DEV_ISSUER.to_owned(),
            sub: runner_uuid,
            oci: Some(OciScopeClaims {
                repository: None,
                actions: vec![OciAction::Pull],
            }),
        };
        let token = Jwt::from_str(
            &jsonwebtoken::encode(&super::HEADER, &claims, &secret_key.encoding).unwrap(),
        )
        .unwrap();

        secret_key.validate_oci_runner(&token).unwrap_err();
    }

    // --- Cross-type rejection: each OCI token type rejected by the other ---

    #[test]
    fn jwt_api_key_rejected_as_oci_auth() {
        let secret_key =
            TokenKey::new(BENCHER_DOT_DEV_ISSUER.to_owned(), &DEFAULT_SECRET_KEY).unwrap();
        let token = secret_key.new_api_key(EMAIL.clone(), TTL).unwrap();
        secret_key.validate_oci_auth(&token).unwrap_err();
    }

    #[test]
    fn jwt_oci_public_rejected_as_oci_auth() {
        let secret_key =
            TokenKey::new(BENCHER_DOT_DEV_ISSUER.to_owned(), &DEFAULT_SECRET_KEY).unwrap();
        let token = secret_key.new_oci_public(TTL, None, vec![]).unwrap();
        secret_key.validate_oci_auth(&token).unwrap_err();
    }

    #[test]
    fn jwt_oci_auth_rejected_as_oci_public() {
        let secret_key =
            TokenKey::new(BENCHER_DOT_DEV_ISSUER.to_owned(), &DEFAULT_SECRET_KEY).unwrap();
        let token = secret_key
            .new_oci_auth(EMAIL.clone(), TTL, None, vec![])
            .unwrap();
        secret_key.validate_oci_public(&token).unwrap_err();
    }

    #[cfg(feature = "plus")]
    #[test]
    fn jwt_oci_public_rejected_as_oci_runner() {
        let secret_key =
            TokenKey::new(BENCHER_DOT_DEV_ISSUER.to_owned(), &DEFAULT_SECRET_KEY).unwrap();
        let token = secret_key.new_oci_public(TTL, None, vec![]).unwrap();
        secret_key.validate_oci_runner(&token).unwrap_err();
    }

    #[cfg(feature = "plus")]
    #[test]
    fn jwt_oci_runner_rejected_as_oci_public() {
        let secret_key =
            TokenKey::new(BENCHER_DOT_DEV_ISSUER.to_owned(), &DEFAULT_SECRET_KEY).unwrap();
        let runner_uuid = bencher_json::RunnerUuid::new();
        let token = secret_key
            .new_oci_runner(runner_uuid, TTL, None, vec![OciAction::Pull])
            .unwrap();
        secret_key.validate_oci_public(&token).unwrap_err();
    }

    #[cfg(feature = "plus")]
    #[test]
    fn jwt_oci_auth_rejected_as_oci_runner() {
        let secret_key =
            TokenKey::new(BENCHER_DOT_DEV_ISSUER.to_owned(), &DEFAULT_SECRET_KEY).unwrap();
        let token = secret_key
            .new_oci_auth(EMAIL.clone(), TTL, None, vec![OciAction::Pull])
            .unwrap();
        secret_key.validate_oci_runner(&token).unwrap_err();
    }

    #[cfg(feature = "plus")]
    #[test]
    fn jwt_oci_runner_rejected_as_oci_auth() {
        let secret_key =
            TokenKey::new(BENCHER_DOT_DEV_ISSUER.to_owned(), &DEFAULT_SECRET_KEY).unwrap();
        let runner_uuid = bencher_json::RunnerUuid::new();
        let token = secret_key
            .new_oci_runner(runner_uuid, TTL, None, vec![OciAction::Pull])
            .unwrap();
        secret_key.validate_oci_auth(&token).unwrap_err();
    }

    // --- Cross-type rejection: OCI Project tokens ---

    #[cfg(feature = "plus")]
    #[test]
    fn jwt_oci_public_rejected_as_oci_project() {
        let secret_key =
            TokenKey::new(BENCHER_DOT_DEV_ISSUER.to_owned(), &DEFAULT_SECRET_KEY).unwrap();
        let token = secret_key.new_oci_public(TTL, None, vec![]).unwrap();
        secret_key.validate_oci_project(&token).unwrap_err();
    }

    #[cfg(feature = "plus")]
    #[test]
    fn jwt_oci_project_rejected_as_oci_public() {
        let secret_key =
            TokenKey::new(BENCHER_DOT_DEV_ISSUER.to_owned(), &DEFAULT_SECRET_KEY).unwrap();
        let project_uuid = bencher_json::ProjectUuid::new();
        let token = secret_key
            .new_oci_project(project_uuid, TTL, None, vec![OciAction::Push])
            .unwrap();
        secret_key.validate_oci_public(&token).unwrap_err();
    }

    #[cfg(feature = "plus")]
    #[test]
    fn jwt_oci_auth_rejected_as_oci_project() {
        let secret_key =
            TokenKey::new(BENCHER_DOT_DEV_ISSUER.to_owned(), &DEFAULT_SECRET_KEY).unwrap();
        let token = secret_key
            .new_oci_auth(EMAIL.clone(), TTL, None, vec![OciAction::Pull])
            .unwrap();
        secret_key.validate_oci_project(&token).unwrap_err();
    }

    #[cfg(feature = "plus")]
    #[test]
    fn jwt_oci_project_rejected_as_oci_auth() {
        let secret_key =
            TokenKey::new(BENCHER_DOT_DEV_ISSUER.to_owned(), &DEFAULT_SECRET_KEY).unwrap();
        let project_uuid = bencher_json::ProjectUuid::new();
        let token = secret_key
            .new_oci_project(project_uuid, TTL, None, vec![OciAction::Push])
            .unwrap();
        secret_key.validate_oci_auth(&token).unwrap_err();
    }

    #[cfg(feature = "plus")]
    #[test]
    fn jwt_oci_runner_rejected_as_oci_project() {
        let secret_key =
            TokenKey::new(BENCHER_DOT_DEV_ISSUER.to_owned(), &DEFAULT_SECRET_KEY).unwrap();
        let runner_uuid = bencher_json::RunnerUuid::new();
        let token = secret_key
            .new_oci_runner(runner_uuid, TTL, None, vec![OciAction::Pull])
            .unwrap();
        secret_key.validate_oci_project(&token).unwrap_err();
    }

    #[cfg(feature = "plus")]
    #[test]
    fn jwt_oci_project_rejected_as_oci_runner() {
        let secret_key =
            TokenKey::new(BENCHER_DOT_DEV_ISSUER.to_owned(), &DEFAULT_SECRET_KEY).unwrap();
        let project_uuid = bencher_json::ProjectUuid::new();
        let token = secret_key
            .new_oci_project(project_uuid, TTL, None, vec![OciAction::Push])
            .unwrap();
        secret_key.validate_oci_runner(&token).unwrap_err();
    }

    // --- Legacy API keys ---

    // Kills a legacy API key check that refuses a token for its expiry, which the token's row
    // decides, or that takes a token for another audience.
    #[test]
    fn jwt_legacy_api_key_whatever_its_expiry() {
        #[derive(serde::Serialize)]
        struct ExpiredClaims {
            aud: String,
            exp: i64,
            iat: i64,
            iss: &'static str,
            sub: &'static str,
        }

        let secret_key =
            TokenKey::new(BENCHER_DOT_DEV_ISSUER.to_owned(), &DEFAULT_SECRET_KEY).unwrap();
        let now = chrono::Utc::now().timestamp();
        let expired = |audience: Audience| {
            let claims = ExpiredClaims {
                aud: audience.to_string(),
                exp: now - 100,
                iat: now - 200,
                iss: BENCHER_DOT_DEV_ISSUER,
                sub: "info@bencher.dev",
            };
            Jwt::from_str(
                &jsonwebtoken::encode(&super::HEADER, &claims, &secret_key.encoding).unwrap(),
            )
            .unwrap()
        };

        let claims = secret_key
            .validate_legacy_api_key(&expired(Audience::ApiKey))
            .unwrap();
        assert_eq!(claims.sub, *EMAIL);
        secret_key
            .validate_legacy_api_key(&expired(Audience::OciAuth))
            .unwrap_err();
    }
}
